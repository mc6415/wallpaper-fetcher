//! Wallpaper Engine textures (`.tex`).
//!
//! ```text
//! "TEXV0005\0" "TEXI0001\0"
//! i32 format, u32 flags, u32 texture w, h (storage), u32 image w, h (content), u32 ?
//! "TEXB000n\0"  n = 1..4
//! i32 image count
//! n >= 3: i32 FreeImage format (-1 = raw pixels; 13 PNG, 2 JPEG: each mip is that file)
//! n == 4: i32 is-MP4
//! images × { i32 mip count, mips × { u32 w, u32 h,
//!            n >= 2: u32 is-LZ4, u32 decompressed size,  u32 size, bytes } }
//! flags & 32: the mip is an MP4 (TEXB0003 can say so only this way)
//! flags & 4 (animated): "TEXS0003\0" u32 frame count, u32 w, u32 h,
//!            frames × { u32 image, f32 seconds, f32 x, y, w, w-y, h-x, h }
//! ```
//! Checked against every texture in the scenes installed here.

use crate::bc::{self, Block};
use crate::error::{Result, format_error};
use crate::reader::Reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Rgba8888,
    Dxt5,
    Dxt3,
    Dxt1,
    /// Two channels, 8 bits each.
    Rg88,
    /// One channel (masks, greyscale).
    R8,
    Unknown(i32),
}

impl Format {
    fn from_i32(v: i32) -> Format {
        match v {
            0 => Format::Rgba8888,
            4 => Format::Dxt5,
            6 => Format::Dxt3,
            7 => Format::Dxt1,
            8 => Format::Rg88,
            9 => Format::R8,
            other => Format::Unknown(other),
        }
    }

    /// The format's number, as in the file and in shaders'
    /// `TEX<n>FORMAT` combos (`FORMAT_R8` is 9).
    pub fn code(self) -> i32 {
        match self {
            Format::Rgba8888 => 0,
            Format::Dxt5 => 4,
            Format::Dxt3 => 6,
            Format::Dxt1 => 7,
            Format::Rg88 => 8,
            Format::R8 => 9,
            Format::Unknown(n) => n,
        }
    }

    /// Bytes for a `width`×`height` mip of raw pixels.
    pub fn size(self, width: usize, height: usize) -> Option<usize> {
        let blocks = width.div_ceil(4) * height.div_ceil(4);
        Some(match self {
            Format::Rgba8888 => width * height * 4,
            Format::Rg88 => width * height * 2,
            Format::R8 => width * height,
            Format::Dxt1 => blocks * 8,
            Format::Dxt3 | Format::Dxt5 => blocks * 16,
            Format::Unknown(_) => return None,
        })
    }
}

/// How each mip is stored when it isn't raw pixels (FreeImage's numbering).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Encoding {
    Raw,
    Png,
    Jpeg,
    Bmp,
    Gif,
    Targa,
    Mp4,
    Other(i32),
}

impl Encoding {
    fn from_free_image(v: i32) -> Encoding {
        match v {
            -1 => Encoding::Raw,
            0 => Encoding::Bmp,
            2 => Encoding::Jpeg,
            13 => Encoding::Png,
            17 => Encoding::Targa,
            25 => Encoding::Gif,
            other => Encoding::Other(other),
        }
    }
}

pub mod flags {
    /// Nearest-neighbour sampling.
    pub const NO_INTERPOLATION: u32 = 1;
    pub const CLAMP_UVS: u32 = 2;
    /// A sprite sheet with frame timings ([`super::Animation`]).
    pub const ANIMATED: u32 = 4;
    /// The mip is an MP4 file (also said by `TEXB0004`'s MP4 field).
    pub const VIDEO: u32 = 32;
}

#[derive(Debug, Clone)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    /// Decompressed: raw pixels in [`Texture::format`], or an encoded file.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub image: u32,
    pub seconds: f32,
    /// Where the frame sits in the image, in pixels: its corner and the two
    /// edge vectors (usually axis-aligned: `width_y` and `height_x` 0).
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub width_y: f32,
    pub height_x: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub version: String,
    /// Size of one frame, where the format gives it.
    pub frame_width: Option<u32>,
    pub frame_height: Option<u32>,
    pub frames: Vec<Frame>,
}

#[derive(Debug, Clone)]
pub struct Texture {
    pub format: Format,
    pub flags: u32,
    /// The texture as stored (often rounded up to a power of two)...
    pub texture_width: u32,
    pub texture_height: u32,
    /// ...and the part of it that is the image.
    pub image_width: u32,
    pub image_height: u32,
    /// `TEXB0003` and so on.
    pub container: String,
    pub encoding: Encoding,
    /// Images (usually one; animations can have several) × mips, largest first.
    pub images: Vec<Vec<Mip>>,
    pub animation: Option<Animation>,
}

/// Biggest mip accepted after decompression, against bad sizes: 16k × 16k RGBA.
const MAX_MIP: usize = 16384 * 16384 * 4;

impl Texture {
    pub fn parse(bytes: &[u8]) -> Result<Texture> {
        let mut r = Reader::new(bytes);
        let v = r.magic("texture magic")?;
        if v != "TEXV0005" {
            return format_error(format!("not a texture (starts {v:?})"));
        }
        let i = r.magic("texture info magic")?;
        if i != "TEXI0001" {
            return format_error(format!("unknown texture info {i:?}"));
        }
        let format = Format::from_i32(r.i32("format")?);
        let flags = r.u32("flags")?;
        let texture_width = r.u32("texture width")?;
        let texture_height = r.u32("texture height")?;
        let image_width = r.u32("image width")?;
        let image_height = r.u32("image height")?;
        let _unknown = r.u32("texture info")?;

        let container = r.magic("image container magic")?;
        let level: u8 = match container.as_str() {
            "TEXB0001" => 1,
            "TEXB0002" => 2,
            "TEXB0003" => 3,
            "TEXB0004" => 4,
            other => return format_error(format!("unknown image container {other:?}")),
        };
        let image_count = r.count(4, "image count")?;
        let mut encoding = Encoding::Raw;
        if level >= 3 {
            encoding = Encoding::from_free_image(r.i32("image format")?);
        }
        if level == 4 && r.u32("MP4 flag")? == 1 {
            encoding = Encoding::Mp4;
        }
        if flags & flags::VIDEO != 0 {
            encoding = Encoding::Mp4;
        }

        let mut images = Vec::with_capacity(image_count);
        for _ in 0..image_count {
            let mip_count = r.count(12, "mip count")?;
            let mut mips = Vec::with_capacity(mip_count);
            for _ in 0..mip_count {
                let width = r.u32("mip width")?;
                let height = r.u32("mip height")?;
                let (lz4, decompressed) = if level >= 2 {
                    (r.u32("LZ4 flag")? == 1, r.u32("decompressed size")? as usize)
                } else {
                    (false, 0)
                };
                let size = r.count(1, "mip size")?;
                let stored = r.take(size, "mip data")?;
                let data = if lz4 {
                    if decompressed > MAX_MIP {
                        return format_error(format!("mip claims {decompressed} bytes"));
                    }
                    lz4_flex::block::decompress(stored, decompressed)
                        .map_err(|e| crate::Error::Format(format!("LZ4: {e}")))?
                } else {
                    stored.to_vec()
                };
                if encoding == Encoding::Raw
                    && let Some(expected) = format.size(width as usize, height as usize)
                    && data.len() < expected
                {
                    return format_error(format!(
                        "{width}×{height} {format:?} mip has {} bytes, needs {expected}",
                        data.len()
                    ));
                }
                mips.push(Mip { width, height, data });
            }
            images.push(mips);
        }

        let animation = if flags & flags::ANIMATED != 0 && r.remaining() > 0 {
            Some(parse_animation(&mut r)?)
        } else {
            None
        };
        if r.remaining() != 0 {
            return format_error(format!("{} bytes left over at the end", r.remaining()));
        }
        Ok(Texture {
            format,
            flags,
            texture_width,
            texture_height,
            image_width,
            image_height,
            container,
            encoding,
            images,
            animation,
        })
    }

    pub fn is_animated(&self) -> bool {
        self.animation.is_some()
    }

    /// One mip as RGBA8, `width`×`height` of the mip (the stored size: for
    /// raw textures that can include padding beyond the image size).
    pub fn rgba(&self, image: usize, mip: usize) -> Result<image::RgbaImage> {
        let Some(m) = self.images.get(image).and_then(|i| i.get(mip)) else {
            return format_error(format!("no image {image} mip {mip}"));
        };
        let (w, h) = (m.width as usize, m.height as usize);
        let rgba = match (self.encoding, self.format) {
            (Encoding::Mp4, _) => return format_error("video textures can't be decoded to a picture"),
            (Encoding::Raw, Format::Rgba8888) => m.data[..w * h * 4].to_vec(),
            (Encoding::Raw, Format::Rg88) => m.data[..w * h * 2].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
            (Encoding::Raw, Format::R8) => m.data[..w * h].iter().flat_map(|&v| [v, v, v, 255]).collect(),
            (Encoding::Raw, Format::Dxt1) => bc::decode(Block::Dxt1, w, h, &m.data).unwrap(),
            (Encoding::Raw, Format::Dxt3) => bc::decode(Block::Dxt3, w, h, &m.data).unwrap(),
            (Encoding::Raw, Format::Dxt5) => bc::decode(Block::Dxt5, w, h, &m.data).unwrap(),
            (Encoding::Raw, Format::Unknown(f)) => return format_error(format!("unknown pixel format {f}")),
            (_, _) => return Ok(image::load_from_memory(&m.data)?.to_rgba8()),
        };
        Ok(image::RgbaImage::from_raw(m.width, m.height, rgba).expect("sizes checked when parsing"))
    }
}

fn parse_animation(r: &mut Reader) -> Result<Animation> {
    let version = r.magic("animation magic")?;
    let with_size = match version.as_str() {
        "TEXS0002" => false,
        "TEXS0003" => true,
        other => return format_error(format!("unknown animation {other:?}")),
    };
    let count = r.count(32, "frame count")?;
    let (frame_width, frame_height) =
        if with_size { (Some(r.u32("frame width")?), Some(r.u32("frame height")?)) } else { (None, None) };
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        frames.push(Frame {
            image: r.u32("frame image")?,
            seconds: r.f32("frame time")?,
            x: r.f32("frame x")?,
            y: r.f32("frame y")?,
            width: r.f32("frame width")?,
            width_y: r.f32("frame width y")?,
            height_x: r.f32("frame height x")?,
            height: r.f32("frame height")?,
        });
    }
    Ok(Animation { version, frame_width, frame_height, frames })
}

/// Builds a texture file, for tests: one image, the given mips (raw or
/// already-encoded bytes), optionally LZ4-compressed.
#[doc(hidden)]
pub fn build(format: i32, flags: u32, free_image: i32, mips: &[(u32, u32, &[u8])], lz4: bool, tail: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(b"TEXV0005\0TEXI0001\0");
    let (w, h) = (mips[0].0, mips[0].1);
    for v in [format as u32, flags, w, h, w, h, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(b"TEXB0003\0");
    out.extend(1u32.to_le_bytes());
    out.extend(free_image.to_le_bytes());
    out.extend((mips.len() as u32).to_le_bytes());
    for (w, h, data) in mips {
        let stored = if lz4 { lz4_flex::block::compress(data) } else { data.to_vec() };
        for v in [*w, *h, lz4 as u32, if lz4 { data.len() as u32 } else { 0 }, stored.len() as u32] {
            out.extend(v.to_le_bytes());
        }
        out.extend(stored);
    }
    out.extend(tail);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_rgba_with_mips() {
        let big = [7u8; 4 * 4 * 4];
        let small = [9u8; 2 * 2 * 4];
        let t = Texture::parse(&build(0, 2, -1, &[(4, 4, &big), (2, 2, &small)], false, &[])).unwrap();
        assert_eq!((t.format, t.encoding, t.flags), (Format::Rgba8888, Encoding::Raw, 2));
        assert_eq!(t.images[0].len(), 2);
        assert_eq!(t.rgba(0, 1).unwrap().get_pixel(1, 1).0, [9, 9, 9, 9]);
    }

    #[test]
    fn lz4_and_single_channel() {
        let pixels: Vec<u8> = (0..64).collect();
        let t = Texture::parse(&build(9, 0, -1, &[(8, 8, &pixels)], true, &[])).unwrap();
        assert_eq!(t.format, Format::R8);
        assert_eq!(t.images[0][0].data, pixels);
        assert_eq!(t.rgba(0, 0).unwrap().get_pixel(3, 0).0, [3, 3, 3, 255]);
    }

    #[test]
    fn embedded_png() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 40]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let t = Texture::parse(&build(0, 2, 13, &[(3, 2, &png)], false, &[])).unwrap();
        assert_eq!(t.encoding, Encoding::Png);
        let img = t.rgba(0, 0).unwrap();
        assert_eq!((img.width(), img.height(), img.get_pixel(2, 1).0), (3, 2, [10, 20, 30, 40]));
    }

    #[test]
    fn sprite_sheet_frames() {
        let mut tail = b"TEXS0003\0".to_vec();
        for v in [2u32, 50, 40] {
            tail.extend(v.to_le_bytes());
        }
        for (i, x) in [(0u32, 0.0f32), (0, 50.0)] {
            tail.extend(i.to_le_bytes());
            for f in [0.1f32, x, 0.0, 50.0, 0.0, 0.0, 40.0] {
                tail.extend(f.to_le_bytes());
            }
        }
        let t = Texture::parse(&build(0, 6, -1, &[(100, 40, &[0; 100 * 40 * 4])], false, &tail)).unwrap();
        let a = t.animation.unwrap();
        assert_eq!((a.frame_width, a.frame_height, a.frames.len()), (Some(50), Some(40), 2));
        assert_eq!((a.frames[1].x, a.frames[1].seconds), (50.0, 0.1));
    }

    #[test]
    fn video_flag_means_mp4() {
        let mp4 = b"\0\0\0\x18ftypmp42 not really a video";
        let t = Texture::parse(&build(0, 34, -1, &[(1280, 720, mp4)], false, &[])).unwrap();
        assert_eq!(t.encoding, Encoding::Mp4);
        assert!(t.rgba(0, 0).is_err());
    }

    #[test]
    fn refuses_bad_textures() {
        assert!(Texture::parse(b"NOPE").is_err());
        let short = build(0, 0, -1, &[(4, 4, &[0; 10])], false, &[]);
        assert!(Texture::parse(&short).unwrap_err().to_string().contains("needs 64"));
        let extra = build(0, 0, -1, &[(1, 1, &[0; 4])], false, b"junk");
        assert!(Texture::parse(&extra).unwrap_err().to_string().contains("left over"));
    }
}

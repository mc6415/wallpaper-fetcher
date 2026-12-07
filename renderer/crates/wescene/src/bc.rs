//! Block-compressed textures (DXT1/3/5, a.k.a. BC1/2/3) decoded to RGBA8,
//! for previews and tests. The renderer uploads them compressed.

/// Decodes `data` (`width`×`height` pixels of `kind`) to RGBA8.
pub fn decode(kind: Block, width: usize, height: usize, data: &[u8]) -> Option<Vec<u8>> {
    let (bw, bh) = (width.div_ceil(4), height.div_ceil(4));
    if data.len() < bw * bh * kind.bytes() {
        return None;
    }
    let mut out = vec![0u8; width * height * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let block = &data[(by * bw + bx) * kind.bytes()..][..kind.bytes()];
            let pixels = decode_block(kind, block);
            for py in 0..4 {
                for px in 0..4 {
                    let (x, y) = (bx * 4 + px, by * 4 + py);
                    if x < width && y < height {
                        out[(y * width + x) * 4..][..4].copy_from_slice(&pixels[py * 4 + px]);
                    }
                }
            }
        }
    }
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Dxt1,
    Dxt3,
    Dxt5,
}

impl Block {
    /// Bytes per 4×4 block.
    pub fn bytes(self) -> usize {
        match self {
            Block::Dxt1 => 8,
            Block::Dxt3 | Block::Dxt5 => 16,
        }
    }
}

fn decode_block(kind: Block, block: &[u8]) -> [[u8; 4]; 16] {
    match kind {
        Block::Dxt1 => colour_block(&block[..8], true),
        Block::Dxt3 => {
            let mut px = colour_block(&block[8..], false);
            for (i, p) in px.iter_mut().enumerate() {
                let nibble = (block[i / 2] >> ((i % 2) * 4)) & 0x0f;
                p[3] = nibble * 17;
            }
            px
        }
        Block::Dxt5 => {
            let mut px = colour_block(&block[8..], false);
            let alphas = alpha_block(&block[..8]);
            for (p, a) in px.iter_mut().zip(alphas) {
                p[3] = a;
            }
            px
        }
    }
}

fn rgb565(c: u16) -> [u8; 4] {
    let r = ((c >> 11) & 31) as u32;
    let g = ((c >> 5) & 63) as u32;
    let b = (c & 31) as u32;
    [((r * 255 + 15) / 31) as u8, ((g * 255 + 31) / 63) as u8, ((b * 255 + 15) / 31) as u8, 255]
}

fn mix(a: [u8; 4], b: [u8; 4], wa: u32, wb: u32) -> [u8; 4] {
    let t = wa + wb;
    let m = |i: usize| ((a[i] as u32 * wa + b[i] as u32 * wb + t / 2) / t) as u8;
    [m(0), m(1), m(2), 255]
}

/// The 8-byte colour part. In DXT1 a first colour ≤ the second means three
/// colours plus transparent black.
fn colour_block(block: &[u8], dxt1: bool) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let (a, b) = (rgb565(c0), rgb565(c1));
    let palette = if c0 > c1 || !dxt1 {
        [a, b, mix(a, b, 2, 1), mix(a, b, 1, 2)]
    } else {
        [a, b, mix(a, b, 1, 1), [0, 0, 0, 0]]
    };
    let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    std::array::from_fn(|i| palette[((bits >> (2 * i)) & 3) as usize])
}

fn alpha_block(block: &[u8]) -> [u8; 16] {
    let (a0, a1) = (block[0] as u32, block[1] as u32);
    let palette: [u8; 8] = if a0 > a1 {
        std::array::from_fn(|i| match i {
            0 => a0 as u8,
            1 => a1 as u8,
            _ => (((8 - i as u32) * a0 + (i as u32 - 1) * a1 + 3) / 7) as u8,
        })
    } else {
        std::array::from_fn(|i| match i {
            0 => a0 as u8,
            1 => a1 as u8,
            6 => 0,
            7 => 255,
            _ => (((6 - i as u32) * a0 + (i as u32 - 1) * a1 + 2) / 5) as u8,
        })
    };
    let mut bits = 0u64;
    for (i, &b) in block[2..8].iter().enumerate() {
        bits |= (b as u64) << (8 * i);
    }
    std::array::from_fn(|i| palette[((bits >> (3 * i)) & 7) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxt1_solid_and_transparent() {
        // Pure red (0xF800) everywhere: indices 0.
        let red = [0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0];
        let out = decode(Block::Dxt1, 4, 4, &red).unwrap();
        assert!(out.chunks(4).all(|p| p == [255, 0, 0, 255]));

        // c0 <= c1: index 3 is transparent black.
        let holes = [0x00, 0x00, 0x00, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF];
        let out = decode(Block::Dxt1, 4, 4, &holes).unwrap();
        assert!(out.chunks(4).all(|p| p == [0, 0, 0, 0]));
    }

    #[test]
    fn dxt1_interpolates_and_crops_odd_sizes() {
        // White to black, pixel 0 index 2 (2/3 white), the rest index 0.
        let block = [0xFF, 0xFF, 0x00, 0x00, 0b10, 0, 0, 0];
        let out = decode(Block::Dxt1, 3, 2, &block).unwrap();
        assert_eq!(out.len(), 3 * 2 * 4);
        assert_eq!(&out[..4], [170, 170, 170, 255]);
        assert_eq!(&out[4..8], [255, 255, 255, 255]);
    }

    #[test]
    fn dxt3_and_dxt5_alpha() {
        let mut dxt3 = [0u8; 16];
        dxt3[0] = 0xF0; // pixel 0 alpha 0, pixel 1 alpha 15 (255)
        dxt3[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let out = decode(Block::Dxt3, 4, 4, &dxt3).unwrap();
        assert_eq!((out[3], out[7]), (0, 255));

        // DXT5 alpha 255..0 in 8 steps; pixel 0 uses index 1 (a1 = 0), pixel 1 index 2.
        let mut dxt5 = [0u8; 16];
        dxt5[0] = 255;
        dxt5[1] = 0;
        dxt5[2] = 0b010_001;
        let out = decode(Block::Dxt5, 4, 4, &dxt5).unwrap();
        assert_eq!((out[3], out[7]), (0, 219));
    }

    #[test]
    fn too_little_data_is_refused() {
        assert!(decode(Block::Dxt5, 8, 8, &[0; 16]).is_none());
    }
}

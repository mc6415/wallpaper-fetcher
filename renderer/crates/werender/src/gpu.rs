//! Textures, render targets and the quad, on the GPU.

use std::sync::Arc;

use glow::HasContext;
use wescene::tex::{self, Encoding, Format, Texture};

/// A texture as uploaded: one GL texture per image (animations can have
/// several), sized as stored.
pub struct GpuTexture {
    pub images: Vec<glow::Texture>,
    /// The stored size of the first mip, and the part that is the picture.
    pub width: u32,
    pub height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub animation: Option<tex::Animation>,
    /// The file's pixel format number, for shaders' `TEX<n>FORMAT` combos:
    /// they read one- and two-channel textures accordingly.
    pub format: i32,
    /// A video texture's player: [`GpuTexture::play`] keeps the picture on
    /// the frame for the scene's time.
    video: Option<std::sync::Mutex<crate::video::Player>>,
    gl: Arc<glow::Context>,
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        for t in &self.images {
            unsafe { self.gl.delete_texture(*t) };
        }
    }
}

impl GpuTexture {
    /// The frame of a sprite sheet at `time`: (image, frame).
    pub fn frame_at(&self, time: f32) -> Option<(usize, &tex::Frame)> {
        let a = self.animation.as_ref()?;
        let total: f32 = a.frames.iter().map(|f| f.seconds.max(0.0)).sum();
        if a.frames.is_empty() || total <= 0.0 {
            return a.frames.first().map(|f| (f.image as usize, f));
        }
        let mut t = time.rem_euclid(total);
        for f in &a.frames {
            if t < f.seconds {
                return Some((f.image as usize, f));
            }
            t -= f.seconds;
        }
        a.frames.last().map(|f| (f.image as usize, f))
    }

    /// One plain colour, 1×1.
    pub fn solid(gl: &Arc<glow::Context>, rgba: [u8; 4]) -> GpuTexture {
        let t = unsafe { upload_rgba(gl, 1, 1, &rgba, false) };
        GpuTexture { images: vec![t], width: 1, height: 1, image_width: 1, image_height: 1, animation: None, format: 0, video: None, gl: gl.clone() }
    }

    /// A picture, RGBA, top row first, with mipmaps.
    pub fn rgba(gl: &Arc<glow::Context>, width: u32, height: u32, pixels: &[u8]) -> GpuTexture {
        let t = unsafe { upload_rgba(gl, width, height, pixels, true) };
        GpuTexture { images: vec![t], width, height, image_width: width, image_height: height, animation: None, format: 0, video: None, gl: gl.clone() }
    }

    /// Shows a video texture's frame for `time` seconds into the scene
    /// (looping). Other textures don't change. The frame is decoded ahead
    /// on another thread; until it's ready the last one stays, unless
    /// `wait`.
    pub fn play(&self, time: f32, wait: bool) -> Result<(), String> {
        let Some(player) = &self.video else { return Ok(()) };
        let mut player = player.lock().map_err(|_| "video player poisoned")?;
        let Some(rgba) = player.frame(time as f64, wait)? else { return Ok(()) };
        if player.width != self.width || player.height != self.height || rgba.len() != (self.width * self.height * 4) as usize {
            return Ok(());
        }
        unsafe {
            let gl = &self.gl;
            gl.bind_texture(glow::TEXTURE_2D, Some(self.images[0]));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                self.width as i32,
                self.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&rgba)),
            );
        }
        Ok(())
    }

    pub fn upload(gl: &Arc<glow::Context>, t: &Texture) -> Result<GpuTexture, String> {
        let first = t.images.first().and_then(|i| i.first()).ok_or("texture has no images")?;
        let (mut width, mut height) = (first.width, first.height);
        if t.encoding == Encoding::Mp4 {
            // The file is an MP4, in the first image's only "mip".
            let video = crate::video::Video::open(first.data.clone()).map_err(|e| format!("video texture: {e}"))?;
            let (width, height) = (video.width, video.height);
            let texture = unsafe {
                let texture = upload_rgba(gl, width, height, video.rgba(), false);
                let wrap = if t.flags & tex::flags::CLAMP_UVS != 0 { glow::CLAMP_TO_EDGE } else { glow::REPEAT };
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap as i32);
                texture
            };
            return Ok(GpuTexture {
                images: vec![texture],
                width,
                height,
                image_width: width,
                image_height: height,
                animation: None,
                format: 0,
                video: Some(std::sync::Mutex::new(crate::video::Player::new(video))),
                gl: gl.clone(),
            });
        }
        let mut images = Vec::with_capacity(t.images.len());
        for (index, mips) in t.images.iter().enumerate() {
            let texture = unsafe {
                match (t.encoding, t.format) {
                    (Encoding::Mp4, _) => unreachable!("videos are uploaded above"),
                    (Encoding::Raw, format) => upload_raw(gl, format, mips)?,
                    _ => {
                        // An encoded picture per mip; decode the largest and
                        // let the GPU make the rest.
                        let mut img = t.rgba(index, 0).map_err(|e| e.to_string())?;
                        (width, height) = (img.width(), img.height());
                        // Shaders read a two-channel texture's second
                        // channel as alpha (`TEX0FORMAT` RG88: rrrg), so
                        // put a grey-and-alpha picture's alpha there.
                        if t.format == Format::Rg88 {
                            for px in img.pixels_mut() {
                                px.0 = [px.0[0], px.0[3], 0, 255];
                            }
                        }
                        upload_rgba(gl, img.width(), img.height(), img.as_raw(), true)
                    }
                }
            };
            unsafe {
                let filter = if t.flags & tex::flags::NO_INTERPOLATION != 0 { glow::NEAREST } else { glow::LINEAR };
                let min = if filter == glow::NEAREST { glow::NEAREST } else { glow::LINEAR_MIPMAP_LINEAR };
                let wrap = if t.flags & tex::flags::CLAMP_UVS != 0 { glow::CLAMP_TO_EDGE } else { glow::REPEAT };
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, min as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filter as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap as i32);
            }
            images.push(texture);
        }
        Ok(GpuTexture {
            images,
            width,
            height,
            image_width: t.image_width.min(width).max(1),
            image_height: t.image_height.min(height).max(1),
            animation: t.animation.clone(),
            format: t.format.code(),
            video: None,
            gl: gl.clone(),
        })
    }
}

unsafe fn upload_rgba(gl: &glow::Context, width: u32, height: u32, data: &[u8], mipmaps: bool) -> glow::Texture {
    unsafe {
        let t = gl.create_texture().expect("create texture");
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width as i32,
            height as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(data)),
        );
        if mipmaps {
            gl.generate_mipmap(glow::TEXTURE_2D);
        } else {
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        }
        t
    }
}

/// Raw pixels as stored, every mip. Block-compressed formats stay compressed.
unsafe fn upload_raw(gl: &glow::Context, format: Format, mips: &[tex::Mip]) -> Result<glow::Texture, String> {
    unsafe {
        let t = gl.create_texture().map_err(|e| e.to_string())?;
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        for (level, m) in mips.iter().enumerate() {
            let (w, h) = (m.width as i32, m.height as i32);
            let plain = |internal: u32, fmt: u32| {
                gl.tex_image_2d(glow::TEXTURE_2D, level as i32, internal as i32, w, h, 0, fmt, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&m.data)));
            };
            let compressed = |internal: u32| {
                let size = format.size(m.width as usize, m.height as usize).unwrap_or(m.data.len());
                gl.compressed_tex_image_2d(glow::TEXTURE_2D, level as i32, internal as i32, w, h, 0, size as i32, &m.data[..size]);
            };
            match format {
                Format::Rgba8888 => plain(glow::RGBA8, glow::RGBA),
                Format::Rg88 => plain(glow::RG8, glow::RG),
                Format::R8 => plain(glow::R8, glow::RED),
                Format::Dxt1 => compressed(glow::COMPRESSED_RGBA_S3TC_DXT1_EXT),
                Format::Dxt3 => compressed(glow::COMPRESSED_RGBA_S3TC_DXT3_EXT),
                Format::Dxt5 => compressed(glow::COMPRESSED_RGBA_S3TC_DXT5_EXT),
                Format::Unknown(f) => return Err(format!("unknown pixel format {f}")),
            }
        }
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, mips.len().saturating_sub(1) as i32);
        Ok(t)
    }
}

/// A colour texture to draw into.
pub struct Target {
    pub framebuffer: glow::Framebuffer,
    pub texture: glow::Texture,
    pub width: u32,
    pub height: u32,
    gl: Arc<glow::Context>,
}

impl Target {
    pub fn new(gl: &Arc<glow::Context>, width: u32, height: u32) -> Target {
        Target::with_range(gl, width, height, false)
    }

    /// 8 bits a channel, or with `high` half floats, which keep values
    /// over 1 (for HDR scenes).
    pub fn with_range(gl: &Arc<glow::Context>, width: u32, height: u32, high: bool) -> Target {
        let (width, height) = (width.max(1), height.max(1));
        let (internal, kind) = if high { (glow::RGBA16F, glow::HALF_FLOAT) } else { (glow::RGBA8, glow::UNSIGNED_BYTE) };
        unsafe {
            let texture = gl.create_texture().expect("create texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, width as i32, height as i32, 0, glow::RGBA, kind, glow::PixelUnpackData::Slice(None));
            for (k, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            let framebuffer = gl.create_framebuffer().expect("create framebuffer");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            Target { framebuffer, texture, width, height, gl: gl.clone() }
        }
    }

    /// A target whose texture has immutable storage, so it can be shared
    /// with another process as a dmabuf (see [`crate::dmabuf`]).
    pub fn exportable(gl: &Arc<glow::Context>, width: u32, height: u32) -> Target {
        let (width, height) = (width.max(1), height.max(1));
        unsafe {
            let texture = gl.create_texture().expect("create texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, width as i32, height as i32);
            for (k, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            let framebuffer = gl.create_framebuffer().expect("create framebuffer");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            Target { framebuffer, texture, width, height, gl: gl.clone() }
        }
    }

    pub fn bind(&self) {
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            self.gl.viewport(0, 0, self.width as i32, self.height as i32);
        }
    }

    /// The pixels, top row first.
    pub fn read(&self) -> image::RgbaImage {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut data = vec![0u8; w * h * 4];
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut data)));
        }
        let mut flipped = Vec::with_capacity(data.len());
        for row in data.chunks(w * 4).rev() {
            flipped.extend_from_slice(row);
        }
        image::RgbaImage::from_raw(self.width, self.height, flipped).expect("size")
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_texture(self.texture);
        }
    }
}

/// Four corners: position (x, y, z) and texture coordinates (u, v).
pub struct Quad {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    gl: Arc<glow::Context>,
    /// A mesh's triangles ([`Quad::mesh`]): its index buffer and count.
    indices: Option<(glow::Buffer, i32)>,
}

impl Quad {
    /// Corners in draw order for a triangle strip: top-left, top-right,
    /// bottom-left, bottom-right.
    pub fn new(gl: &Arc<glow::Context>, corners: [[f32; 5]; 4]) -> Quad {
        unsafe {
            let vao = gl.create_vertex_array().expect("vertex array");
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let floats: Vec<f32> = corners.iter().flatten().copied().collect();
            let bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 20, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 20, 12);
            // a_Color, when a shader has it: white.
            gl.disable_vertex_attrib_array(2);
            gl.vertex_attrib_4_f32(2, 1.0, 1.0, 1.0, 1.0);
            Quad { vao, vbo, gl: gl.clone(), indices: None }
        }
    }

    /// Triangles over `vertices` (position, texture coordinates), which
    /// [`Quad::update`] can move: a puppet's mesh, where a layer would
    /// have its rectangle.
    pub fn mesh(gl: &Arc<glow::Context>, vertices: &[[f32; 5]], indices: &[u16]) -> Quad {
        unsafe {
            let vao = gl.create_vertex_array().expect("vertex array");
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let bytes: Vec<u8> = vertices.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::DYNAMIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 20, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 20, 12);
            gl.disable_vertex_attrib_array(2);
            gl.vertex_attrib_4_f32(2, 1.0, 1.0, 1.0, 1.0);
            let ebo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.bind_vertex_array(None);
            Quad { vao, vbo, gl: gl.clone(), indices: Some((ebo, indices.len() as i32)) }
        }
    }

    /// New vertices for a [`Quad::mesh`], as many as it was made with.
    pub fn update(&self, vertices: &[[f32; 5]]) {
        let bytes: Vec<u8> = vertices.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
        unsafe {
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            self.gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, &bytes);
        }
    }

    /// A rectangle `w`×`h` with its corners at `left..left+w`, `bottom..bottom+h`,
    /// texture coordinates 0..`u` and 0..`v` with v = 0 at the top.
    pub fn rect(gl: &Arc<glow::Context>, left: f32, bottom: f32, w: f32, h: f32, u: f32, v: f32) -> Quad {
        let (r, t) = (left + w, bottom + h);
        Quad::new(gl, [[left, t, 0., 0., 0.], [r, t, 0., u, 0.], [left, bottom, 0., 0., v], [r, bottom, 0., u, v]])
    }

    pub fn draw(&self) {
        unsafe {
            self.gl.bind_vertex_array(Some(self.vao));
            match self.indices {
                Some((_, count)) => self.gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_SHORT, 0),
                None => self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4),
            }
        }
    }
}

impl Drop for Quad {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_buffer(self.vbo);
            if let Some((ebo, _)) = self.indices {
                self.gl.delete_buffer(ebo);
            }
        }
    }
}

/// Vertex layouts for particles: (attribute location, components), in
/// order; locations as in program::ATTRIBUTES.
pub type Layout = &'static [(u32, i32)];

/// Sprites (genericparticle): a_Position (3), a_TexCoordVec4 (4: corner
/// u, v, rotation z, size), a_TexCoordC2 (2: rotation x, y),
/// a_TexCoordVec4C1 (4: velocity, sprite-sheet position) and a_Color (4).
pub const SPRITE_LAYOUT: Layout = &[(0, 3), (3, 4), (4, 2), (5, 4), (2, 4)];
pub const PARTICLE_FLOATS: usize = 17;

/// Rope segments (genericropeparticle, THICKFORMAT): a_PositionVec4 (start,
/// size), a_TexCoordVec4 (end, points in the rope), a_TexCoordVec4C1 (the
/// point before the start, index of the segment), a_TexCoordVec4C2
/// (start + end - the point after the end, end size), a_TexCoordVec4C3
/// (end colour), a_TexCoordC4 (corner: across, along) and a_Color (start
/// colour).
pub const ROPE_LAYOUT: Layout = &[(6, 4), (3, 4), (5, 4), (7, 4), (8, 4), (9, 2), (2, 4)];
pub const ROPE_FLOATS: usize = 26;

/// Particles as quads, rewritten every frame.
pub struct ParticleMesh {
    floats: usize,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    /// Quads the index buffer covers.
    capacity: usize,
    quads: usize,
    gl: Arc<glow::Context>,
}

impl ParticleMesh {
    pub fn new(gl: &Arc<glow::Context>, layout: Layout) -> ParticleMesh {
        unsafe {
            let vao = gl.create_vertex_array().expect("vertex array");
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().expect("buffer");
            let ebo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            let floats: usize = layout.iter().map(|(_, n)| *n as usize).sum();
            let stride = (floats * 4) as i32;
            let mut offset = 0;
            for &(location, size) in layout {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, size, glow::FLOAT, false, stride, offset * 4);
                offset += size;
            }
            gl.bind_vertex_array(None);
            ParticleMesh { floats, vao, vbo, ebo, capacity: 0, quads: 0, gl: gl.clone() }
        }
    }

    /// Replaces the quads: four vertices of the layout's floats each,
    /// corners in the order top-left, top-right, bottom-left, bottom-right.
    pub fn upload(&mut self, vertices: &[f32]) {
        let quads = vertices.len() / (self.floats * 4);
        unsafe {
            self.gl.bind_vertex_array(Some(self.vao));
            if quads > self.capacity {
                let capacity = quads.next_power_of_two().max(64);
                let indices: Vec<u8> = (0..capacity as u32)
                    .flat_map(|q| [0, 1, 2, 2, 1, 3].map(|i| q * 4 + i))
                    .flat_map(u32::to_le_bytes)
                    .collect();
                self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.ebo));
                self.gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &indices, glow::STATIC_DRAW);
                self.capacity = capacity;
            }
            let bytes: Vec<u8> = vertices.iter().flat_map(|f| f.to_le_bytes()).collect();
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            self.gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
            self.gl.bind_vertex_array(None);
        }
        self.quads = quads;
    }

    pub fn draw(&self) {
        if self.quads == 0 {
            return;
        }
        unsafe {
            self.gl.bind_vertex_array(Some(self.vao));
            self.gl.draw_elements(glow::TRIANGLES, (self.quads * 6) as i32, glow::UNSIGNED_INT, 0);
        }
    }
}

impl Drop for ParticleMesh {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_buffer(self.vbo);
            self.gl.delete_buffer(self.ebo);
        }
    }
}

/// A 3D model's mesh ([`wescene::mdl::Mesh`]), uploaded once.
pub struct ModelMesh {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    indices: i32,
    gl: Arc<glow::Context>,
}

impl ModelMesh {
    pub fn new(gl: &Arc<glow::Context>, mesh: &wescene::mdl::Mesh) -> ModelMesh {
        use wescene::mdl::{NORMAL, POSITION, TANGENT, TEXCOORD, TEXCOORD2};
        let stride = (mesh.stride() * 4) as i32;
        // Attribute locations from `program::ATTRIBUTES`. Texture
        // coordinates also go to `a_TexCoordVec4`, which `generic` reads
        // when a model has two sets.
        let wide = if mesh.flags & TEXCOORD2 != 0 { 4 } else { 2 };
        let attributes = [
            (POSITION, crate::program::attribute("a_Position"), 3),
            (NORMAL, crate::program::attribute("a_Normal"), 3),
            (TANGENT, crate::program::attribute("a_Tangent4"), 4),
            (TEXCOORD, crate::program::attribute("a_TexCoord"), 2),
            (TEXCOORD, crate::program::attribute("a_TexCoordVec4"), wide),
        ];
        unsafe {
            let vao = gl.create_vertex_array().expect("vertex array");
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().expect("buffer");
            let ebo = gl.create_buffer().expect("buffer");
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let bytes: Vec<u8> = mesh.vertices.iter().flat_map(|f| f.to_le_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            let bytes: Vec<u8> = mesh.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            for (flag, location, size) in attributes {
                let (Some(offset), Some(location)) = (mesh.offset(flag), location) else { continue };
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, size, glow::FLOAT, false, stride, (offset * 4) as i32);
            }
            gl.bind_vertex_array(None);
            ModelMesh { vao, vbo, ebo, indices: mesh.indices.len() as i32, gl: gl.clone() }
        }
    }

    pub fn draw(&self) {
        unsafe {
            self.gl.bind_vertex_array(Some(self.vao));
            self.gl.draw_elements(glow::TRIANGLES, self.indices, glow::UNSIGNED_SHORT, 0);
        }
    }
}

impl Drop for ModelMesh {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_buffer(self.vbo);
            self.gl.delete_buffer(self.ebo);
        }
    }
}

/// A depth buffer to attach to a target while 3D models are drawn.
pub struct DepthBuffer {
    renderbuffer: glow::Renderbuffer,
    pub width: u32,
    pub height: u32,
    gl: Arc<glow::Context>,
}

impl DepthBuffer {
    pub fn new(gl: &Arc<glow::Context>, width: u32, height: u32) -> DepthBuffer {
        unsafe {
            let renderbuffer = gl.create_renderbuffer().expect("renderbuffer");
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(renderbuffer));
            gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, width as i32, height as i32);
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            DepthBuffer { renderbuffer, width, height, gl: gl.clone() }
        }
    }

    /// Attaches to (or with None, detaches from) the bound framebuffer.
    pub fn attach(&self, on: bool) {
        unsafe {
            self.gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::RENDERBUFFER, on.then_some(self.renderbuffer));
        }
    }
}

impl Drop for DepthBuffer {
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_renderbuffer(self.renderbuffer);
        }
    }
}

//! Sharing rendered frames with another process as dmabufs.
//!
//! A texture is wrapped in an EGLImage and exported with
//! `EGL_MESA_image_dma_buf_export`: a file descriptor for the GPU memory,
//! plus the layout another process needs to import it (DRM fourcc, format
//! modifier, stride, offset). The receiver imports it with
//! `EGL_EXT_image_dma_buf_import_modifiers` and draws from it directly;
//! nothing is copied through the CPU.

use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};

use khronos_egl as egl;

use crate::context::Context;

/// One single-plane dmabuf and how to read it.
#[derive(Debug)]
pub struct Dmabuf {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    /// DRM fourcc, e.g. `AB24` (DRM_FORMAT_ABGR8888) for GL's RGBA8.
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}

const GL_TEXTURE_2D_IMAGE: egl::Enum = 0x30B1; // EGL_GL_TEXTURE_2D
const LINUX_DMA_BUF: egl::Enum = 0x3270; // EGL_LINUX_DMA_BUF_EXT
const LINUX_DRM_FOURCC: egl::Attrib = 0x3271;
const PLANE0_FD: egl::Attrib = 0x3272;
const PLANE0_OFFSET: egl::Attrib = 0x3273;
const PLANE0_PITCH: egl::Attrib = 0x3274;
const PLANE0_MODIFIER_LO: egl::Attrib = 0x3443;
const PLANE0_MODIFIER_HI: egl::Attrib = 0x3444;

type QueryFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32, *mut i32, *mut u64) -> u32;
type ExportFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32, *mut i32, *mut i32) -> u32;
type TargetTextureFn = unsafe extern "system" fn(u32, *mut c_void);

impl Context {
    fn proc(&self, name: &str) -> Result<extern "system" fn(), String> {
        self.egl.get_proc_address(name).ok_or_else(|| format!("{name} isn't available"))
    }

    /// Exports `texture` (`width`×`height`, immutable RGBA8 storage) as a
    /// dmabuf. The texture must stay alive while the dmabuf is in use.
    pub fn export_dmabuf(&self, texture: glow::Texture, width: u32, height: u32) -> Result<Dmabuf, String> {
        let query: QueryFn = unsafe { std::mem::transmute(self.proc("eglExportDMABUFImageQueryMESA")?) };
        let export: ExportFn = unsafe { std::mem::transmute(self.proc("eglExportDMABUFImageMESA")?) };
        let buffer = unsafe { egl::ClientBuffer::from_ptr(texture.0.get() as usize as *mut c_void) };
        let image = self
            .egl
            .create_image(self.display, self.context, GL_TEXTURE_2D_IMAGE, buffer, &[egl::ATTRIB_NONE])
            .map_err(|e| format!("eglCreateImage from the texture: {e}"))?;
        let result = (|| {
            let (mut fourcc, mut planes, mut modifier) = (0i32, 0i32, 0u64);
            if unsafe { query(self.display.as_ptr(), image.as_ptr(), &mut fourcc, &mut planes, &mut modifier) } == 0 {
                return Err("eglExportDMABUFImageQueryMESA failed".to_owned());
            }
            if planes != 1 {
                return Err(format!("the texture exports as {planes} planes; only one is handled"));
            }
            let (mut fd, mut stride, mut offset) = (-1i32, 0i32, 0i32);
            if unsafe { export(self.display.as_ptr(), image.as_ptr(), &mut fd, &mut stride, &mut offset) } == 0 || fd < 0 {
                return Err("eglExportDMABUFImageMESA failed".to_owned());
            }
            Ok(Dmabuf {
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
                width,
                height,
                fourcc: fourcc as u32,
                modifier,
                stride: stride as u32,
                offset: offset as u32,
            })
        })();
        let _ = self.egl.destroy_image(self.display, image);
        result
    }

    /// Imports a dmabuf as a texture in this context: what the receiving
    /// side does, here for tests.
    pub fn import_dmabuf(&self, buf: &Dmabuf) -> Result<glow::Texture, String> {
        use glow::HasContext;
        use std::os::fd::AsRawFd;
        let target_texture: TargetTextureFn = unsafe { std::mem::transmute(self.proc("glEGLImageTargetTexture2DOES")?) };
        let attributes = [
            egl::WIDTH as egl::Attrib,
            buf.width as egl::Attrib,
            egl::HEIGHT as egl::Attrib,
            buf.height as egl::Attrib,
            LINUX_DRM_FOURCC,
            buf.fourcc as egl::Attrib,
            PLANE0_FD,
            buf.fd.as_raw_fd() as egl::Attrib,
            PLANE0_OFFSET,
            buf.offset as egl::Attrib,
            PLANE0_PITCH,
            buf.stride as egl::Attrib,
            PLANE0_MODIFIER_LO,
            (buf.modifier & 0xFFFF_FFFF) as egl::Attrib,
            PLANE0_MODIFIER_HI,
            (buf.modifier >> 32) as egl::Attrib,
            egl::ATTRIB_NONE,
        ];
        let no_context = unsafe { egl::Context::from_ptr(egl::NO_CONTEXT) };
        let no_buffer = unsafe { egl::ClientBuffer::from_ptr(std::ptr::null_mut()) };
        let image = self
            .egl
            .create_image(self.display, no_context, LINUX_DMA_BUF, no_buffer, &attributes)
            .map_err(|e| format!("eglCreateImage from the dmabuf: {e}"))?;
        let texture = unsafe {
            let t = self.gl.create_texture()?;
            self.gl.bind_texture(glow::TEXTURE_2D, Some(t));
            target_texture(glow::TEXTURE_2D, image.as_ptr());
            t
        };
        let _ = self.egl.destroy_image(self.display, image);
        Ok(texture)
    }
}

/// A fourcc as text (`AB24`).
pub fn fourcc_name(fourcc: u32) -> String {
    fourcc.to_le_bytes().iter().map(|&b| if b.is_ascii_graphic() { b as char } else { '?' }).collect()
}

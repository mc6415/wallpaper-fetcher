//! An OpenGL 3.3 core context with no window: EGL on Mesa's surfaceless
//! platform, drawing only into framebuffers.

use std::sync::Arc;

use khronos_egl as egl;

type Egl = egl::DynamicInstance<egl::EGL1_5>;

/// `EGL_PLATFORM_SURFACELESS_MESA`.
const PLATFORM_SURFACELESS: egl::Enum = 0x31DD;

pub struct Context {
    pub gl: Arc<glow::Context>,
    pub(crate) egl: Egl,
    pub(crate) display: egl::Display,
    pub(crate) context: egl::Context,
}

impl Context {
    pub fn headless() -> Result<Context, String> {
        let egl = unsafe { Egl::load_required() }.map_err(|e| format!("can't load libEGL: {e}"))?;
        let display = unsafe { egl.get_platform_display(PLATFORM_SURFACELESS, egl::DEFAULT_DISPLAY, &[egl::ATTRIB_NONE]) }
            .map_err(|e| format!("no surfaceless EGL display: {e}"))?;
        egl.initialize(display).map_err(|e| format!("EGL initialize: {e}"))?;
        egl.bind_api(egl::OPENGL_API).map_err(|e| format!("EGL has no OpenGL: {e}"))?;
        // Nothing is drawn to a surface, so no config (EGL_KHR_no_config_context;
        // the surfaceless platform offers none for OpenGL).
        let config = unsafe { egl::Config::from_ptr(std::ptr::null_mut()) };
        let attributes = [
            egl::CONTEXT_MAJOR_VERSION,
            3,
            egl::CONTEXT_MINOR_VERSION,
            3,
            egl::CONTEXT_OPENGL_PROFILE_MASK,
            egl::CONTEXT_OPENGL_CORE_PROFILE_BIT,
            egl::NONE,
        ];
        let context = egl
            .create_context(display, config, None, &attributes)
            .map_err(|e| format!("can't make an OpenGL 3.3 context: {e}"))?;
        egl.make_current(display, None, None, Some(context)).map_err(|e| format!("EGL make current: {e}"))?;
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.get_proc_address(name).map_or(std::ptr::null(), |p| p as *const std::ffi::c_void)
            })
        };
        Ok(Context { gl: Arc::new(gl), egl, display, context })
    }

    pub fn renderer(&self) -> String {
        use glow::HasContext;
        unsafe { format!("{} ({})", self.gl.get_parameter_string(glow::RENDERER), self.gl.get_parameter_string(glow::VERSION)) }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_context(self.display, self.context);
    }
}

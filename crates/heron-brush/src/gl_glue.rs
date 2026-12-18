//! The GL calls that differ between a native GL and WebGL 2.
//!
//! A view on GL makes a glow context of its own over the GL eframe opened, draws into a
//! framebuffer of its own and blits it into egui's target in a paint callback. Natively the
//! context comes from eframe's loader and egui's context binds the framebuffer by its
//! name. In the browser the context is made over the canvas's WebGL 2 context, and since
//! two glow contexts there share no names, the callback blits with the view's own
//! context, found through [`publish`] (docs/web.md).

use crate::view3d::ProcAddress;

/// A glow context of the views' own on the GL eframe opened.
///
/// # Safety
/// `proc_address` must be eframe's loader for a GL context current on this thread.
pub unsafe fn context(proc_address: &ProcAddress) -> glow::Context {
    #[cfg(not(target_arch = "wasm32"))]
    // SAFETY: The caller guarantees that `proc_address` is eframe's loader for the GL
    // context current on this thread, so each pointer it hands glow is that context's entry
    // point or null. glow panics on a call to a function that did not load.
    return unsafe { glow::Context::from_loader_function_cstr(|name| proc_address(name)) };
    #[cfg(target_arch = "wasm32")]
    {
        use eframe::wasm_bindgen::JsCast as _;
        let _ = proc_address;
        let context = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(crate::web::CANVAS_ID))
            .and_then(|canvas| canvas.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .and_then(|canvas| canvas.get_context("webgl2").ok().flatten())
            .and_then(|context| context.dyn_into::<web_sys::WebGl2RenderingContext>().ok())
            .expect("eframe draws the page's canvas with WebGL 2");
        glow::Context::from_webgl2_context(context)
    }
}

/// A preview or viewport framebuffer, owned by a single current GL context.
pub(crate) struct Target {
    pub framebuffer: glow::Framebuffer,
    color: glow::Renderbuffer,
    depth: glow::Renderbuffer,
    pub size: (i32, i32),
    #[cfg(target_arch = "wasm32")]
    registration: std::cell::OnceCell<web::Registration>,
}

pub(crate) struct Framebuffers {
    draw: Option<glow::Framebuffer>,
    read: Option<glow::Framebuffer>,
}

impl Framebuffers {
    pub fn current(gl: &glow::Context) -> Self {
        // SAFETY: The view calls this only from its GL frame on the context thread.
        #[cfg(not(target_arch = "wasm32"))]
        unsafe {
            use glow::HasContext as _;
            Self {
                draw: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
                read: gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
            }
        }
        // The WebGL wrapper cannot name another wrapper's framebuffer. egui draws
        // to the canvas there, so return to the default framebuffer.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = gl;
            Self {
                draw: None,
                read: None,
            }
        }
    }

    pub fn restore(self, gl: &glow::Context) {
        use glow::HasContext as _;
        // SAFETY: The saved names belong to this same current context.
        unsafe {
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.draw);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.read);
        }
    }
}

impl Target {
    /// Called only during a frame with the owning context current.
    pub fn create(gl: &glow::Context, size: (i32, i32)) -> Option<Self> {
        use glow::HasContext as _;
        let (width, height) = size;
        // SAFETY: All names are made on this context and deleted on failure.
        unsafe {
            let limit = gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE);
            if !(1..=limit).contains(&width) || !(1..=limit).contains(&height) {
                return None;
            }
            let framebuffer = gl.create_framebuffer().ok()?;
            let Ok(color) = gl.create_renderbuffer() else {
                gl.delete_framebuffer(framebuffer);
                return None;
            };
            let Ok(depth) = gl.create_renderbuffer() else {
                gl.delete_renderbuffer(color);
                gl.delete_framebuffer(framebuffer);
                return None;
            };
            let previous = Framebuffers::current(gl);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            for (name, format, attachment) in [
                (color, glow::RGBA8, glow::COLOR_ATTACHMENT0),
                (depth, glow::DEPTH_COMPONENT24, glow::DEPTH_ATTACHMENT),
            ] {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(name));
                gl.renderbuffer_storage(glow::RENDERBUFFER, format, width, height);
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    attachment,
                    glow::RENDERBUFFER,
                    Some(name),
                );
            }
            let complete =
                gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            previous.restore(gl);
            let target = Self {
                framebuffer,
                color,
                depth,
                size,
                #[cfg(target_arch = "wasm32")]
                registration: std::cell::OnceCell::new(),
            };
            if complete {
                Some(target)
            } else {
                target.destroy(gl);
                None
            }
        }
    }

    pub fn destroy(self, gl: &glow::Context) {
        use glow::HasContext as _;
        // SAFETY: Called on the owning context; consuming self prevents reuse.
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_renderbuffer(self.color);
            gl.delete_renderbuffer(self.depth);
        }
    }
}

/// The same in eframe's glow, whose context egui paints with.
#[cfg(not(target_arch = "wasm32"))]
pub fn eframe_framebuffer(binding: i32) -> Option<egui_glow::glow::Framebuffer> {
    std::num::NonZeroU32::new(binding as u32).map(egui_glow::glow::NativeFramebuffer)
}

/// A framebuffer's name, which egui's context can bind it by.
#[cfg(not(target_arch = "wasm32"))]
pub fn name(framebuffer: glow::Framebuffer) -> i32 {
    framebuffer.0.get() as i32
}

#[cfg(target_arch = "wasm32")]
pub(crate) use web::{blit, publish};

#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::{Rc, Weak};

    use glow::HasContext as _;

    thread_local! {
        /// Each view's context and the framebuffer its picture is in, by the view's key.
        static PICTURES: RefCell<HashMap<u64, (Weak<glow::Context>, glow::Framebuffer)>> = RefCell::new(HashMap::new());
    }

    // A generation per framebuffer instead of the address of its context.
    // A queued callback must become a no-op on resize or close, even if a
    // future allocation reuses that address.
    pub(super) struct Registration(u64);

    impl Drop for Registration {
        fn drop(&mut self) {
            let _ = PICTURES.try_with(|pictures| pictures.borrow_mut().remove(&self.0));
        }
    }

    pub(crate) fn publish(target: &super::Target, gl: &Rc<glow::Context>) -> u64 {
        target
            .registration
            .get_or_init(|| {
                thread_local! {
                    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
                }
                let key = NEXT.with(|next| {
                    let key = next.get();
                    next.set(key.wrapping_add(1));
                    key
                });
                PICTURES.with(|pictures| {
                    pictures
                        .borrow_mut()
                        .insert(key, (Rc::downgrade(gl), target.framebuffer));
                });
                Registration(key)
            })
            .0
    }

    /// Copies the view `key`'s picture, `width` by `height`, into egui's target at
    /// `viewport`. Both glow contexts drive the same WebGL context, so the target egui
    /// bound is the one drawn to.
    pub fn blit(
        key: u64,
        width: i32,
        height: i32,
        viewport: eframe::egui::epaint::ViewportInPixels,
    ) {
        let Some((gl, framebuffer)) = PICTURES.with(|pictures| {
            pictures
                .borrow()
                .get(&key)
                .and_then(|(gl, framebuffer)| Some((gl.upgrade()?, *framebuffer)))
        }) else {
            return;
        };
        // SAFETY: In the browser every glow context wraps the page's one WebGL 2 context, on the
        // main thread, and `framebuffer` was made by `gl`, the context it was published with.
        // WebGL checks each call, so a name deleted since only raises a GL error.
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(framebuffer));
            gl.blit_framebuffer(
                0,
                0,
                width,
                height,
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.left_px + viewport.width_px,
                viewport.from_bottom_px + viewport.height_px,
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            );
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        }
    }
}

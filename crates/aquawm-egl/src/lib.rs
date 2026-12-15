//! Approved low-level safe-API shim.
//!
//! AquaWM's own crates forbid the `unsafe` keyword. A few low-level
//! operations necessarily cross an unsafe API boundary:
//!
//! * calloop's `Poll::register` is `unsafe` because the registered file
//!   descriptor must outlive its registration; this crate wraps a Wayland
//!   `Display` in an event source that owns the descriptor and unregisters
//!   it through calloop's lifecycle.
//! * (added in the real-hardware stage) EGL/GLES initialization through
//!   Smithay's `EGLDisplay::new` / `GlesRenderer::new`.
//!
//! Every public item here is safe; every unsafe block is minimal, documented,
//! and confined to this crate.

#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use calloop::error::Result as CalloopResult;
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
use std::io;
use std::os::fd::AsFd;
use wayland_server::Display;

pub use smithay::backend::egl::context::EGLContext;
pub use smithay::backend::egl::display::EGLDisplay;
pub use smithay::backend::renderer::gles::{GlesError, GlesRenderer};

/// Safe wrapper around Smithay's `EGLDisplay::new`.
///
/// Safety invariant enforced by the AquaWM architecture: all EGL/GLES
/// objects are created and used exclusively on the compositor main thread;
/// no worker threads touch EGL state.
#[allow(unsafe_code)]
pub fn new_egl_display<N>(
    native: N,
) -> std::result::Result<EGLDisplay, smithay::backend::egl::Error>
where
    N: smithay::backend::egl::native::EGLNativeDisplay + 'static,
{
    // SAFETY: see function contract above.
    unsafe { EGLDisplay::new(native) }
}

/// Safe wrapper around Smithay's `GlesRenderer::new`.
///
/// Safety invariant: the EGL context is never active on another thread; the
/// compositor is single-threaded with respect to rendering.
#[allow(unsafe_code)]
pub fn new_gles_renderer(context: EGLContext) -> std::result::Result<GlesRenderer, GlesError> {
    // SAFETY: see function contract above.
    unsafe { GlesRenderer::new(context) }
}

/// Safe calloop event source wrapping a `wayland_server::Display`.
///
/// Insert it into a calloop loop and dispatch from the callback:
///
/// ```ignore
/// handle.insert_source(WaylandSource::new(display), |(), display, data| {
///     display.dispatch_clients(&mut data.state)?;
///     Ok(PostAction::Continue)
/// })?;
/// ```
pub struct WaylandSource<State: 'static> {
    display: Display<State>,
    token: Option<Token>,
}

impl<State: 'static> WaylandSource<State> {
    pub fn new(display: Display<State>) -> Self {
        Self {
            display,
            token: None,
        }
    }
}

impl<State: 'static> EventSource for WaylandSource<State> {
    type Event = ();
    type Metadata = Display<State>;
    type Ret = io::Result<PostAction>;
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        _readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        if self.token != Some(token) {
            return Ok(PostAction::Continue);
        }
        callback((), &mut self.display)
    }

    #[allow(unsafe_code)]
    fn register(&mut self, poll: &mut Poll, token_factory: &mut TokenFactory) -> CalloopResult<()> {
        let token = token_factory.token();
        // SAFETY: `self.display` is owned by this event source and is only
        // dropped after calloop calls `unregister` (or tears the loop down
        // while unregistering all sources), so the registered descriptor
        // outlives the registration.
        unsafe {
            poll.register(&self.display, Interest::READ, Mode::Level, token)?;
        }
        self.token = Some(token);
        Ok(())
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> CalloopResult<()> {
        let token = token_factory.token();
        poll.reregister(&self.display, Interest::READ, Mode::Level, token)?;
        self.token = Some(token);
        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> CalloopResult<()> {
        poll.unregister(&self.display)?;
        self.token = None;
        Ok(())
    }
}

impl<State: 'static> AsFd for WaylandSource<State> {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.display.as_fd()
    }
}

/// Bind the default framebuffer after offscreen rendering.
///
/// Smithay's `GlesTarget` for a texture target leaves its FBO bound when the
/// target is dropped, and only queues the FBO for deletion. On some GLES
/// drivers (notably Mesa on Wayland) sampling that texture in the same frame
/// fails unless the default framebuffer is explicitly re-bound before the
/// next target is made current. This helper performs that reset while the
/// renderer's EGL context is current.
#[allow(unsafe_code)]
pub fn reset_framebuffer(renderer: &mut GlesRenderer) -> Result<(), GlesError> {
    renderer.with_context(|gl| {
        // SAFETY: `with_context` makes the renderer's EGL context current.
        unsafe {
            use smithay::backend::renderer::gles::ffi;
            gl.BindFramebuffer(ffi::FRAMEBUFFER, 0);
        }
    })?;
    Ok(())
}

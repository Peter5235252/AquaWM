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
//! * Copying readback pixels into a client `wl_shm` buffer (screencopy). The
//!   borrow of the shared mapping is confined to Smithay's callback and all
//!   bounds are checked before copying.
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
use wayland_server::protocol::wl_buffer::WlBuffer;
use wayland_server::protocol::wl_shm;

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

/// Safely copy a tightly packed 32-bit pixel image into a client `wl_shm`
/// buffer in `ARGB8888` / `XRGB8888` layout, honouring buffer stride/offset.
///
/// `pixels` is expected to be `width * height * 4` bytes. If `flipped` is
/// true the source rows are treated as bottom-up and flipped while copying.
/// All bounds are validated before any memory is written; the raw pointer is
/// only used inside Smithay's callback for the duration of the borrow.
#[allow(unsafe_code)]
pub fn write_shm_argb(
    buffer: &WlBuffer,
    pixels: &[u8],
    width: u32,
    height: u32,
    flipped: bool,
) -> Result<(), String> {
    let result = smithay::wayland::shm::with_buffer_contents_mut(buffer, |ptr, len, data| {
        if data.width != width as i32 || data.height != height as i32 {
            return Err("buffer dimensions do not match capture size".to_string());
        }
        let row_bytes = (width as usize).checked_mul(4).ok_or("size overflow")?;
        if data.stride < row_bytes as i32 {
            return Err("buffer stride is smaller than row size".to_string());
        }
        if !matches!(
            data.format,
            wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
        ) {
            return Err("unsupported shm buffer format".to_string());
        }
        let needed = pixels.len();
        let rows = height as usize;
        if needed < row_bytes.saturating_mul(rows) || data.offset < 0 {
            return Err("source or buffer offset is invalid".to_string());
        }
        let offset = data.offset as usize;
        let stride = data.stride as usize;
        let last_row_start = offset
            .checked_add(stride.saturating_mul(rows.saturating_sub(1)))
            .ok_or("buffer offset overflow")?;
        let end = last_row_start
            .checked_add(row_bytes)
            .ok_or("buffer end overflow")?;
        if end > len {
            return Err("buffer mapping is too small".to_string());
        }
        // SAFETY: `ptr` is the start of the shm pool mapping and is valid for
        // `len` bytes for the duration of this callback. The checks above
        // guarantee every destination row [y*stride, y*stride+row_bytes) is
        // in bounds, and `pixels` contains at least `rows * row_bytes` bytes.
        // The client can mutate shared memory concurrently; this is a data
        // race inherent to the wl_shm protocol, and we only perform plain
        // byte copies with no references escaping the callback.
        unsafe {
            let base = ptr.add(offset);
            for y in 0..rows {
                let src_y = if flipped { rows - 1 - y } else { y };
                let src_start = src_y * row_bytes;
                let src = pixels
                    .get(src_start..src_start + row_bytes)
                    .ok_or("source slice out of bounds")?;
                std::ptr::copy_nonoverlapping(src.as_ptr(), base.add(y * stride), row_bytes);
            }
        }
        Ok(())
    });
    match result {
        Ok(inner) => inner,
        Err(e) => Err(format!("cannot access shm buffer: {e}")),
    }
}

/// Copy tightly packed RGBA8 pixels into a linear single-plane dmabuf
/// (`ABGR8888` / `XBGR8888` DRM layout). Bounds and plane layout are checked
/// before the write; the raw mapping pointer does not escape this function.
#[allow(unsafe_code)]
pub fn write_dmabuf_rgba(
    dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    pixels: &[u8],
    width: u32,
    height: u32,
    flipped: bool,
) -> Result<(), String> {
    use smithay::backend::allocator::dmabuf::{DmabufMappingMode, DmabufSyncFlags};
    if dmabuf.num_planes() != 1 {
        return Err("capture dmabuf must be single-plane".into());
    }
    let stride = dmabuf.strides().next().ok_or("missing dmabuf stride")? as usize;
    let offset = dmabuf.offsets().next().ok_or("missing dmabuf offset")? as usize;
    let row_bytes = (width as usize).checked_mul(4).ok_or("size overflow")?;
    let rows = height as usize;
    if stride < row_bytes || pixels.len() < row_bytes.saturating_mul(rows) {
        return Err("dmabuf layout does not match capture size".into());
    }
    let _ = dmabuf.sync_plane(0, DmabufSyncFlags::WRITE | DmabufSyncFlags::START);
    let mapping = dmabuf
        .map_plane(0, DmabufMappingMode::WRITE)
        .map_err(|e| format!("cannot map dmabuf plane: {e}"))?;
    let last_row = offset
        .checked_add(stride.saturating_mul(rows.saturating_sub(1)))
        .ok_or("dmabuf offset overflow")?;
    let end = last_row
        .checked_add(row_bytes)
        .ok_or("dmabuf end overflow")?;
    if end > mapping.length() {
        let _ = dmabuf.sync_plane(0, DmabufSyncFlags::WRITE | DmabufSyncFlags::END);
        return Err("dmabuf mapping is too small".into());
    }
    // SAFETY: `mapping` owns a valid mapping of at least `mapping.length()`
    // bytes for the lifetime of `mapping`; bounds above guarantee every row
    // destination lies in the mapping and `pixels` contains full rows.
    unsafe {
        let base = (mapping.ptr() as *mut u8).add(offset);
        for y in 0..rows {
            let src_y = if flipped { rows - 1 - y } else { y };
            let src = &pixels[src_y * row_bytes..(src_y + 1) * row_bytes];
            std::ptr::copy_nonoverlapping(src.as_ptr(), base.add(y * stride), row_bytes);
        }
    }
    let _ = dmabuf.sync_plane(0, DmabufSyncFlags::WRITE | DmabufSyncFlags::END);
    Ok(())
}

/// Safe wrapper around calloop's unsafe `Poll::register` for a borrowed FD
/// that is owned by a long-lived event source.
#[allow(unsafe_code)]
pub fn poll_register<F: AsFd>(
    poll: &mut Poll,
    fd: &F,
    interest: Interest,
    mode: Mode,
    token: Token,
) -> CalloopResult<()> {
    // SAFETY: calloop's Poll::register requires the FD to remain alive while
    // registered; the caller keeps the owning source alive until unregister.
    unsafe { poll.register(fd, interest, mode, token) }
}

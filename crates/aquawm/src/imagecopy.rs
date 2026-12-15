//! `ext-image-copy-capture-v1` + `ext-output-image-capture-source-v1`
//! implementation (wl_shm ARGB8888 output capture).

use crate::screencopy::{finish_capture_timeout, output_size_for};
use crate::state::AquaWM;
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::{
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
    backend::GlobalId,
    protocol::{wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_shm},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct ImageCopyCaptureState {
    #[allow(dead_code)]
    source_manager: GlobalId,
    #[allow(dead_code)]
    capture_manager: GlobalId,
}

pub struct SourceData {
    output_id: u64,
}
pub struct CursorSessionData {
    delivered: AtomicBool,
    output_id: u64,
}

pub struct SessionData {
    output_id: u64,
    paint_cursors: bool,
    width: u32,
    height: u32,
    active_frame: Arc<AtomicBool>,
}

pub struct FrameData {
    output_id: u64,
    buffer: Mutex<Option<WlBuffer>>,
    captured: AtomicBool,
    has_frame: Arc<AtomicBool>,
    paint_cursors: bool,
}

pub struct PendingExtCapture {
    pub frame: ExtImageCopyCaptureFrameV1,
    pub buffer: WlBuffer,
    pub output_id: u64,
    pub paint_cursors: bool,
}

impl ImageCopyCaptureState {
    pub fn new(dh: &DisplayHandle) -> Self {
        let source_manager =
            dh.create_global::<AquaWM, ExtOutputImageCaptureSourceManagerV1, _>(1, ());
        let capture_manager = dh.create_global::<AquaWM, ExtImageCopyCaptureManagerV1, _>(1, ());
        Self {
            source_manager,
            capture_manager,
        }
    }
}

fn send_session_constraints(
    state: &AquaWM,
    session: &ExtImageCopyCaptureSessionV1,
    output_id: u64,
) -> (u32, u32) {
    let size = output_size_for(state, output_id);
    let w = size.w.max(1) as u32;
    let h = size.h.max(1) as u32;
    session.buffer_size(w, h);
    session.shm_format(wl_shm::Format::Argb8888);
    if let Some(device) = state.dmabuf_main_device {
        session.dmabuf_device(device.to_ne_bytes().to_vec());
        if let Some(formats) = &state.dmabuf_render_formats {
            use smithay::backend::allocator::Fourcc;
            use std::collections::BTreeMap;
            let mut by_code: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
            for format in formats.iter() {
                if matches!(format.code, Fourcc::Abgr8888 | Fourcc::Xbgr8888)
                    && u64::from(format.modifier) == 0
                {
                    by_code.entry(format.code as u32).or_default().push(0u64);
                }
            }
            for (code, modifiers) in by_code {
                let mut bytes = Vec::with_capacity(modifiers.len() * 8);
                for modifier in modifiers {
                    bytes.extend_from_slice(&modifier.to_ne_bytes());
                }
                session.dmabuf_format(code, bytes);
            }
        }
    }
    session.done();
    (w, h)
}

impl GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, (), AquaWM> for ImageCopyCaptureState {
    fn bind(
        _state: &mut AquaWM,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, (), AquaWM> for ImageCopyCaptureState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        _manager: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            ext_output_image_capture_source_manager_v1::Request::CreateSource {
                source,
                output,
            } => {
                let output_id = state
                    .output_id_for_wl(&output)
                    .unwrap_or_else(|| state.active_output_id());
                data_init.init(source, SourceData { output_id });
            }
            ext_output_image_capture_source_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, SourceData, AquaWM> for ImageCopyCaptureState {
    fn request(
        _state: &mut AquaWM,
        _client: &Client,
        _source: &ExtImageCaptureSourceV1,
        request: ext_image_capture_source_v1::Request,
        _data: &SourceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AquaWM>,
    ) {
        if let ext_image_capture_source_v1::Request::Destroy = request {}
    }
}

impl GlobalDispatch<ExtImageCopyCaptureManagerV1, (), AquaWM> for ImageCopyCaptureState {
    fn bind(
        _state: &mut AquaWM,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, (), AquaWM> for ImageCopyCaptureState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        manager: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            ext_image_copy_capture_manager_v1::Request::CreateSession {
                session,
                source,
                options,
            } => {
                let output_id = source
                    .data::<SourceData>()
                    .map(|data| data.output_id)
                    .unwrap_or_else(|| state.active_output_id());
                let raw_options = match options {
                    WEnum::Value(value) => value.bits(),
                    WEnum::Unknown(raw) => raw,
                };
                if raw_options & !1 != 0 {
                    manager.post_error(
                        ext_image_copy_capture_manager_v1::Error::InvalidOption as u32,
                        "invalid capture options",
                    );
                    return;
                }
                let paint_cursors = raw_options & 1 != 0;
                let session = data_init.init(
                    session,
                    SessionData {
                        output_id,
                        paint_cursors,
                        width: 0,
                        height: 0,
                        active_frame: Arc::new(AtomicBool::new(false)),
                    },
                );
                let _ = send_session_constraints(state, &session, output_id);
            }
            ext_image_copy_capture_manager_v1::Request::CreatePointerCursorSession {
                session,
                source,
                pointer: _pointer,
            } => {
                let output_id = source
                    .data::<SourceData>()
                    .map(|data| data.output_id)
                    .unwrap_or_else(|| state.active_output_id());
                data_init.init(
                    session,
                    CursorSessionData {
                        delivered: AtomicBool::new(false),
                        output_id,
                    },
                );
            }
            ext_image_copy_capture_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, CursorSessionData, AquaWM>
    for ImageCopyCaptureState
{
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        cursor_session: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        data: &CursorSessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } => {
                if data.delivered.swap(true, Ordering::SeqCst) {
                    cursor_session.post_error(
                        ext_image_copy_capture_cursor_session_v1::Error::DuplicateSession as u32,
                        "cursor capture session already requested",
                    );
                    return;
                }
                let session = data_init.init(
                    session,
                    SessionData {
                        output_id: data.output_id,
                        paint_cursors: true,
                        width: 0,
                        height: 0,
                        active_frame: Arc::new(AtomicBool::new(false)),
                    },
                );
                send_session_constraints(state, &session, data.output_id);
                cursor_session.enter();
                let pos = state.pointer_location;
                cursor_session.position(pos.x.round() as i32, pos.y.round() as i32);
                cursor_session.hotspot(0, 0);
            }
            ext_image_copy_capture_cursor_session_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, SessionData, AquaWM> for ImageCopyCaptureState {
    fn request(
        _state: &mut AquaWM,
        _client: &Client,
        session: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        data: &SessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                if data.active_frame.swap(true, Ordering::SeqCst) {
                    session.post_error(
                        ext_image_copy_capture_session_v1::Error::DuplicateFrame as u32,
                        "a capture frame already exists for this session",
                    );
                    return;
                }
                let _ = (data.width, data.height);
                data_init.init(
                    frame,
                    FrameData {
                        output_id: data.output_id,
                        buffer: Mutex::new(None),
                        captured: AtomicBool::new(false),
                        has_frame: data.active_frame.clone(),
                        paint_cursors: data.paint_cursors,
                    },
                );
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, FrameData, AquaWM> for ImageCopyCaptureState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        frame: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &FrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                if data.captured.load(Ordering::SeqCst) {
                    frame.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured as u32,
                        "frame already captured",
                    );
                    return;
                }
                *data.buffer.lock().unwrap() = Some(buffer);
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if data.captured.load(Ordering::SeqCst) {
                    frame.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured as u32,
                        "frame already captured",
                    );
                    return;
                }
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    frame.post_error(
                        ext_image_copy_capture_frame_v1::Error::InvalidBufferDamage as u32,
                        "invalid damage region",
                    );
                }
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                if data.captured.swap(true, Ordering::SeqCst) {
                    frame.post_error(
                        ext_image_copy_capture_frame_v1::Error::AlreadyCaptured as u32,
                        "frame already captured",
                    );
                    return;
                }
                let buffer = data.buffer.lock().unwrap().take();
                let Some(buffer) = buffer else {
                    frame.post_error(
                        ext_image_copy_capture_frame_v1::Error::NoBuffer as u32,
                        "capture sent without attach_buffer",
                    );
                    return;
                };
                state.pending_ext_captures.push(PendingExtCapture {
                    frame: frame.clone(),
                    buffer,
                    output_id: data.output_id,
                    paint_cursors: data.paint_cursors,
                });
            }
            ext_image_copy_capture_frame_v1::Request::Destroy => {
                data.has_frame.store(false, Ordering::SeqCst);
                state
                    .pending_ext_captures
                    .retain(|pending| pending.frame.id() != frame.id());
            }
            _ => {}
        }
    }
}

/// Send the metadata and ready event for a completed ext capture.
pub fn finish_ext_capture(pending: &PendingExtCapture, width: i32, height: i32) {
    pending
        .frame
        .transform(smithay::reexports::wayland_server::protocol::wl_output::Transform::Normal);
    pending.frame.damage(0, 0, width.max(0), height.max(0));
    let (sec_hi, sec_lo, nsec) = finish_capture_timeout();
    pending.frame.presentation_time(sec_hi, sec_lo, nsec);
    pending.frame.ready();
}

/// Notify an ext capture frame that capture failed.
pub fn fail_ext_capture(pending: &PendingExtCapture) {
    pending
        .frame
        .failed(ext_image_copy_capture_frame_v1::FailureReason::Unknown);
}

// Unused protocol objects kept in type signatures for clarity.
#[allow(dead_code)]
fn _types(_: Option<WlOutput>, _: Option<WlSeat>) {}

smithay::reexports::wayland_server::delegate_global_dispatch!(AquaWM: [
    ExtOutputImageCaptureSourceManagerV1: ()
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtOutputImageCaptureSourceManagerV1: ()
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtImageCaptureSourceV1: SourceData
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_global_dispatch!(AquaWM: [
    ExtImageCopyCaptureManagerV1: ()
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtImageCopyCaptureManagerV1: ()
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtImageCopyCaptureSessionV1: SessionData
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtImageCopyCaptureCursorSessionV1: CursorSessionData
] => ImageCopyCaptureState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ExtImageCopyCaptureFrameV1: FrameData
] => ImageCopyCaptureState);

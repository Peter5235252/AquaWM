//! `zwlr_screencopy_manager_v1` (version 2) implementation.
//!
//! Captures are queued here and serviced by the renderer at the end of the
//! next rendered frame (see `render::process_screencopies`). Only `wl_shm`
//! buffers in `ARGB8888`/`XRGB8888` layout are advertised.

use crate::state::AquaWM;
use smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::GlobalId,
    protocol::{wl_buffer::WlBuffer, wl_shm},
};
use smithay::utils::{Logical, Rectangle, Size};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct ScreencopyState {
    #[allow(dead_code)]
    global: GlobalId,
}

pub struct FrameData {
    pub output_id: u64,
    pub region: Rectangle<i32, Logical>,
    pub overlay_cursor: bool,
    pub used: AtomicBool,
}

pub struct PendingScreencopy {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub output_id: u64,
    pub region: Rectangle<i32, Logical>,
    pub overlay_cursor: bool,
    pub with_damage: bool,
}

/// Logical size of a specific output, or the active output if it vanished.
pub fn output_size_for(state: &AquaWM, output_id: u64) -> Size<i32, Logical> {
    state
        .output_entry(output_id)
        .and_then(|entry| entry.output.current_mode())
        .or_else(|| {
            state
                .active_output_ref()
                .and_then(|output| output.current_mode())
        })
        .map(|mode| (mode.size.w, mode.size.h).into())
        .unwrap_or_else(|| (1280, 800).into())
}

fn clipped_region(
    output: Size<i32, Logical>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Rectangle<i32, Logical> {
    let x0 = x.max(0).min(output.w.max(0));
    let y0 = y.max(0).min(output.h.max(0));
    let x1 = (x.saturating_add(width.max(0))).max(0).min(output.w.max(0));
    let y1 = (y.saturating_add(height.max(0)))
        .max(0)
        .min(output.h.max(0));
    Rectangle::new((x0, y0).into(), ((x1 - x0).max(0), (y1 - y0).max(0)).into())
}

fn send_shm_buffer_event(
    state: &AquaWM,
    frame: &ZwlrScreencopyFrameV1,
    protocol_version: u32,
    output_id: u64,
    region: Rectangle<i32, Logical>,
) {
    let logical = output_size_for(state, output_id);
    let (phys_w, phys_h) = state
        .output_entry(output_id)
        .and_then(|entry| entry.output.current_mode())
        .map(|mode| (mode.size.w.max(1), mode.size.h.max(1)))
        .unwrap_or((logical.w.max(1), logical.h.max(1)));
    let ratio_x = phys_w as f64 / logical.w.max(1) as f64;
    let ratio_y = phys_h as f64 / logical.h.max(1) as f64;
    let width = (region.size.w as f64 * ratio_x).round().max(0.0) as u32;
    let height = (region.size.h as f64 * ratio_y).round().max(0.0) as u32;
    frame.buffer(
        wl_shm::Format::Argb8888,
        width,
        height,
        width.saturating_mul(4),
    );
    tracing::debug!(
        protocol_version,
        frame_version = frame.version(),
        width,
        height,
        "screencopy buffer events"
    );
    if protocol_version >= 3 {
        let mut codes: Vec<u32> = Vec::new();
        if let Some(formats) = &state.dmabuf_render_formats {
            for code in [
                smithay::backend::allocator::Fourcc::Abgr8888,
                smithay::backend::allocator::Fourcc::Xbgr8888,
            ] {
                if formats.iter().any(|f| f.code == code) && !codes.contains(&(code as u32)) {
                    codes.push(code as u32);
                }
            }
        }
        for code in codes {
            frame.linux_dmabuf(code, width, height);
        }
        frame.buffer_done();
    }
}

impl ScreencopyState {
    pub fn new(dh: &DisplayHandle) -> Self {
        let global = dh.create_global::<AquaWM, ZwlrScreencopyManagerV1, _>(3, ());
        Self { global }
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, (), AquaWM> for ScreencopyState {
    fn bind(
        _state: &mut AquaWM,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, (), AquaWM> for ScreencopyState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => {
                let output_id = state
                    .output_id_for_wl(&output)
                    .unwrap_or_else(|| state.active_output_id());
                let out = output_size_for(state, output_id);
                let region = Rectangle::from_size(out);
                let frame = data_init.init(
                    frame,
                    FrameData {
                        output_id,
                        region,
                        overlay_cursor: overlay_cursor != 0,
                        used: AtomicBool::new(false),
                    },
                );
                send_shm_buffer_event(state, &frame, manager.version(), output_id, region);
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => {
                let output_id = state
                    .output_id_for_wl(&output)
                    .unwrap_or_else(|| state.active_output_id());
                let out = output_size_for(state, output_id);
                let region = clipped_region(out, x, y, width, height);
                let frame = data_init.init(
                    frame,
                    FrameData {
                        output_id,
                        region,
                        overlay_cursor: overlay_cursor != 0,
                        used: AtomicBool::new(false),
                    },
                );
                send_shm_buffer_event(state, &frame, manager.version(), output_id, region);
                if region.size.w <= 0 || region.size.h <= 0 {
                    frame.failed();
                }
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, FrameData, AquaWM> for ScreencopyState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &FrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                queue_capture(state, frame, buffer, data, false);
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                queue_capture(state, frame, buffer, data, true);
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {
                state
                    .pending_screencopies
                    .retain(|pending| pending.frame.id() != frame.id());
            }
            _ => {}
        }
    }
}

fn queue_capture(
    state: &mut AquaWM,
    frame: &ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    data: &FrameData,
    with_damage: bool,
) {
    if data.used.swap(true, Ordering::SeqCst) {
        frame.post_error(
            zwlr_screencopy_frame_v1::Error::AlreadyUsed as u32,
            "frame object already used for copy",
        );
        return;
    }
    if !buffer.is_alive() {
        frame.failed();
        return;
    }
    state.pending_screencopies.push(PendingScreencopy {
        frame: frame.clone(),
        buffer,
        output_id: data.output_id,
        region: data.region,
        overlay_cursor: data.overlay_cursor,
        with_damage,
    });
}

/// Return the capture region clipped to the output, if valid.
pub fn valid_capture_region(
    region: Rectangle<i32, Logical>,
    output: Size<i32, Logical>,
) -> Option<Rectangle<i32, Logical>> {
    let clipped = clipped_region(
        output,
        region.loc.x,
        region.loc.y,
        region.size.w,
        region.size.h,
    );
    if clipped.size.w > 0 && clipped.size.h > 0 {
        Some(clipped)
    } else {
        None
    }
}

/// Current wall-clock time as (tv_sec_hi, tv_sec_lo, tv_nsec).
pub fn finish_capture_timeout() -> (u32, u32, u32) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = duration.as_secs();
    ((secs >> 32) as u32, secs as u32, duration.subsec_nanos())
}

/// Emit the timestamped success events for a completed frame.
pub fn finish_capture(pending: &PendingScreencopy, width: i32, height: i32) {
    if pending.with_damage {
        pending
            .frame
            .damage(0, 0, width.max(0) as u32, height.max(0) as u32);
    }
    pending
        .frame
        .flags(zwlr_screencopy_frame_v1::Flags::empty());
    let (sec_hi, sec_lo, nsec) = finish_capture_timeout();
    pending.frame.ready(sec_hi, sec_lo, nsec);
}

smithay::reexports::wayland_server::delegate_global_dispatch!(AquaWM: [
    ZwlrScreencopyManagerV1: ()
] => ScreencopyState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrScreencopyManagerV1: ()
] => ScreencopyState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrScreencopyFrameV1: FrameData
] => ScreencopyState);

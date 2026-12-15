//! Virtual pointer (`wlr-virtual-pointer-v1`) support. Virtual keyboard uses
//! Smithay's built-in `zwp_virtual_keyboard_v1` manager.

use crate::state::AquaWM;
use smithay::backend::input::{Axis, AxisSource, ButtonState};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent};
use smithay::reexports::wayland_protocols_wlr::virtual_pointer::v1::server::{
    zwlr_virtual_pointer_manager_v1::{self, ZwlrVirtualPointerManagerV1},
    zwlr_virtual_pointer_v1::{self, ZwlrVirtualPointerV1},
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, WEnum, backend::GlobalId,
};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use std::sync::Mutex;

pub struct VirtualPointerManagerState {
    #[allow(dead_code)]
    global: GlobalId,
}

#[derive(Default)]
pub struct VirtualPointerData {
    axis: Mutex<PendingAxis>,
}

#[derive(Default)]
struct PendingAxis {
    time: u32,
    source: Option<AxisSource>,
    values: Vec<(Axis, f64)>,
    v120: Vec<(Axis, i32)>,
    stops: Vec<Axis>,
}

impl VirtualPointerManagerState {
    pub fn new(dh: &DisplayHandle) -> Self {
        let global = dh.create_global::<AquaWM, ZwlrVirtualPointerManagerV1, _>(2, ());
        Self { global }
    }
}

impl GlobalDispatch<ZwlrVirtualPointerManagerV1, (), AquaWM> for VirtualPointerManagerState {
    fn bind(
        _state: &mut AquaWM,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrVirtualPointerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, (), AquaWM> for VirtualPointerManagerState {
    fn request(
        _state: &mut AquaWM,
        _client: &Client,
        _manager: &ZwlrVirtualPointerManagerV1,
        request: zwlr_virtual_pointer_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointer { seat: _seat, id } => {
                data_init.init(id, VirtualPointerData::default());
            }
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointerWithOutput {
                seat: _seat,
                output: _output,
                id,
            } => {
                data_init.init(id, VirtualPointerData::default());
            }
            zwlr_virtual_pointer_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

fn axis_from_wenum(
    axis: WEnum<smithay::reexports::wayland_server::protocol::wl_pointer::Axis>,
) -> Option<Axis> {
    match axis {
        WEnum::Value(
            smithay::reexports::wayland_server::protocol::wl_pointer::Axis::VerticalScroll,
        ) => Some(Axis::Vertical),
        WEnum::Value(
            smithay::reexports::wayland_server::protocol::wl_pointer::Axis::HorizontalScroll,
        ) => Some(Axis::Horizontal),
        _ => None,
    }
}

fn source_from_wenum(
    source: WEnum<smithay::reexports::wayland_server::protocol::wl_pointer::AxisSource>,
) -> Option<AxisSource> {
    use smithay::reexports::wayland_server::protocol::wl_pointer::AxisSource as W;
    match source {
        WEnum::Value(W::Wheel) => Some(AxisSource::Wheel),
        WEnum::Value(W::Finger) => Some(AxisSource::Finger),
        WEnum::Value(W::Continuous) => Some(AxisSource::Continuous),
        _ => None,
    }
}

fn button_state_from_wenum(
    state: WEnum<smithay::reexports::wayland_server::protocol::wl_pointer::ButtonState>,
) -> ButtonState {
    use smithay::reexports::wayland_server::protocol::wl_pointer::ButtonState as W;
    match state {
        WEnum::Value(W::Pressed) => ButtonState::Pressed,
        _ => ButtonState::Released,
    }
}

impl Dispatch<ZwlrVirtualPointerV1, VirtualPointerData, AquaWM> for VirtualPointerManagerState {
    fn request(
        state: &mut AquaWM,
        _client: &Client,
        _resource: &ZwlrVirtualPointerV1,
        request: zwlr_virtual_pointer_v1::Request,
        data: &VirtualPointerData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, AquaWM>,
    ) {
        match request {
            zwlr_virtual_pointer_v1::Request::Motion { time, dx, dy } => {
                let Some(output) = state.output_rect() else {
                    return;
                };
                let dx: f64 = dx;
                let dy: f64 = dy;
                let nx = (state.pointer_location.x + dx).clamp(
                    output.x as f64,
                    (output.x + output.w - 1).max(output.x) as f64,
                );
                let ny = (state.pointer_location.y + dy).clamp(
                    output.y as f64,
                    (output.y + output.h - 1).max(output.y) as f64,
                );
                let pos: Point<f64, Logical> = (nx, ny).into();
                state.pointer_location = pos;
                let serial = SERIAL_COUNTER.next_serial();
                let under = state.pointer_focus_under(pos);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.motion(
                        state,
                        under.clone(),
                        &MotionEvent {
                            location: pos,
                            serial,
                            time,
                        },
                    );
                    pointer.relative_motion(
                        state,
                        under,
                        &RelativeMotionEvent {
                            delta: (dx, dy).into(),
                            delta_unaccel: (dx, dy).into(),
                            utime: time as u64 * 1000,
                        },
                    );
                }
            }
            zwlr_virtual_pointer_v1::Request::MotionAbsolute {
                time,
                x,
                y,
                x_extent,
                y_extent,
            } => {
                let Some(output) = state.output_rect() else {
                    return;
                };
                if x_extent == 0 || y_extent == 0 {
                    return;
                }
                let fx = x as f64 / x_extent as f64;
                let fy = y as f64 / y_extent as f64;
                let pos: Point<f64, Logical> = (
                    output.x as f64 + fx * output.w as f64,
                    output.y as f64 + fy * output.h as f64,
                )
                    .into();
                state.pointer_location = pos;
                let serial = SERIAL_COUNTER.next_serial();
                let under = state.pointer_focus_under(pos);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.motion(
                        state,
                        under,
                        &MotionEvent {
                            location: pos,
                            serial,
                            time,
                        },
                    );
                }
            }
            zwlr_virtual_pointer_v1::Request::Button {
                time,
                button,
                state: button_state,
            } => {
                let button_state = button_state_from_wenum(button_state);
                let serial = SERIAL_COUNTER.next_serial();
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.button(
                        state,
                        &ButtonEvent {
                            button,
                            state: button_state,
                            serial,
                            time,
                        },
                    );
                }
            }
            zwlr_virtual_pointer_v1::Request::Axis { time, axis, value } => {
                if let Some(axis) = axis_from_wenum(axis) {
                    let mut pending = data.axis.lock().unwrap();
                    pending.time = time;
                    pending.values.push((axis, value));
                }
            }
            zwlr_virtual_pointer_v1::Request::AxisSource { axis_source } => {
                if let Some(source) = source_from_wenum(axis_source) {
                    data.axis.lock().unwrap().source = Some(source);
                }
            }
            zwlr_virtual_pointer_v1::Request::AxisStop { time, axis } => {
                if let Some(axis) = axis_from_wenum(axis) {
                    let mut pending = data.axis.lock().unwrap();
                    pending.time = time;
                    pending.stops.push(axis);
                }
            }
            zwlr_virtual_pointer_v1::Request::AxisDiscrete {
                time,
                axis,
                value,
                discrete,
            } => {
                if let Some(axis) = axis_from_wenum(axis) {
                    let mut pending = data.axis.lock().unwrap();
                    pending.time = time;
                    pending.values.push((axis, value));
                    pending.v120.push((axis, discrete));
                }
            }
            zwlr_virtual_pointer_v1::Request::Frame => {
                let mut pending = data.axis.lock().unwrap();
                if !pending.values.is_empty()
                    || !pending.v120.is_empty()
                    || !pending.stops.is_empty()
                {
                    let mut frame = AxisFrame::new(pending.time);
                    if let Some(source) = pending.source {
                        frame = frame.source(source);
                    }
                    for (axis, value) in pending.values.drain(..) {
                        frame = frame.value(axis, value);
                    }
                    for (axis, discrete) in pending.v120.drain(..) {
                        frame = frame.v120(axis, discrete);
                    }
                    for axis in pending.stops.drain(..) {
                        frame = frame.stop(axis);
                    }
                    if let Some(pointer) = state.seat.get_pointer() {
                        pointer.axis(state, frame);
                    }
                }
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.frame(state);
                }
            }
            zwlr_virtual_pointer_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

smithay::reexports::wayland_server::delegate_global_dispatch!(AquaWM: [
    ZwlrVirtualPointerManagerV1: ()
] => VirtualPointerManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrVirtualPointerManagerV1: ()
] => VirtualPointerManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(AquaWM: [
    ZwlrVirtualPointerV1: VirtualPointerData
] => VirtualPointerManagerState);

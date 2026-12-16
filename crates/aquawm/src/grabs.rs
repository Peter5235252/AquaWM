//! Pointer grabs for interactive window move/resize (Super+drag and
//! client-initiated xdg-shell moves/resizes).

use crate::focus::PointerFocus;
use crate::state::AquaWM;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab,
    PointerInnerHandle, RelativeMotionEvent,
};
use smithay::utils::{Logical, Point};

pub const EDGE_TOP: u8 = 1;
pub const EDGE_BOTTOM: u8 = 2;
pub const EDGE_LEFT: u8 = 4;
pub const EDGE_RIGHT: u8 = 8;

#[derive(Debug, Clone)]
pub enum GrabMode {
    Move {
        start_tiled: bool,
        orig_x: i32,
        orig_y: i32,
    },
    Resize {
        edges: u8,
        orig_x: i32,
        orig_y: i32,
        orig_w: i32,
        orig_h: i32,
    },
}

pub struct ViewGrab {
    pub start_data: PointerGrabStartData<AquaWM>,
    pub view_id: u64,
    pub mode: GrabMode,
    pub last_location: Point<f64, Logical>,
    /// False only while a tiled move drag is still below the click threshold.
    pub detached: bool,
}

impl PointerGrab<AquaWM> for ViewGrab {
    fn motion(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        _focus: Option<(PointerFocus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        self.last_location = event.location;
        let delta = event.location - self.start_data.location;
        match self.mode {
            GrabMode::Move {
                start_tiled,
                orig_x,
                orig_y,
            } => {
                if start_tiled && !self.detached {
                    if delta.x * delta.x + delta.y * delta.y <= 16.0 {
                        return;
                    }
                    data.detach_view_for_drag(self.view_id);
                    self.detached = true;
                }
                let nx = orig_x + delta.x.round() as i32;
                let ny = orig_y + delta.y.round() as i32;
                data.move_view_to(self.view_id, nx, ny);
                // Tiled drags preview the nearest tiling slot they will snap
                // back into on release; floating drags clear any old preview.
                data.update_drop_preview(self.view_id, start_tiled);
            }
            GrabMode::Resize {
                edges,
                orig_x,
                orig_y,
                orig_w,
                orig_h,
            } => {
                data.clear_drop_preview();
                let dx = delta.x.round() as i32;
                let dy = delta.y.round() as i32;
                let mut x = orig_x;
                let mut y = orig_y;
                let mut w = orig_w;
                let mut h = orig_h;
                if edges & EDGE_LEFT != 0 {
                    x = orig_x + dx;
                    w = orig_w - dx;
                }
                if edges & EDGE_RIGHT != 0 {
                    w = orig_w + dx;
                }
                if edges & EDGE_TOP != 0 {
                    y = orig_y + dy;
                    h = orig_h - dy;
                }
                if edges & EDGE_BOTTOM != 0 {
                    h = orig_h + dy;
                }
                if w < 100 {
                    if edges & EDGE_LEFT != 0 {
                        x = orig_x + orig_w - 100;
                    }
                    w = 100;
                }
                if h < 100 {
                    if edges & EDGE_TOP != 0 {
                        y = orig_y + orig_h - 100;
                    }
                    h = 100;
                }
                data.resize_view_to(self.view_id, x, y, w, h);
            }
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        focus: Option<(PointerFocus, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if !handle.current_pressed().contains(&self.start_data.button) {
            let redock = self.detached
                && matches!(
                    self.mode,
                    GrabMode::Move {
                        start_tiled: true,
                        ..
                    }
                );
            handle.unset_grab(self, data, event.serial, event.time, true);
            if redock {
                data.finish_tiled_drag(self.view_id);
            } else {
                data.finish_view_grab(self.view_id);
            }
        }
    }

    fn axis(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut AquaWM, handle: &mut PointerInnerHandle<'_, AquaWM>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut AquaWM,
        handle: &mut PointerInnerHandle<'_, AquaWM>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<AquaWM> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut AquaWM) {
        data.clear_drop_preview();
    }
}

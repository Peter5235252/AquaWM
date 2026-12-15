//! Input event processing (keyboard bindings, pointer focus/buttons/axis).

use crate::state::AquaWM;
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    ProximityState, TabletToolButtonEvent, TabletToolDescriptor, TabletToolEvent,
    TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState, TouchEvent,
};
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotionEvent, UpEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::tablet_manager::{TabletSeatTrait, TabletToolHandle};

impl AquaWM {
    fn tablet_tool_handle(&mut self, desc: &TabletToolDescriptor) -> Option<TabletToolHandle> {
        if let Some(handle) = self.tablet_tools.get(desc) {
            return Some(handle.clone());
        }
        let dh = self.display_handle.clone();
        let tablet_seat = self.seat.tablet_seat();
        let handle = tablet_seat.add_tool::<Self>(self, &dh, desc);
        self.tablet_tools.insert(desc.clone(), handle.clone());
        Some(handle)
    }

    fn focus_view_for_surface(&mut self, surface: &WlSurface) {
        if let Some(idx) = self.views.iter().position(|v| {
            v.window
                .wl_surface()
                .map(|s| s.as_ref() == surface)
                .unwrap_or(false)
        }) {
            let id = self.views[idx].id;
            if !self.views[idx].unmanaged {
                self.focus_view(Some(id));
            }
        }
    }

    fn tablet_tool<B: InputBackend>(
        &mut self,
        event: &impl TabletToolEvent<B>,
    ) -> Option<TabletToolHandle> {
        let desc = event.tool();
        self.tablet_tool_handle(&desc)
    }

    /// True when the currently focused surface holds an active locked-pointer
    /// constraint. Inactive constraints are activated on first motion.
    fn pointer_locked(&self) -> bool {
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let Some(focus) = pointer.current_focus() else {
            return false;
        };
        let Some(surface) = focus.wl_surface_owned() else {
            return false;
        };
        with_pointer_constraint::<Self, _, _>(&surface, &pointer, |constraint| {
            let Some(constraint) = constraint else {
                return false;
            };
            if !constraint.is_active() {
                constraint.activate();
            }
            matches!(&*constraint, PointerConstraint::Locked(_))
        })
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        // While the session is locked, all input belongs to the lock client's
        // own UI and desktop surfaces must not react.
        if self.locked {
            return;
        }
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time_msec(&event);
                let pressed = event.state() == KeyState::Pressed;
                let Some(keyboard) = self.seat.get_keyboard() else {
                    return;
                };
                let _ = keyboard.input::<(), _>(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |data, mods, sym| {
                        if pressed
                            && !data.seat.keyboard_shortcuts_inhibited()
                            && data.handle_keybinding(mods, sym.modified_sym())
                        {
                            FilterResult::Intercept(())
                        } else {
                            if !pressed {
                                data.end_mru_cycle();
                            }
                            FilterResult::Forward
                        }
                    },
                );
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                if self.pointer_locked() {
                    return;
                }
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bounds.w, bounds.h,
                ));
                let pos = event.position_transformed(size)
                    + smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                        bounds.x as f64,
                        bounds.y as f64,
                    ));
                self.pointer_location = pos;
                if let Some(idx) = self.output_at(pos)
                    && let Some(entry) = self.outputs.get(idx)
                {
                    self.active_output = entry.id;
                }
                let serial = SERIAL_COUNTER.next_serial();
                let under = self.pointer_focus_under(pos);
                let Some(pointer) = self.seat.get_pointer() else {
                    return;
                };
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerButton { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let button = event.button_code();
                let button_state = event.state();
                let Some(pointer) = self.seat.get_pointer() else {
                    return;
                };
                let location = pointer.current_location();
                self.pointer_location = location;
                if button_state == ButtonState::Pressed
                    && let Some(idx) = self.output_at(location)
                    && let Some(entry) = self.outputs.get(idx)
                {
                    self.active_output = entry.id;
                }
                let mut hit_view_id = None;
                if button_state == ButtonState::Pressed && !pointer.is_grabbed() {
                    if let Some((_, _, layer)) = self.layer_above_windows_under(location) {
                        if layer.can_receive_keyboard_focus() {
                            let target = self
                                .exclusive_layer_surface()
                                .unwrap_or_else(|| layer.wl_surface().clone());
                            self.focus_layer_surface(target);
                        }
                    } else if let Some(window) = self
                        .space
                        .element_under(location)
                        .map(|(window, _)| window.clone())
                    {
                        if let Some(idx) = self.views.iter().position(|v| v.window == window) {
                            let id = self.views[idx].id;
                            if !self.views[idx].unmanaged {
                                hit_view_id = Some(id);
                                self.focus_view(Some(id));
                            }
                        }
                    } else if let Some((_, _, layer)) = self.layer_surface_under(location) {
                        if layer.can_receive_keyboard_focus() {
                            let target = self
                                .exclusive_layer_surface()
                                .unwrap_or_else(|| layer.wl_surface().clone());
                            self.focus_layer_surface(target);
                        }
                    } else {
                        self.focus_view(None);
                    }
                }
                if button_state == ButtonState::Pressed
                    && !pointer.is_grabbed()
                    && let Some(view_id) = hit_view_id
                {
                    let logo = self
                        .seat
                        .get_keyboard()
                        .map(|k| k.modifier_state().logo)
                        .unwrap_or(false);
                    const BTN_LEFT: u32 = 0x110;
                    const BTN_RIGHT: u32 = 0x111;
                    if logo && (button == BTN_LEFT || button == BTN_RIGHT) {
                        self.begin_super_drag(view_id, button, button == BTN_RIGHT, serial);
                    }
                }
                if let Some(pointer) = self.seat.get_pointer() {
                    pointer.button(
                        self,
                        &ButtonEvent {
                            button,
                            state: button_state,
                            serial,
                            time: event.time_msec(),
                        },
                    );
                    pointer.frame(self);
                }
            }
            InputEvent::PointerAxis { event, .. } => {
                let source = event.source();
                let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
                    event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.0
                });
                let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
                    event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.0
                });
                let horizontal_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_discrete = event.amount_v120(Axis::Vertical);
                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_discrete {
                        frame = frame.v120(Axis::Horizontal, discrete as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_discrete {
                        frame = frame.v120(Axis::Vertical, discrete as i32);
                    }
                }
                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }
                let Some(pointer) = self.seat.get_pointer() else {
                    return;
                };
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            InputEvent::PointerMotion { event, .. } => {
                let delta = event.delta();
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                // Clamp the pointer to the desktop bounds so relative devices
                // cannot wander into dead space outside all outputs.
                let nx = (self.pointer_location.x + delta.x).clamp(
                    bounds.x as f64,
                    (bounds.x + bounds.w - 1).max(bounds.x) as f64,
                );
                let ny = (self.pointer_location.y + delta.y).clamp(
                    bounds.y as f64,
                    (bounds.y + bounds.h - 1).max(bounds.y) as f64,
                );
                let pos: smithay::utils::Point<f64, smithay::utils::Logical> = (nx, ny).into();
                self.pointer_location = pos;
                if let Some(idx) = self.output_at(pos)
                    && let Some(entry) = self.outputs.get(idx)
                {
                    self.active_output = entry.id;
                }
                let serial = SERIAL_COUNTER.next_serial();
                let under = self.pointer_focus_under(pos);
                let Some(pointer) = self.seat.get_pointer() else {
                    return;
                };
                let time = event.time_msec();
                pointer.motion(
                    self,
                    under.clone(),
                    &MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                let rel = RelativeMotionEvent {
                    delta,
                    delta_unaccel: event.delta_unaccel(),
                    utime: (time as u64) * 1000,
                };
                pointer.relative_motion(self, under, &rel);
                pointer.frame(self);
            }
            InputEvent::TouchDown { event } => {
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bounds.w, bounds.h,
                ));
                let pos = event.position_transformed(size)
                    + smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                        bounds.x as f64,
                        bounds.y as f64,
                    ));
                self.pointer_location = pos;
                let focus = self.pointer_focus_under(pos);
                if let Some((focus_target, _)) = &focus {
                    let surface = focus_target.wl_surface_owned();
                    if let Some(idx) = self.views.iter().position(|v| {
                        v.window
                            .wl_surface()
                            .map(|s| surface.as_ref() == Some(s.as_ref()))
                            .unwrap_or(false)
                    }) {
                        let id = self.views[idx].id;
                        if !self.views[idx].unmanaged {
                            self.focus_view(Some(id));
                        }
                    } else if let Some((_, _, layer)) = self.layer_above_windows_under(pos)
                        && layer.can_receive_keyboard_focus()
                    {
                        let target = self
                            .exclusive_layer_surface()
                            .unwrap_or_else(|| layer.wl_surface().clone());
                        self.focus_layer_surface(target);
                    }
                }
                let Some(touch) = self.seat.get_touch() else {
                    return;
                };
                let serial = SERIAL_COUNTER.next_serial();
                touch.down(
                    self,
                    focus,
                    &DownEvent {
                        slot: event.slot(),
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                touch.frame(self);
            }
            InputEvent::TouchMotion { event } => {
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bounds.w, bounds.h,
                ));
                let pos = event.position_transformed(size)
                    + smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                        bounds.x as f64,
                        bounds.y as f64,
                    ));
                let focus = self.pointer_focus_under(pos);
                let Some(touch) = self.seat.get_touch() else {
                    return;
                };
                touch.motion(
                    self,
                    focus,
                    &TouchMotionEvent {
                        slot: event.slot(),
                        location: pos,
                        time: event.time_msec(),
                    },
                );
            }
            InputEvent::TouchUp { event } => {
                let Some(touch) = self.seat.get_touch() else {
                    return;
                };
                let serial = SERIAL_COUNTER.next_serial();
                touch.up(
                    self,
                    &UpEvent {
                        slot: event.slot(),
                        serial,
                        time: event.time_msec(),
                    },
                );
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            InputEvent::TouchFrame { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.frame(self);
                }
            }
            InputEvent::TabletToolProximity { event } => {
                let Some(tablet) = self.tablet_handle.clone() else {
                    return;
                };
                let Some(tool) = self.tablet_tool(&event) else {
                    return;
                };
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bounds.w, bounds.h,
                ));
                let pos = event.position_transformed(size)
                    + smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                        bounds.x as f64,
                        bounds.y as f64,
                    ));
                let time = event.time_msec();
                match event.state() {
                    ProximityState::In => {
                        let focus = self.surface_under(pos);
                        if let Some((surface, _)) = &focus {
                            self.focus_view_for_surface(surface);
                        }
                        if let Some((surface, location)) = focus {
                            let serial = SERIAL_COUNTER.next_serial();
                            tool.proximity_in(pos, (surface, location), &tablet, serial, time);
                        }
                    }
                    ProximityState::Out => tool.proximity_out(time),
                }
            }
            InputEvent::TabletToolAxis { event } => {
                let Some(tablet) = self.tablet_handle.clone() else {
                    return;
                };
                let Some(tool) = self.tablet_tool(&event) else {
                    return;
                };
                let Some(bounds) = self.desktop_bounds() else {
                    return;
                };
                let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bounds.w, bounds.h,
                ));
                let pos = event.position_transformed(size)
                    + smithay::utils::Point::<f64, smithay::utils::Logical>::from((
                        bounds.x as f64,
                        bounds.y as f64,
                    ));
                self.pointer_location = pos;
                if event.pressure_has_changed() {
                    tool.pressure(event.pressure());
                }
                if event.distance_has_changed() {
                    tool.distance(event.distance());
                }
                if event.tilt_has_changed() {
                    tool.tilt(event.tilt());
                }
                if event.rotation_has_changed() {
                    tool.rotation(event.rotation());
                }
                if event.slider_has_changed() {
                    tool.slider_position(event.slider_position());
                }
                if event.wheel_has_changed() {
                    tool.wheel(event.wheel_delta(), event.wheel_delta_discrete());
                }
                let focus = self.surface_under(pos);
                if let Some((surface, _)) = &focus {
                    self.focus_view_for_surface(surface);
                }
                let serial = SERIAL_COUNTER.next_serial();
                tool.motion(pos, focus, &tablet, serial, event.time_msec());
            }
            InputEvent::TabletToolTip { event } => {
                let Some(tool) = self.tablet_tool(&event) else {
                    return;
                };
                let time = event.time_msec();
                match event.tip_state() {
                    TabletToolTipState::Down => {
                        let serial = SERIAL_COUNTER.next_serial();
                        tool.tip_down(serial, time);
                    }
                    TabletToolTipState::Up => tool.tip_up(time),
                }
            }
            InputEvent::TabletToolButton { event } => {
                let Some(tool) = self.tablet_tool(&event) else {
                    return;
                };
                let serial = SERIAL_COUNTER.next_serial();
                tool.button(
                    event.button(),
                    event.button_state(),
                    serial,
                    event.time_msec(),
                );
            }
            _ => {}
        }
    }

    #[allow(dead_code)]
    fn _type_check(&self, _: Option<WlSurface>) {}
}

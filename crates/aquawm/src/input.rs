//! Input event processing (keyboard bindings, pointer focus/buttons/axis).

use crate::state::AquaWM;
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;

impl AquaWM {
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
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
                        if pressed && data.handle_keybinding(mods, sym.modified_sym()) {
                            FilterResult::Intercept(())
                        } else {
                            FilterResult::Forward
                        }
                    },
                );
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let Some(output_geo) = self.space.output_geometry(&self.output) else {
                    return;
                };
                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
                self.pointer_location = pos;
                let serial = SERIAL_COUNTER.next_serial();
                let under = self.surface_under(pos);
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
            InputEvent::PointerMotion { .. } => {}
            _ => {}
        }
    }

    #[allow(dead_code)]
    fn _type_check(&self, _: Option<WlSurface>) {}
}

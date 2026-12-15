//! Pointer/touch focus target: distinguishes native Wayland surfaces from
//! XWayland surfaces so XDND drag-and-drop can bridge both worlds.

use crate::state::AquaWM;
use smithay::input::Seat;
use smithay::input::dnd::{DndFocus, OfferData, Source};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, MotionEvent, PointerTarget, RelativeMotionEvent,
};
use smithay::input::touch::{
    DownEvent, MotionEvent as TouchMotionEvent, ShapeEvent, TouchTarget, UpEvent,
};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::data_device::WlOfferData;
use smithay::xwayland::X11Surface;
use smithay::xwayland::xwm::XwmOfferData;
use std::borrow::Cow;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum PointerFocus {
    WlSurface(WlSurface),
    X11Surface(X11Surface),
}

impl PointerFocus {
    pub fn wl_surface_owned(&self) -> Option<WlSurface> {
        match self {
            PointerFocus::WlSurface(s) => Some(s.clone()),
            PointerFocus::X11Surface(s) => s.wl_surface(),
        }
    }
}

impl IsAlive for PointerFocus {
    fn alive(&self) -> bool {
        match self {
            PointerFocus::WlSurface(s) => s.alive(),
            PointerFocus::X11Surface(s) => s.alive(),
        }
    }
}

impl From<WlSurface> for PointerFocus {
    fn from(value: WlSurface) -> Self {
        PointerFocus::WlSurface(value)
    }
}

impl From<&WlSurface> for PointerFocus {
    fn from(value: &WlSurface) -> Self {
        PointerFocus::WlSurface(value.clone())
    }
}

impl From<X11Surface> for PointerFocus {
    fn from(value: X11Surface) -> Self {
        PointerFocus::X11Surface(value)
    }
}

impl WaylandFocus for PointerFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            PointerFocus::WlSurface(s) => Some(Cow::Borrowed(s)),
            PointerFocus::X11Surface(s) => s.wl_surface().map(Cow::Owned),
        }
    }

    fn same_client_as(&self, object_id: &ObjectId) -> bool {
        match self {
            PointerFocus::WlSurface(s) => s.same_client_as(object_id),
            PointerFocus::X11Surface(s) => s.same_client_as(object_id),
        }
    }
}

impl PointerTarget<AquaWM> for PointerFocus {
    fn enter(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &MotionEvent) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::enter(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::enter(s, seat, data, event),
        }
    }
    fn motion(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &MotionEvent) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::motion(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::motion(s, seat, data, event),
        }
    }
    fn relative_motion(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &RelativeMotionEvent) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::relative_motion(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::relative_motion(s, seat, data, event),
        }
    }
    fn button(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &ButtonEvent) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::button(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::button(s, seat, data, event),
        }
    }
    fn axis(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, frame: AxisFrame) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::axis(s, seat, data, frame),
            PointerFocus::X11Surface(s) => PointerTarget::axis(s, seat, data, frame),
        }
    }
    fn frame(&self, seat: &Seat<AquaWM>, data: &mut AquaWM) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::frame(s, seat, data),
            PointerFocus::X11Surface(s) => PointerTarget::frame(s, seat, data),
        }
    }
    fn gesture_swipe_begin(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GestureSwipeBeginEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_swipe_begin(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_swipe_begin(s, seat, data, event),
        }
    }
    fn gesture_swipe_update(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GestureSwipeUpdateEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_swipe_update(s, seat, data, event),
            PointerFocus::X11Surface(s) => {
                PointerTarget::gesture_swipe_update(s, seat, data, event)
            }
        }
    }
    fn gesture_swipe_end(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GestureSwipeEndEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_swipe_end(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_swipe_end(s, seat, data, event),
        }
    }
    fn gesture_pinch_begin(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GesturePinchBeginEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_pinch_begin(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_pinch_begin(s, seat, data, event),
        }
    }
    fn gesture_pinch_update(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GesturePinchUpdateEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_pinch_update(s, seat, data, event),
            PointerFocus::X11Surface(s) => {
                PointerTarget::gesture_pinch_update(s, seat, data, event)
            }
        }
    }
    fn gesture_pinch_end(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GesturePinchEndEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_pinch_end(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_pinch_end(s, seat, data, event),
        }
    }
    fn gesture_hold_begin(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GestureHoldBeginEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_hold_begin(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_hold_begin(s, seat, data, event),
        }
    }
    fn gesture_hold_end(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &GestureHoldEndEvent,
    ) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::gesture_hold_end(s, seat, data, event),
            PointerFocus::X11Surface(s) => PointerTarget::gesture_hold_end(s, seat, data, event),
        }
    }
    fn leave(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, serial: Serial, time: u32) {
        match self {
            PointerFocus::WlSurface(s) => PointerTarget::leave(s, seat, data, serial, time),
            PointerFocus::X11Surface(s) => PointerTarget::leave(s, seat, data, serial, time),
        }
    }
}

impl TouchTarget<AquaWM> for PointerFocus {
    fn down(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &DownEvent, seq: Serial) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::down(s, seat, data, event, seq),
            PointerFocus::X11Surface(s) => TouchTarget::down(s, seat, data, event, seq),
        }
    }
    fn up(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &UpEvent, seq: Serial) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::up(s, seat, data, event, seq),
            PointerFocus::X11Surface(s) => TouchTarget::up(s, seat, data, event, seq),
        }
    }
    fn motion(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &TouchMotionEvent,
        seq: Serial,
    ) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::motion(s, seat, data, event, seq),
            PointerFocus::X11Surface(s) => TouchTarget::motion(s, seat, data, event, seq),
        }
    }
    fn frame(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, seq: Serial) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::frame(s, seat, data, seq),
            PointerFocus::X11Surface(s) => TouchTarget::frame(s, seat, data, seq),
        }
    }
    fn cancel(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, seq: Serial) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::cancel(s, seat, data, seq),
            PointerFocus::X11Surface(s) => TouchTarget::cancel(s, seat, data, seq),
        }
    }
    fn shape(&self, seat: &Seat<AquaWM>, data: &mut AquaWM, event: &ShapeEvent, seq: Serial) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::shape(s, seat, data, event, seq),
            PointerFocus::X11Surface(s) => TouchTarget::shape(s, seat, data, event, seq),
        }
    }
    fn orientation(
        &self,
        seat: &Seat<AquaWM>,
        data: &mut AquaWM,
        event: &smithay::input::touch::OrientationEvent,
        seq: Serial,
    ) {
        match self {
            PointerFocus::WlSurface(s) => TouchTarget::orientation(s, seat, data, event, seq),
            PointerFocus::X11Surface(s) => TouchTarget::orientation(s, seat, data, event, seq),
        }
    }
}

pub enum FocusOfferData<S: Source> {
    Wayland(WlOfferData<S>),
    X11(XwmOfferData<S>),
}

impl<S: Source> OfferData for FocusOfferData<S> {
    fn disable(&self) {
        match self {
            FocusOfferData::Wayland(d) => d.disable(),
            FocusOfferData::X11(d) => d.disable(),
        }
    }
    fn drop(&self) {
        match self {
            FocusOfferData::Wayland(d) => d.drop(),
            FocusOfferData::X11(d) => d.drop(),
        }
    }
    fn validated(&self) -> bool {
        match self {
            FocusOfferData::Wayland(d) => d.validated(),
            FocusOfferData::X11(d) => d.validated(),
        }
    }
}

impl DndFocus<AquaWM> for PointerFocus {
    type OfferData<S: Source> = FocusOfferData<S>;

    fn enter<S: Source>(
        &self,
        data: &mut AquaWM,
        dh: &DisplayHandle,
        source: Arc<S>,
        seat: &Seat<AquaWM>,
        location: Point<f64, Logical>,
        serial: &Serial,
    ) -> Option<Self::OfferData<S>> {
        match self {
            PointerFocus::WlSurface(surface) => {
                DndFocus::enter(surface, data, dh, source, seat, location, serial)
                    .map(FocusOfferData::Wayland)
            }
            PointerFocus::X11Surface(surface) => {
                DndFocus::enter(surface, data, dh, source, seat, location, serial)
                    .map(FocusOfferData::X11)
            }
        }
    }

    fn motion<S: Source>(
        &self,
        data: &mut AquaWM,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<AquaWM>,
        location: Point<f64, Logical>,
        time: u32,
    ) {
        match self {
            PointerFocus::WlSurface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::Wayland(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::motion(surface, data, offer, seat, location, time)
            }
            PointerFocus::X11Surface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::X11(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::motion(surface, data, offer, seat, location, time)
            }
        }
    }

    fn leave<S: Source>(
        &self,
        data: &mut AquaWM,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<AquaWM>,
    ) {
        match self {
            PointerFocus::WlSurface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::Wayland(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::leave(surface, data, offer, seat)
            }
            PointerFocus::X11Surface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::X11(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::leave(surface, data, offer, seat)
            }
        }
    }

    fn drop<S: Source>(
        &self,
        data: &mut AquaWM,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<AquaWM>,
    ) {
        match self {
            PointerFocus::WlSurface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::Wayland(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::drop(surface, data, offer, seat)
            }
            PointerFocus::X11Surface(surface) => {
                let offer = match offer {
                    Some(FocusOfferData::X11(o)) => Some(o),
                    None => None,
                    _ => return,
                };
                DndFocus::drop(surface, data, offer, seat)
            }
        }
    }
}

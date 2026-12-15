//! Smithay handler trait implementations and client state.

use crate::state::AquaWM;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{PopupKind, find_popup_root_surface, get_popup_toplevel_coords};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId as WaylandClientId, DisconnectReason,
};
use smithay::reexports::wayland_server::protocol::wl_buffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::SERIAL_COUNTER;
use smithay::utils::{Logical, Point, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::{
    DataControlHandler as ExtDataControlHandler, DataControlState as ExtDataControlState,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::wlr_data_control::{
    DataControlHandler as WlrDataControlHandler, DataControlState as WlrDataControlState,
};
use smithay::wayland::shell::wlr_layer::{
    Layer as WlrLayer, LayerSurface as WlrLayerSurface, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{Reorder, ResizeEdge as XwmResizeEdge, X11Window, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XwmHandler};
use tracing::error;

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: WaylandClientId) {}
    fn disconnected(&self, _client_id: WaylandClientId, _reason: DisconnectReason) {}
}

impl CompositorHandler for AquaWM {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(state) = client.get_data::<ClientState>() {
            &state.compositor_state
        } else if let Some(state) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            &state.compositor_state
        } else {
            panic!("client has no compositor state")
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.handle_surface_commit(surface);
    }
}

impl BufferHandler for AquaWM {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for AquaWM {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for AquaWM {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.cursor_status = crate::state::CursorStatus::Image(image);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client);
    }
}

impl SelectionHandler for AquaWM {
    type SelectionUserData = ();
}

impl DataDeviceHandler for AquaWM {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for AquaWM {}
impl ServerDndGrabHandler for AquaWM {}

impl OutputHandler for AquaWM {}

impl PrimarySelectionHandler for AquaWM {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl WlrDataControlHandler for AquaWM {
    fn data_control_state(&self) -> &WlrDataControlState {
        &self.wlr_data_control_state
    }
}

impl ExtDataControlHandler for AquaWM {
    fn data_control_state(&self) -> &ExtDataControlState {
        &self.ext_data_control_state
    }
}

impl WlrLayerShellHandler for AquaWM {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        _output: Option<WlOutput>,
        layer: WlrLayer,
        namespace: String,
    ) {
        self.add_layer_surface(surface, layer, namespace);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        self.remove_layer_surface(&surface);
    }
}

impl XdgShellHandler for AquaWM {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.add_toplevel(surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup_action(&surface);
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            error!("failed to track popup: {e}");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup_action(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };
        let Some(start_data) = check_pointer_grab(&seat, surface.wl_surface(), serial) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else {
            return;
        };
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let view_id = self.views[idx].id;
        let start_tiled = !self.views[idx].floating;
        if start_tiled {
            self.views[idx].floating = true;
            self.arrange();
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        let (x, y) = (self.views[idx].x, self.views[idx].y);
        let grab = crate::grabs::ViewGrab {
            start_data,
            view_id,
            mode: crate::grabs::GrabMode::Move {
                start_tiled,
                orig_x: x,
                orig_y: y,
            },
        };
        pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };
        let Some(start_data) = check_pointer_grab(&seat, surface.wl_surface(), serial) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else {
            return;
        };
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let view_id = self.views[idx].id;
        let start_tiled = !self.views[idx].floating;
        if start_tiled {
            self.views[idx].floating = true;
            self.arrange();
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        let (x, y, w, h) = (
            self.views[idx].x,
            self.views[idx].y,
            self.views[idx].w.max(1),
            self.views[idx].h.max(1),
        );
        let mut mask = 0u8;
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge;
        if matches!(
            edges,
            ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
        ) {
            mask |= crate::grabs::EDGE_TOP;
        }
        if matches!(
            edges,
            ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
        ) {
            mask |= crate::grabs::EDGE_BOTTOM;
        }
        if matches!(
            edges,
            ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
        ) {
            mask |= crate::grabs::EDGE_LEFT;
        }
        if matches!(
            edges,
            ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight
        ) {
            mask |= crate::grabs::EDGE_RIGHT;
        }
        let grab = crate::grabs::ViewGrab {
            start_data,
            view_id,
            mode: crate::grabs::GrabMode::Resize {
                edges: mask,
                orig_x: x,
                orig_y: y,
                orig_w: w,
                orig_h: h,
            },
        };
        pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        self.set_fullscreen(&surface, true);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.set_fullscreen(&surface, false);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.remove_toplevel(&surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.notify_title_changed(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.notify_title_changed(&surface);
    }
}

impl AquaWM {
    fn unconstrain_popup_action(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self
            .views
            .iter()
            .find(|v| {
                v.window
                    .toplevel()
                    .map(|t| t.wl_surface() == &root)
                    .unwrap_or(false)
            })
            .map(|v| v.window.clone())
        else {
            return;
        };
        let Some(output_geo) = self.space.output_geometry(&self.output) else {
            return;
        };
        let window_geo = self.space.element_geometry(&window).unwrap_or_default();
        let mut target = output_geo;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= window_geo.loc;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl XWaylandShellHandler for AquaWM {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl XwmHandler for AquaWM {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("XWM not initialized")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Err(e) = window.set_mapped(true) {
            error!("failed to map X11 window: {e}");
            return;
        }
        if self.view_index_by_x11(&window).is_some() {
            self.arrange();
            return;
        }
        self.add_x11_window(window, false, true);
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        if self.view_index_by_x11(&window).is_none() {
            self.add_x11_window(window, true, false);
        }
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.remove_x11_view(&window);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.remove_x11_view(&window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        self.x11_configure_request(&window, x, y, w, h);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        geometry: smithay::utils::Rectangle<i32, Logical>,
        _above: Option<X11Window>,
    ) {
        self.x11_configure_notify(
            &window,
            aquawm_core::Rect::new(
                geometry.loc.x,
                geometry.loc.y,
                geometry.size.w,
                geometry.size.h,
            ),
        );
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_maximized(true);
        self.arrange();
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_maximized(false);
        self.arrange();
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(true);
        if let Some(idx) = self.view_index_by_x11(&window) {
            self.views[idx].fullscreen = true;
            let id = self.views[idx].id;
            self.arrange();
            self.focus_view(Some(id));
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(false);
        if let Some(idx) = self.view_index_by_x11(&window) {
            self.views[idx].fullscreen = false;
            let id = self.views[idx].id;
            self.arrange();
            self.focus_view(Some(id));
        }
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, button: u32) {
        if let Some(idx) = self.view_index_by_x11(&window) {
            let id = self.views[idx].id;
            let serial = SERIAL_COUNTER.next_serial();
            self.start_x11_grab(id, button, false, 0, serial);
        }
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        button: u32,
        resize_edge: XwmResizeEdge,
    ) {
        if let Some(idx) = self.view_index_by_x11(&window) {
            let id = self.views[idx].id;
            let mut mask = 0u8;
            match resize_edge {
                XwmResizeEdge::Top => mask |= crate::grabs::EDGE_TOP,
                XwmResizeEdge::Bottom => mask |= crate::grabs::EDGE_BOTTOM,
                XwmResizeEdge::Left => mask |= crate::grabs::EDGE_LEFT,
                XwmResizeEdge::Right => mask |= crate::grabs::EDGE_RIGHT,
                XwmResizeEdge::TopLeft => mask |= crate::grabs::EDGE_TOP | crate::grabs::EDGE_LEFT,
                XwmResizeEdge::BottomLeft => {
                    mask |= crate::grabs::EDGE_BOTTOM | crate::grabs::EDGE_LEFT
                }
                XwmResizeEdge::TopRight => {
                    mask |= crate::grabs::EDGE_TOP | crate::grabs::EDGE_RIGHT
                }
                XwmResizeEdge::BottomRight => {
                    mask |= crate::grabs::EDGE_BOTTOM | crate::grabs::EDGE_RIGHT
                }
            }
            let serial = SERIAL_COUNTER.next_serial();
            self.start_x11_grab(id, button, true, mask, serial);
        }
    }
}

// Delegate trait implementations to the corresponding Smithay states.
smithay::delegate_compositor!(AquaWM);
smithay::delegate_shm!(AquaWM);
smithay::delegate_seat!(AquaWM);
smithay::delegate_data_device!(AquaWM);
smithay::delegate_output!(AquaWM);
smithay::delegate_xdg_shell!(AquaWM);
smithay::delegate_primary_selection!(AquaWM);
smithay::delegate_data_control!(AquaWM);
smithay::delegate_ext_data_control!(AquaWM);
smithay::delegate_layer_shell!(AquaWM);
smithay::delegate_xwayland_shell!(AquaWM);

// Keep unused imports referenced for clarity when features are toggled.
#[allow(dead_code)]
fn _unused(_: Option<ListeningSocketSource>, _: Point<i32, Logical>) {}

fn check_pointer_grab(
    seat: &Seat<AquaWM>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<smithay::input::pointer::GrabStartData<AquaWM>> {
    let pointer = seat.get_pointer()?;
    if !pointer.has_grab(serial) {
        return None;
    }
    let start_data = pointer.grab_start_data()?;
    let (focus, _) = start_data.focus.as_ref()?;
    if !focus.id().same_client_as(&surface.id()) {
        return None;
    }
    Some(start_data)
}

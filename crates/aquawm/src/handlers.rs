//! Smithay handler trait implementations and client state.

use crate::state::{AquaWM, SelectionOwner, selection_index};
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
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    clear_data_device_selection, request_data_device_client_selection, set_data_device_focus,
    set_data_device_selection,
};
use smithay::wayland::selection::ext_data_control::{
    DataControlHandler as ExtDataControlHandler, DataControlState as ExtDataControlState,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, clear_primary_selection,
    request_primary_client_selection, set_primary_selection,
};
use smithay::wayland::selection::wlr_data_control::{
    DataControlHandler as WlrDataControlHandler, DataControlState as WlrDataControlState,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::wlr_layer::{
    Layer as WlrLayer, LayerSurface as WlrLayerSurface, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{
    Reorder, ResizeEdge as XwmResizeEdge, WmWindowProperty, X11Window, XwmId,
};
use smithay::xwayland::{X11Surface, X11Wm, XwmHandler};
use std::os::unix::io::OwnedFd;
use tracing::{debug, error, warn};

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
    type SelectionUserData = SelectionTarget;

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        let idx = selection_index(ty);
        debug!(
            ?ty,
            has_source = source.is_some(),
            "wayland selection changed"
        );
        match source {
            Some(source) => {
                let mime_types = source.mime_types();
                self.selection_owner[idx] = SelectionOwner::Wayland;
                if let Some(xwm) = self.xwm.as_mut() {
                    if let Err(e) = xwm.new_selection(ty, Some(mime_types)) {
                        warn!("failed to advertise Wayland selection to X11: {e}");
                    }
                    // `X11Wm::new_selection` queues SetSelectionOwner without
                    // flushing; a tiny synchronous query flushes it immediately
                    // so X11 clients see the new owner without waiting for an
                    // unrelated X event.
                    let _ = xwm.get_randr_primary_output();
                } else {
                    self.selection_owner[idx] = SelectionOwner::None;
                }
            }
            None => {
                // Only clear the X11 proxy if this target was actually sourced
                // from a Wayland client; a dying old source must not clobber
                // an X11-owned selection.
                if self.selection_owner[idx] == SelectionOwner::Wayland {
                    self.selection_owner[idx] = SelectionOwner::None;
                    if let Some(xwm) = self.xwm.as_mut() {
                        if let Err(e) = xwm.new_selection(ty, None) {
                            debug!("failed to clear X11 selection proxy: {e}");
                        }
                        let _ = xwm.get_randr_primary_output();
                    }
                }
            }
        }
    }

    fn send_selection(
        &mut self,
        _ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        user_data: &Self::SelectionUserData,
    ) {
        debug!(?user_data, %mime_type, "wayland client requested X11 selection");
        if let Some(xwm) = self.xwm.as_mut() {
            if let Err(e) = xwm.send_selection(*user_data, mime_type, fd, self.loop_handle.clone())
            {
                debug!("failed to read X11 selection for Wayland client: {e}");
            }
        }
    }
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

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        match property {
            WmWindowProperty::Title => self.notify_x11_changed(&window, true),
            WmWindowProperty::Class => self.notify_x11_changed(&window, false),
            _ => {}
        }
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, selection: SelectionTarget) -> bool {
        let owner = self.selection_owner[selection_index(selection)];
        debug!(?selection, ?owner, "X11 client requested selection");
        owner == SelectionOwner::Wayland
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        let result: Result<(), String> = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type.clone(), fd)
                    .map_err(|e| e.to_string())
            }
            SelectionTarget::Primary => {
                request_primary_client_selection(&self.seat, mime_type.clone(), fd)
                    .map_err(|e| e.to_string())
            }
        };
        match result {
            Ok(()) => debug!(?selection, %mime_type, "forwarded Wayland selection to X11"),
            Err(e) => debug!("Wayland selection unavailable for X11 client: {e}"),
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        debug!(?selection, ?mime_types, "X11 selection changed");
        self.selection_owner[selection_index(selection)] = SelectionOwner::X11;
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types, selection)
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types, selection)
            }
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        let idx = selection_index(selection);
        if self.selection_owner[idx] != SelectionOwner::X11 {
            return;
        }
        self.selection_owner[idx] = SelectionOwner::None;
        match selection {
            SelectionTarget::Clipboard => {
                clear_data_device_selection(&self.display_handle, &self.seat)
            }
            SelectionTarget::Primary => clear_primary_selection(&self.display_handle, &self.seat),
        }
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

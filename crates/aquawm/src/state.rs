//! Core compositor state: views/tiling, configuration application, protocol
//! request dispatch, and action handling.

use crate::focus::PointerFocus;
use crate::gamma::GammaControlManagerState;
use crate::imagecopy::{ImageCopyCaptureState, PendingExtCapture};
use crate::screencopy::{PendingScreencopy, ScreencopyState};
use crate::virtual_input::VirtualPointerManagerState;
use aquawm_config::{
    ClientId, ConfigProgram, ReloadSource, ServiceEvent, ServiceHandle, ServiceOptions,
    validate_apply_params,
};
use aquawm_core::config::resolve_wallpaper_path;
use aquawm_core::effects::Color;
use aquawm_core::font::render_warnbar_pixels;
use aquawm_core::image::decode_image;
use aquawm_core::rules::rule_matches;
use aquawm_core::tiling::{self, Layout};
use aquawm_core::warnbar::{WARN_BAR_HEIGHT, warn_bar_message};
use aquawm_core::{Action, Config, Rect};
use aquawm_proto::{
    self as proto, ActionParams, ApplyConfigResult, Event, OutputState, RpcError, StateSnapshot,
    WindowState, error_codes, method,
};
use serde_json::Value;
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::input::TabletToolDescriptor;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::desktop::{
    LayerSurface as DesktopLayerSurface, PopupManager, Space, Window, WindowSurfaceType,
    layer_map_for_output,
};
use smithay::input::keyboard::{ModifiersState, XkbConfig, xkb};
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::{EventLoop, LoopHandle, LoopSignal};
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_v1::ZwlrGammaControlV1;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{
    IsAlive, Logical, Physical, Point, Rectangle, SERIAL_COUNTER, Size, Transform,
};
use smithay::wayland::compositor::{CompositorState, get_parent, is_sync_subsurface, with_states};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState};
use smithay::wayland::fractional_scale::{FractionalScaleManagerState, with_fractional_scale};
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::input_method::{InputMethodManagerState, PopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::presentation::{PresentationFeedbackCachedState, PresentationState, Refresh};
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::ext_data_control;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control;
use smithay::wayland::session_lock::{LockSurface, SessionLockManagerState};
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::ShmState;
use smithay::wayland::tablet_manager::{
    PadDescriptor, PadHandle, TabletHandle, TabletManagerState, TabletToolHandle,
};
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Surface, X11Wm};
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::Instant;
use tracing::{debug, error, info, warn};

#[derive(Debug, Clone, PartialEq)]
pub enum CursorStatus {
    Hidden,
    Default,
    Image(smithay::input::pointer::CursorImageStatus),
}

#[derive(Debug, Clone)]
pub struct CompiledBinding {
    pub mods: u32,
    pub sym: xkb::Keysym,
    pub action: Action,
}

#[derive(Clone)]
pub struct FadeAnim {
    pub start: Instant,
    pub duration_ms: u32,
    pub from: f32,
    pub to: f32,
}

#[derive(Clone)]
pub struct MoveAnim {
    pub start: Instant,
    pub duration_ms: u32,
    pub from_x: f32,
    pub from_y: f32,
    pub from_w: f32,
    pub from_h: f32,
    pub to_x: f32,
    pub to_y: f32,
    pub to_w: f32,
    pub to_h: f32,
}

/// Highlighted target slot for a tiled window being dragged back into tiling.
#[derive(Clone, Copy, Debug)]
pub struct DropPreview {
    pub view_id: u64,
    pub output: u64,
    pub rect: Rect,
}

struct DropTarget {
    output_id: u64,
    /// Visible tiling order after inserting the dragged view at the nearest slot.
    new_order: Vec<u64>,
    preview: Rect,
}

#[derive(Clone)]
pub struct BorderAnim {
    pub start: Instant,
    pub duration_ms: u32,
    pub from: Color,
    pub to: Color,
}

/// Last rendered offscreen texture of a window, kept so closing a window can
/// fade out its final frame instead of popping it away.
pub struct LastFrame {
    pub texture: GlesTexture,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub revision: u64,
}

/// Cached blurred backdrop texture for a window. Invalidated by the global
/// scene revision whenever content, geometry, stacking, wallpaper or config
/// could have changed.
pub struct BlurCache {
    pub texture: GlesTexture,
    pub src_rect: Rectangle<i32, Physical>,
    pub window_rect: Rectangle<i32, Physical>,
    pub radius: i32,
    pub blur_radius: i32,
    pub passes: i32,
    pub scale_milli: u32,
    pub revision: u64,
}

pub struct ClosingGhost {
    pub texture: GlesTexture,
    pub output: u64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub radius: i32,
    pub from_opacity: f32,
    pub opacity: f32,
    pub start: Instant,
    pub duration_ms: u32,
}

#[derive(Debug, Clone)]
pub struct MruCycle {
    pub order: Vec<u64>,
    pub index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionOwner {
    #[default]
    None,
    Wayland,
    X11,
}

pub fn selection_index(target: SelectionTarget) -> usize {
    match target {
        SelectionTarget::Clipboard => 0,
        SelectionTarget::Primary => 1,
    }
}

pub struct ViewEntry {
    pub id: u64,
    pub window: Window,
    /// Stable id of the output this view belongs to.
    pub output: u64,
    pub workspace: u8,
    pub floating: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub sticky: bool,
    /// True for unmanaged override-redirect X11 surfaces (menus, tooltips).
    pub unmanaged: bool,
    /// Last rule outcome per field (for re-evaluation when rules/title change).
    pub rule_floating: Option<bool>,
    pub rule_workspace: Option<u8>,
    pub rule_fullscreen: Option<bool>,
    pub rule_maximized: Option<bool>,
    pub rule_sticky: Option<bool>,
    pub rule_opacity: Option<f32>,
    pub rule_border_color: Option<Color>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub configured_size: Option<(i32, i32)>,
    /// Last geometry pushed to the X11 window/frame (position changes matter).
    pub configured_x11_rect: Option<(i32, i32, i32, i32)>,
    /// Geometry to restore when leaving maximized/fullscreen.
    pub restore_geometry: Option<(i32, i32, i32, i32)>,
    pub rules_applied: bool,
    pub mapped_in_space: bool,
    pub render_x: f32,
    pub render_y: f32,
    pub render_w: f32,
    pub render_h: f32,
    pub anim: Option<MoveAnim>,
    pub opacity: f32,
    pub fade: Option<FadeAnim>,
    pub border_color: Color,
    pub border_target: Color,
    pub border_anim: Option<BorderAnim>,
    pub last_frame: Option<LastFrame>,
    pub blur_cache: Option<BlurCache>,
    pub foreign_toplevel: Option<ForeignToplevelHandle>,
}

pub struct OutputEntry {
    pub id: u64,
    pub output: Output,
    pub active_workspace: u8,
    pub workspace_layouts: Vec<Layout>,
    /// True for layouts explicitly chosen via layout actions; untouched
    /// workspaces follow the top-level default when config.layout changes.
    pub workspace_layout_custom: Vec<bool>,
    /// Explicit tiling/z-order preference list for managed views on this
    /// output, independent of ViewEntry storage order and visibility.
    pub view_order: Vec<u64>,
    pub vrr_active: bool,
    /// Initial placeholder output created before the backend registers its
    /// real outputs; udev removes it when the first DRM output appears.
    pub is_placeholder: bool,
}

impl OutputEntry {
    fn new(id: u64, output: Output, is_placeholder: bool) -> Self {
        Self {
            id,
            output,
            active_workspace: 0,
            workspace_layouts: vec![Layout::Master; 9],
            workspace_layout_custom: vec![false; 9],
            view_order: Vec::new(),
            vrr_active: false,
            is_placeholder,
        }
    }
}

#[derive(Default)]
pub struct WallpaperCache {
    pub tried_path: String,
    pub buffer: Option<MemoryRenderBuffer>,
    pub width: i32,
    pub height: i32,
}

#[derive(Default)]
pub struct WarnBarCache {
    pub key: Option<(i32, String)>,
    pub buffer: Option<MemoryRenderBuffer>,
}

pub struct AquaWM {
    pub start_time: Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, crate::CalloopData>,
    pub loop_signal: LoopSignal,
    pub space: Space<Window>,
    pub compositor_state: CompositorState,
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub dmabuf_formats: Option<FormatSet>,
    pub dmabuf_render_formats: Option<FormatSet>,
    pub dmabuf_main_device: Option<u64>,
    pub viewporter_state: ViewporterState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub xdg_activation_state: XdgActivationState,
    pub idle_inhibit_manager_state: IdleInhibitManagerState,
    pub idle_inhibitors: Vec<WlSurface>,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub cursor_shape_manager_state: CursorShapeManagerState,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub xdg_decoration_state: XdgDecorationState,
    pub relative_pointer_manager_state: RelativePointerManagerState,
    pub pointer_constraints_state: PointerConstraintsState,
    pub session_lock_state: SessionLockManagerState,
    pub lock_surfaces: Vec<(
        LockSurface,
        smithay::reexports::wayland_server::protocol::wl_output::WlOutput,
    )>,
    pub locked: bool,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    pub ext_data_control_state: ext_data_control::DataControlState,
    pub layer_shell_state: WlrLayerShellState,
    pub xwayland_shell_state: XWaylandShellState,
    pub xwm: Option<X11Wm>,
    pub x11_display: Option<u32>,
    pub hardware: Option<crate::udev::HardwareBackend>,
    pub pending_command: Option<String>,
    pub redraw_queued: bool,
    /// Monotonic scene content revision used to cache offscreen window and
    /// blur textures across redraws.
    pub scene_revision: u64,
    pub popups: PopupManager,
    pub outputs: Vec<OutputEntry>,
    pub active_output: u64,
    pub next_output_id: u64,
    pub pointer_location: Point<f64, Logical>,
    pub wallpaper: WallpaperCache,
    pub warnbar: WarnBarCache,
    pub cursor_buffer: MemoryRenderBuffer,
    pub shaders: crate::render::ShaderCache,

    pub config: Config,
    pub config_revision: u64,
    pub config_fallback: bool,
    pub config_path: PathBuf,
    pub config_service: Option<ServiceHandle>,
    pub compiled_bindings: Vec<CompiledBinding>,

    pub views: Vec<ViewEntry>,
    pub next_view_id: u64,
    pub focused: Option<u64>,
    /// Most-recently-focused window ids, newest first.
    pub focus_history: Vec<u64>,
    /// Stable snapshot of focus order while Alt-Tab is being held.
    pub mru_cycle: Option<MruCycle>,
    pub cursor_status: CursorStatus,
    pub closing: Vec<ClosingGhost>,
    pub drop_preview: Option<DropPreview>,
    /// Which way each selection target is currently bridged (clipboard, primary).
    pub selection_owner: [SelectionOwner; 2],
    /// Active drag-and-drop icon surface, if a client drag is in progress.
    pub dnd_icon: Option<WlSurface>,
    pub screencopy_state: ScreencopyState,
    pub pending_screencopies: Vec<PendingScreencopy>,
    pub image_copy_capture_state: ImageCopyCaptureState,
    pub pending_ext_captures: Vec<PendingExtCapture>,
    pub virtual_pointer_manager_state: VirtualPointerManagerState,
    pub virtual_keyboard_manager_state: VirtualKeyboardManagerState,
    pub presentation_state: PresentationState,
    pub presentation_seq: u64,
    pub text_input_manager_state: TextInputManagerState,
    pub input_method_manager_state: InputMethodManagerState,
    pub ime_popups: Vec<PopupSurface>,
    pub gamma_control_manager_state: GammaControlManagerState,
    pub gamma_control: Option<ZwlrGammaControlV1>,
    pub gamma_lut: Option<GammaLut>,
    pub gamma_dirty: bool,
    pub gamma_size: u32,
    pub tablet_manager_state: TabletManagerState,
    pub tablet_handle: Option<TabletHandle>,
    pub tablet_tools: HashMap<TabletToolDescriptor, TabletToolHandle>,
    pub tablet_pad: Option<PadHandle>,
    pub tablet_pad_descriptor: Option<PadDescriptor>,
    /// Libinput devices observed by the hardware backend, kept so live config
    /// reloads can re-apply pointer/touchpad settings.
    pub input_devices: Vec<smithay::reexports::input::Device>,
}

#[derive(Debug, Clone, Default)]
pub struct GammaLut {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

fn toplevel_meta(toplevel: &ToplevelSurface) -> (String, String) {
    with_states(toplevel.wl_surface(), |states| {
        let data = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .unwrap()
            .lock()
            .unwrap();
        (
            data.app_id.clone().unwrap_or_default(),
            data.title.clone().unwrap_or_default(),
        )
    })
}

pub fn window_meta(window: &Window) -> (String, String, Option<String>, bool) {
    if let Some(toplevel) = window.toplevel() {
        let (app_id, title) = toplevel_meta(toplevel);
        return (app_id, title, None, false);
    }
    if let Some(x11) = window.x11_surface() {
        let class = x11.class();
        let title = x11.title();
        return (class.clone(), title, Some(class), true);
    }
    (String::new(), String::new(), None, false)
}

pub(crate) fn initial_configure_sent(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .unwrap()
            .lock()
            .unwrap()
            .initial_configure_sent
    })
}

fn compile_bindings(config: &Config) -> Vec<CompiledBinding> {
    let mut out = Vec::new();
    for key in &config.bindings {
        let Ok(mods) = aquawm_core::parse_mods(&key.mods) else {
            continue;
        };
        let sym = xkb::keysym_from_name(&key.key, xkb::KEYSYM_CASE_INSENSITIVE);
        if sym == xkb::Keysym::NoSymbol {
            continue;
        }
        out.push(CompiledBinding {
            mods,
            sym,
            action: key.action.clone(),
        });
    }
    out
}

/// Reap spawned children on a single background thread so detached apps do
/// not accumulate as zombies for the lifetime of the compositor.
fn reap_child(child: Child) {
    static REAPER: OnceLock<mpsc::Sender<Child>> = OnceLock::new();
    let tx = REAPER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Child>();
        let _ = std::thread::Builder::new()
            .name("aquawm-reaper".into())
            .spawn(move || {
                while let Ok(mut child) = rx.recv() {
                    let _ = child.wait();
                }
            });
        tx
    });
    let _ = tx.send(child);
}

fn spawn_detached(
    argv: &[String],
    env: &std::collections::BTreeMap<String, String>,
    wayland_display: &std::ffi::OsStr,
    x11_display: Option<u32>,
) -> Result<(), String> {
    if argv.is_empty() || argv[0].is_empty() {
        return Err("empty argv".into());
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .envs(env)
        .env("WAYLAND_DISPLAY", wayland_display)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if let Some(display) = x11_display {
        cmd.env("DISPLAY", format!(":{display}"));
    } else {
        cmd.env_remove("DISPLAY");
    }
    cmd.process_group(0);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    reap_child(child);
    Ok(())
}

#[derive(Default, Clone, Copy, PartialEq)]
struct RuleOutcome {
    floating: Option<bool>,
    workspace: Option<u8>,
    fullscreen: Option<bool>,
    maximized: Option<bool>,
    sticky: Option<bool>,
    opacity: Option<f32>,
    border_color: Option<Color>,
}

fn constrain_floating_xy(
    bounds: Rect,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    keep_visible: i32,
) -> (i32, i32) {
    if bounds.w <= 0 || bounds.h <= 0 {
        return (x, y);
    }
    let keep_x = keep_visible.min(w).max(1);
    let keep_y = keep_visible.min(h).max(1);
    let lo_x = bounds.x - w + keep_x;
    let hi_x = bounds.x + bounds.w - keep_x;
    let nx = if lo_x <= hi_x {
        x.clamp(lo_x, hi_x)
    } else {
        bounds.x + (bounds.w - w) / 2
    };
    let lo_y = bounds.y - h + keep_y;
    let hi_y = bounds.y + bounds.h - keep_y;
    let ny = if lo_y <= hi_y {
        y.clamp(lo_y, hi_y)
    } else {
        bounds.y + (bounds.h - h) / 2
    };
    (nx, ny)
}

fn rect_distance_sq(px: f64, py: f64, rect: Rect) -> f64 {
    let x0 = rect.x as f64;
    let y0 = rect.y as f64;
    let x1 = (rect.x + rect.w) as f64;
    let y1 = (rect.y + rect.h) as f64;
    let dx = if px < x0 {
        x0 - px
    } else if px > x1 {
        px - x1
    } else {
        0.0
    };
    let dy = if py < y0 {
        y0 - py
    } else if py > y1 {
        py - y1
    } else {
        0.0
    };
    dx * dx + dy * dy
}

impl AquaWM {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_loop: &mut EventLoop<'static, crate::CalloopData>,
        display_handle: &DisplayHandle,
        socket_name: OsString,
        config_program: Option<ConfigProgram>,
        config_path: PathBuf,
        config_socket: PathBuf,
        defer_config_program: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dh = display_handle;
        let compositor_state = CompositorState::new::<Self>(dh);
        let dmabuf_state = DmabufState::new();
        let viewporter_state = ViewporterState::new::<Self>(dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(dh);
        let idle_inhibit_manager_state = IdleInhibitManagerState::new::<Self>(dh);
        let keyboard_shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Self>(dh);
        let cursor_shape_manager_state = CursorShapeManagerState::new::<Self>(dh);
        let foreign_toplevel_list_state = ForeignToplevelListState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let relative_pointer_manager_state = RelativePointerManagerState::new::<Self>(dh);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(dh);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(dh, |_| true);
        let screencopy_state = ScreencopyState::new(dh);
        let image_copy_capture_state = ImageCopyCaptureState::new(dh);
        let virtual_pointer_manager_state = VirtualPointerManagerState::new(dh);
        let virtual_keyboard_manager_state =
            VirtualKeyboardManagerState::new::<Self, _>(dh, |_| true);
        let presentation_state = PresentationState::new::<Self>(dh, 1);
        let text_input_manager_state = TextInputManagerState::new::<Self>(dh);
        let input_method_manager_state = InputMethodManagerState::new::<Self, _>(dh, |_| true);
        let gamma_control_manager_state = GammaControlManagerState::new(dh);
        let tablet_manager_state = TabletManagerState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(dh, "seat0");
        seat.add_keyboard(XkbConfig::default(), 600, 25)
            .map_err(|e| format!("failed to add keyboard: {e:?}"))?;
        seat.add_pointer();
        seat.add_touch();
        let data_device_state = DataDeviceState::new::<Self>(dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(dh);
        let wlr_data_control_state = wlr_data_control::DataControlState::new::<Self, _>(
            dh,
            Some(&primary_selection_state),
            |_| true,
        );
        let ext_data_control_state = ext_data_control::DataControlState::new::<Self, _>(
            dh,
            Some(&primary_selection_state),
            |_| true,
        );
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let xwayland_shell_state = XWaylandShellState::new::<Self>(dh);
        let popups = PopupManager::default();
        let (cursor_pixels, cursor_w, cursor_h) = make_default_cursor();
        let cursor_buffer = MemoryRenderBuffer::from_slice(
            &cursor_pixels,
            Fourcc::Abgr8888,
            Size::from((cursor_w, cursor_h)),
            1,
            Transform::Normal,
            None,
        );

        let output = Output::new(
            "winit".to_string(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "AquaWM".into(),
                model: "Winit".into(),
            },
        );
        let initial_mode = Mode {
            size: (1280, 800).into(),
            refresh: 60_000,
        };
        output.set_preferred(initial_mode);
        output.change_current_state(
            Some(initial_mode),
            Some(Transform::Normal),
            None,
            Some((0, 0).into()),
        );

        let mut space = Space::default();
        space.map_output(&output, (0, 0));

        // Config service: main-thread events arrive through a calloop channel.
        let (event_tx, event_channel) = channel::channel::<ServiceEvent>();
        let loop_handle = event_loop.handle();
        let channel_token = loop_handle
            .clone()
            .insert_source(event_channel, |event, _, data: &mut crate::CalloopData| {
                if let channel::Event::Msg(service_event) = event {
                    data.on_service_event(service_event);
                    crate::udev::sync_output_mode(data);
                    data.request_redraw();
                }
            })
            .ok();

        let mut config_service = None;
        let mut options =
            ServiceOptions::new(config_socket).with_deferred_config_program(defer_config_program);
        if let Some(program) = config_program {
            options = options.with_config_program(program);
        }
        match options.start(move |event| {
            let _ = event_tx.send(event);
        }) {
            Ok(handle) => {
                info!(
                    "config service listening on {}",
                    handle.socket_path().display()
                );
                config_service = Some(handle);
            }
            Err(e) => {
                error!("failed to start config service: {e}");
            }
        }
        let _ = channel_token;

        let config = Config::default();
        let compiled_bindings = compile_bindings(&config);

        Ok(Self {
            start_time: Instant::now(),
            socket_name,
            display_handle: dh.clone(),
            loop_handle,
            loop_signal: event_loop.get_signal(),
            space,
            compositor_state,
            dmabuf_state,
            dmabuf_global: None,
            dmabuf_formats: None,
            dmabuf_render_formats: None,
            dmabuf_main_device: None,
            viewporter_state,
            fractional_scale_state,
            xdg_activation_state,
            idle_inhibit_manager_state,
            idle_inhibitors: Vec::new(),
            keyboard_shortcuts_inhibit_state,
            cursor_shape_manager_state,
            foreign_toplevel_list_state,
            xdg_decoration_state,
            relative_pointer_manager_state,
            pointer_constraints_state,
            session_lock_state,
            lock_surfaces: Vec::new(),
            locked: false,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            seat,
            data_device_state,
            primary_selection_state,
            wlr_data_control_state,
            ext_data_control_state,
            layer_shell_state,
            xwayland_shell_state,
            xwm: None,
            x11_display: None,
            hardware: None,
            pending_command: None,
            redraw_queued: false,
            scene_revision: 0,
            popups,
            outputs: vec![OutputEntry::new(1, output, true)],
            active_output: 1,
            next_output_id: 2,
            pointer_location: (640.0, 400.0).into(),
            wallpaper: WallpaperCache::default(),
            warnbar: WarnBarCache::default(),
            cursor_buffer,
            shaders: crate::render::ShaderCache::default(),
            config,
            config_revision: 0,
            config_fallback: true,
            config_path,
            config_service,
            compiled_bindings,
            views: Vec::new(),
            next_view_id: 1,
            focused: None,
            focus_history: Vec::new(),
            mru_cycle: None,
            cursor_status: CursorStatus::Default,
            closing: Vec::new(),
            drop_preview: None,
            selection_owner: [SelectionOwner::None; 2],
            dnd_icon: None,
            screencopy_state,
            pending_screencopies: Vec::new(),
            image_copy_capture_state,
            pending_ext_captures: Vec::new(),
            virtual_pointer_manager_state,
            virtual_keyboard_manager_state,
            presentation_state,
            presentation_seq: 0,
            text_input_manager_state,
            input_method_manager_state,
            ime_popups: Vec::new(),
            gamma_control_manager_state,
            gamma_control: None,
            gamma_lut: None,
            gamma_dirty: false,
            gamma_size: 256,
            tablet_manager_state,
            tablet_handle: None,
            tablet_tools: HashMap::new(),
            tablet_pad: None,
            tablet_pad_descriptor: None,
            input_devices: Vec::new(),
        })
    }

    /// Advertise the renderer's dmabuf formats through linux-dmabuf-v1.
    /// Called once by each backend after its renderer exists.
    pub fn enable_dmabuf(
        &mut self,
        formats: FormatSet,
        render_formats: FormatSet,
        main_device: Option<u64>,
    ) {
        self.dmabuf_main_device = main_device;
        if self.dmabuf_global.is_some() || formats.indexset().is_empty() {
            return;
        }
        let formats_vec: Vec<_> = formats.iter().copied().collect();
        self.dmabuf_formats = Some(formats);
        self.dmabuf_render_formats = Some(render_formats);
        let global = self
            .dmabuf_state
            .create_global::<Self>(&self.display_handle, formats_vec);
        self.dmabuf_global = Some(global);
    }

    pub fn touch_scene(&mut self) {
        self.scene_revision = self.scene_revision.wrapping_add(1);
    }

    pub fn start_config_program(&self, env: &[(String, String)]) -> bool {
        self.config_service
            .as_ref()
            .map(|service| service.start_config_program(env))
            .unwrap_or(false)
    }

    /// Spawn a shell command with the Wayland (and, when available, X11)
    /// display environment.
    pub fn spawn_shell(&self, command: &str, x11_display: Option<u32>) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(command)
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        if let Some(display) = x11_display {
            cmd.env("DISPLAY", format!(":{display}"));
        } else {
            cmd.env_remove("DISPLAY");
        }
        cmd.process_group(0);
        match cmd.spawn() {
            Ok(child) => reap_child(child),
            Err(e) => warn!("failed to spawn command '{}': {e}", command),
        }
    }

    pub fn output_index_by_id(&self, id: u64) -> Option<usize> {
        self.outputs.iter().position(|entry| entry.id == id)
    }

    pub fn output_index_by_output(&self, output: &Output) -> Option<usize> {
        self.outputs
            .iter()
            .position(|entry| &entry.output == output)
    }

    pub fn active_output_index(&self) -> usize {
        self.output_index_by_id(self.active_output)
            .or_else(|| (!self.outputs.is_empty()).then_some(0))
            .unwrap_or(0)
    }

    pub fn active_output_id(&self) -> u64 {
        self.outputs
            .get(self.active_output_index())
            .map(|entry| entry.id)
            .unwrap_or(0)
    }

    pub fn active_output_entry(&self) -> Option<&OutputEntry> {
        self.outputs.get(self.active_output_index())
    }

    pub fn active_output_entry_mut(&mut self) -> Option<&mut OutputEntry> {
        let idx = self.active_output_index();
        self.outputs.get_mut(idx)
    }

    pub fn output_entry(&self, id: u64) -> Option<&OutputEntry> {
        self.outputs.iter().find(|entry| entry.id == id)
    }

    pub fn output_entry_mut(&mut self, id: u64) -> Option<&mut OutputEntry> {
        self.outputs.iter_mut().find(|entry| entry.id == id)
    }

    pub fn active_workspace(&self) -> u8 {
        self.active_output_entry()
            .map(|entry| entry.active_workspace)
            .unwrap_or(0)
    }

    pub fn active_layout(&self) -> Layout {
        let ws = self.active_workspace() as usize;
        self.active_output_entry()
            .and_then(|entry| entry.workspace_layouts.get(ws).copied())
            .unwrap_or(self.config.layout)
    }

    pub fn output_rect_for(&self, idx: usize) -> Option<Rect> {
        let entry = self.outputs.get(idx)?;
        self.space
            .output_geometry(&entry.output)
            .map(|geo| Rect::new(geo.loc.x, geo.loc.y, geo.size.w, geo.size.h))
    }

    /// Usable area for an output: output minus layer-shell exclusive zones and,
    /// while on built-in defaults, the fallback warning strip.
    pub fn usable_area_for(&self, idx: usize) -> Option<Rect> {
        let entry = self.outputs.get(idx)?;
        let full = self.output_rect_for(idx)?;
        let zone = {
            let map = layer_map_for_output(&entry.output);
            map.non_exclusive_zone()
        };
        // Keep the usable area inside the output even if a layer surface
        // reserves more space than the output has.
        let max_x = full.w.saturating_sub(1).max(0);
        let max_y = full.h.saturating_sub(1).max(0);
        let off_x = zone.loc.x.clamp(0, max_x);
        let off_y = zone.loc.y.clamp(0, max_y);
        let w = zone.size.w.max(1).min(full.w - off_x).max(1);
        let h = zone.size.h.max(1).min(full.h - off_y).max(1);
        let mut area = Rect::new(full.x + off_x, full.y + off_y, w, h);
        if self.warn_bar_active() {
            let inset = WARN_BAR_HEIGHT.min(area.h.saturating_sub(1));
            area.y += inset;
            area.h -= inset;
        }
        Some(area)
    }

    pub fn output_rect(&self) -> Option<Rect> {
        self.output_rect_for(self.active_output_index())
    }

    pub fn usable_area(&self) -> Option<Rect> {
        self.usable_area_for(self.active_output_index())
    }

    pub fn desktop_bounds(&self) -> Option<Rect> {
        let mut iter = (0..self.outputs.len()).filter_map(|idx| self.output_rect_for(idx));
        let first = iter.next()?;
        Some(iter.fold(first, |acc, r| {
            let x0 = acc.x.min(r.x);
            let y0 = acc.y.min(r.y);
            let x1 = (acc.x + acc.w).max(r.x + r.w);
            let y1 = (acc.y + acc.h).max(r.y + r.h);
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        }))
    }

    pub fn output_at(&self, pos: Point<f64, Logical>) -> Option<usize> {
        (0..self.outputs.len()).find(|&idx| {
            self.output_rect_for(idx).is_some_and(|rect| {
                pos.x >= rect.x as f64
                    && pos.x < (rect.x + rect.w) as f64
                    && pos.y >= rect.y as f64
                    && pos.y < (rect.y + rect.h) as f64
            })
        })
    }

    pub fn output_id_for_wl(
        &self,
        output: &smithay::reexports::wayland_server::protocol::wl_output::WlOutput,
    ) -> Option<u64> {
        let out = Output::from_resource(output)?;
        self.outputs
            .iter()
            .find(|entry| entry.output == out)
            .map(|entry| entry.id)
    }

    pub fn active_output_ref(&self) -> Option<&Output> {
        self.active_output_entry().map(|entry| &entry.output)
    }

    pub fn set_active_output(&mut self, id: u64) -> bool {
        if self.output_index_by_id(id).is_none() || self.active_output == id {
            return false;
        }
        self.active_output = id;
        true
    }

    /// Remove placeholder outputs (used when the udev backend maps its first
    /// real DRM output).
    pub fn remove_placeholder_outputs(&mut self) {
        let ids: Vec<u64> = self
            .outputs
            .iter()
            .filter(|entry| entry.is_placeholder)
            .map(|entry| entry.id)
            .collect();
        for id in ids {
            self.remove_output(id);
        }
    }

    /// Register a backend output and map it into the desktop coordinate space.
    pub fn add_output(&mut self, output: Output, position: (i32, i32)) -> u64 {
        self.space.map_output(&output, position);
        output.change_current_state(None, None, None, Some(position.into()));
        let id = self.next_output_id;
        self.next_output_id = self.next_output_id.saturating_add(1);
        let mut entry = OutputEntry::new(id, output, false);
        entry.workspace_layouts = vec![self.config.layout; 9];
        entry.workspace_layout_custom = vec![false; 9];
        self.outputs.push(entry);
        if self.outputs.len() == 1 || self.output_index_by_id(self.active_output).is_none() {
            self.active_output = id;
        }
        let active_ws = self
            .outputs
            .last()
            .map(|entry| entry.active_workspace)
            .unwrap_or(0);
        for view in &mut self.views {
            if view.output == 0 {
                view.output = id;
                view.workspace = active_ws;
            }
        }
        self.reflow_outputs();
        id
    }

    /// Compact outputs left-to-right in desktop space after connectors,
    /// modes, or scales change, shifting views on moved outputs by the same
    /// delta so relative window positions are preserved.
    pub fn reflow_outputs(&mut self) {
        let widths: Vec<i32> = self
            .outputs
            .iter()
            .map(|entry| {
                self.space
                    .output_geometry(&entry.output)
                    .map(|geo| geo.size.w)
                    .unwrap_or(1)
                    .max(1)
            })
            .collect();
        let mut shifts: Vec<(u64, i32)> = Vec::with_capacity(self.outputs.len());
        let mut x = 0i32;
        for (i, width) in widths.into_iter().enumerate() {
            let Some(entry) = self.outputs.get(i) else {
                continue;
            };
            let output = entry.output.clone();
            let id = entry.id;
            let old_x = self
                .space
                .output_geometry(&output)
                .map(|geo| geo.loc.x)
                .unwrap_or(x);
            let new_x = x;
            self.space.map_output(&output, (new_x, 0));
            output.change_current_state(None, None, None, Some((new_x, 0).into()));
            shifts.push((id, new_x - old_x));
            x = x.saturating_add(width);
        }
        for view in &mut self.views {
            if let Some((_, dx)) = shifts.iter().find(|(id, _)| *id == view.output)
                && *dx != 0
            {
                let dx = *dx;
                view.x += dx;
                view.render_x += dx as f32;
                if let Some(restore) = &mut view.restore_geometry {
                    restore.0 += dx;
                }
                view.blur_cache = None;
            }
        }
        self.touch_scene();
    }

    /// Unmap and remove an output (hot-unplug). Views assigned to it are moved
    /// to the first remaining output and made visible on its active workspace.
    pub fn remove_output(&mut self, id: u64) -> Option<Output> {
        let idx = self.output_index_by_id(id)?;
        let entry = self.outputs.remove(idx);
        self.space.unmap_output(&entry.output);
        let removed_order = entry.view_order.clone();
        let (fallback_id, fallback_ws) = self
            .outputs
            .first()
            .map(|entry| (entry.id, entry.active_workspace))
            .unwrap_or((0, 0));
        if self.active_output == id {
            self.active_output = fallback_id;
        }
        for view in &mut self.views {
            if view.output == id {
                view.output = fallback_id;
                view.workspace = fallback_ws;
                view.anim = None;
                view.blur_cache = None;
            }
        }
        if fallback_id != 0
            && let Some(fallback) = self.output_entry_mut(fallback_id)
        {
            for vid in removed_order {
                if !fallback.view_order.contains(&vid) {
                    fallback.view_order.push(vid);
                }
            }
        }
        self.reflow_outputs();
        self.contain_floating_views();
        // Also repairs focus if the focused window was on the removed output.
        self.arrange();
        Some(entry.output)
    }

    /// Push the currently configured output scale to fractional-scale clients
    /// on every known toplevel/layer surface.
    pub fn update_surface_scales(&mut self) {
        let mut surfaces: Vec<(WlSurface, f64)> = Vec::new();
        for view in &self.views {
            if let Some(surface) = view.window.wl_surface() {
                let scale = self
                    .output_entry(view.output)
                    .map(|entry| entry.output.current_scale().fractional_scale())
                    .unwrap_or(1.0);
                surfaces.push((surface.into_owned(), scale));
            }
        }
        for entry in &self.outputs {
            let scale = entry.output.current_scale().fractional_scale();
            let map = layer_map_for_output(&entry.output);
            for layer in map.layers() {
                surfaces.push((layer.wl_surface().clone(), scale));
            }
        }
        for (surface, scale) in surfaces {
            if !surface.alive() {
                continue;
            }
            with_states(&surface, |states| {
                with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
            });
        }
    }

    /// Apply the configured scale for one output. Returns true if it changed.
    pub fn sync_output_scale_at(&mut self, idx: usize) -> bool {
        let Some(entry) = self.outputs.get(idx) else {
            return false;
        };
        let name = entry.output.name();
        let desired = self.config.output_scale(&name) as f64;
        let current = entry.output.current_scale().fractional_scale();
        if (current - desired).abs() < 1e-4 {
            return false;
        }
        entry
            .output
            .change_current_state(None, None, Some(Scale::Fractional(desired)), None);
        debug!(output = name, current, desired, rect = ?self.output_rect_for(idx), "output scale changed");
        layer_map_for_output(&entry.output).arrange();
        self.warnbar.key = None;
        true
    }

    pub fn sync_all_output_scales(&mut self) {
        let mut changed = false;
        for idx in 0..self.outputs.len() {
            changed |= self.sync_output_scale_at(idx);
        }
        if changed {
            self.reflow_outputs();
            self.contain_floating_views();
            self.update_surface_scales();
            self.arrange();
        } else {
            self.update_surface_scales();
        }
    }

    pub fn warn_bar_active(&self) -> bool {
        self.config_fallback && self.config.autogenerated_warn
    }

    pub fn ensure_wallpaper(&mut self) {
        let path = resolve_wallpaper_path(&self.config.wallpaper);
        let path_str = path.to_string_lossy().into_owned();
        if self.wallpaper.tried_path == path_str {
            return;
        }
        self.wallpaper.tried_path = path_str.clone();
        self.touch_scene();
        match decode_image(&path) {
            Ok(img) => {
                let buffer = MemoryRenderBuffer::from_slice(
                    &img.rgba,
                    Fourcc::Abgr8888,
                    Size::from((img.width, img.height)),
                    1,
                    Transform::Normal,
                    None,
                );
                self.wallpaper.width = img.width;
                self.wallpaper.height = img.height;
                self.wallpaper.buffer = Some(buffer);
                info!("wallpaper: {}x{} from {}", img.width, img.height, path_str);
            }
            Err(e) => {
                self.wallpaper.buffer = None;
                self.wallpaper.width = 0;
                self.wallpaper.height = 0;
                if !self.config.wallpaper.is_empty() {
                    warn!("wallpaper: {e}");
                }
            }
        }
    }

    pub fn ensure_warnbar(&mut self, width: i32) {
        if !self.warn_bar_active() || width <= 0 {
            self.warnbar.key = None;
            self.warnbar.buffer = None;
            return;
        }
        let message = warn_bar_message(&self.config_path.display().to_string());
        let key = (width, message.clone());
        if self.warnbar.key.as_ref() == Some(&key) {
            return;
        }
        if let Some(img) = render_warnbar_pixels(width, &message) {
            let buffer = MemoryRenderBuffer::from_slice(
                &img.rgba,
                Fourcc::Abgr8888,
                Size::from((img.width, img.height)),
                1,
                Transform::Normal,
                None,
            );
            self.warnbar.buffer = Some(buffer);
            self.warnbar.key = Some(key);
        }
    }

    pub fn view_index_by_id(&self, id: u64) -> Option<usize> {
        self.views.iter().position(|v| v.id == id)
    }

    pub fn view_index_by_surface(&self, surface: &WlSurface) -> Option<usize> {
        self.views.iter().position(|v| {
            v.window
                .toplevel()
                .map(|t| t.wl_surface() == surface)
                .unwrap_or(false)
        })
    }

    fn view_toplevel(&self, idx: usize) -> Option<ToplevelSurface> {
        self.views[idx].window.toplevel().cloned()
    }

    pub fn configure_view(&mut self, idx: usize, w: i32, h: i32) {
        let w = w.max(1);
        let h = h.max(1);
        if let Some(toplevel) = self.view_toplevel(idx) {
            if self.views[idx].configured_size == Some((w, h)) {
                return;
            }
            self.views[idx].configured_size = Some((w, h));
            toplevel.with_pending_state(|state| {
                state.size = Some(Size::from((w, h)));
            });
            if initial_configure_sent(toplevel.wl_surface()) {
                toplevel.send_pending_configure();
            }
        } else if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
            let x = self.views[idx].x;
            let y = self.views[idx].y;
            let geometry = (x, y, w, h);
            if self.views[idx].configured_x11_rect == Some(geometry) {
                return;
            }
            self.views[idx].configured_size = Some((w, h));
            self.views[idx].configured_x11_rect = Some(geometry);
            let rect = smithay::utils::Rectangle::new((x, y).into(), (w, h).into());
            if let Err(e) = x11.configure(Some(rect)) {
                debug!("x11 configure failed: {e}");
            }
        }
    }

    fn place_view(&mut self, idx: usize) {
        let window = self.views[idx].window.clone();
        let loc = (
            self.views[idx].render_x.round() as i32,
            self.views[idx].render_y.round() as i32,
        );
        self.space.map_element(window, loc, false);
        self.views[idx].mapped_in_space = true;
    }

    /// Update a view's target geometry and animate position and/or size
    /// toward it. Position and resize are controlled independently by
    /// `animations.window_move` and `animations.window_resize`; if an
    /// animation is interrupted, it starts from the current rendered rect.
    fn set_view_geometry(&mut self, idx: usize, x: i32, y: i32, w: i32, h: i32) {
        let w = w.max(1);
        let h = h.max(1);
        let (old_x, old_y, old_w, old_h, target_changed, mapped) = {
            let v = &self.views[idx];
            (
                v.render_x,
                v.render_y,
                v.render_w.max(1.0),
                v.render_h.max(1.0),
                v.x != x || v.y != y || v.w != w || v.h != h,
                v.mapped_in_space,
            )
        };
        if !target_changed {
            return;
        }
        let anim_cfg = &self.config.animations;
        let can_anim = anim_cfg.enabled && anim_cfg.duration_ms > 0 && mapped;
        let pos_moving = (old_x - x as f32).abs() > 0.01 || (old_y - y as f32).abs() > 0.01;
        let size_moving = (old_w - w as f32).abs() > 0.01 || (old_h - h as f32).abs() > 0.01;
        let animate_pos = can_anim && anim_cfg.window_move && pos_moving;
        let animate_size = can_anim && anim_cfg.window_resize && size_moving;
        let duration_ms = anim_cfg.duration_ms.max(1) as u32;
        let now = Instant::now();
        let v = &mut self.views[idx];
        v.x = x;
        v.y = y;
        v.w = w;
        v.h = h;
        if !animate_pos && !animate_size {
            v.render_x = x as f32;
            v.render_y = y as f32;
            v.render_w = w as f32;
            v.render_h = h as f32;
            v.anim = None;
            return;
        }
        let from_x = if animate_pos { old_x } else { x as f32 };
        let from_y = if animate_pos { old_y } else { y as f32 };
        let from_w = if animate_size { old_w } else { w as f32 };
        let from_h = if animate_size { old_h } else { h as f32 };
        if !animate_pos {
            v.render_x = x as f32;
            v.render_y = y as f32;
        }
        if !animate_size {
            v.render_w = w as f32;
            v.render_h = h as f32;
        }
        v.anim = Some(MoveAnim {
            start: now,
            duration_ms,
            from_x,
            from_y,
            from_w,
            from_h,
            to_x: x as f32,
            to_y: y as f32,
            to_w: w as f32,
            to_h: h as f32,
        });
    }

    fn start_open_fade(&mut self, idx: usize) {
        let enabled = self.config.animations.enabled
            && self.config.animations.window_fade
            && self.config.animations.duration_ms > 0;
        if enabled {
            self.views[idx].opacity = 0.0;
            self.views[idx].fade = Some(FadeAnim {
                start: Instant::now(),
                duration_ms: self.config.animations.duration_ms as u32,
                from: 0.0,
                to: 1.0,
            });
        }
    }

    /// Animate the newly active workspace in: slide from the direction of
    /// travel and fade in. The previous workspace's last frames are captured
    /// as fading ghosts for a cross-fade effect.
    fn start_workspace_switch_animation(&mut self, prev: u8, new: u8) {
        let enabled = self.config.animations.enabled
            && self.config.animations.workspace_switch
            && self.config.animations.duration_ms > 0;
        if !enabled {
            return;
        }
        let duration = self.config.animations.duration_ms as u32;
        let now = Instant::now();
        let count = self.workspaces().max(1);
        let forward = (new + count - prev) % count;
        let direction: i32 = if forward <= count / 2 { 1 } else { -1 };
        let active = self.active_workspace();
        let output_id = self.active_output_id();
        let radius = self.config.decorations.corner_radius.max(0);
        let inactive_opacity = self.config.effects.inactive_opacity.clamp(0.1, 1.0);
        let mut ghosts: Vec<ClosingGhost> = Vec::new();
        for v in &mut self.views {
            if v.output != output_id
                || v.workspace != prev
                || v.sticky
                || v.fullscreen
                || !v.window.alive()
            {
                continue;
            }
            let Some(frame) = v.last_frame.take() else {
                continue;
            };
            let dim = if self.focused == Some(v.id) {
                1.0
            } else {
                inactive_opacity
            };
            let from_opacity =
                (v.opacity * dim * v.rule_opacity.unwrap_or(1.0) * 0.65).clamp(0.0, 1.0);
            ghosts.push(ClosingGhost {
                texture: frame.texture,
                output: v.output,
                x: frame.x,
                y: frame.y,
                w: frame.w,
                h: frame.h,
                radius,
                from_opacity,
                opacity: from_opacity,
                start: now,
                duration_ms: duration,
            });
        }
        self.closing.extend(ghosts);
        let mut updates = Vec::new();
        for idx in 0..self.views.len() {
            if self.views[idx].output != output_id
                || self.views[idx].workspace != active
                || !self.views[idx].window.alive()
            {
                continue;
            }
            let v = &mut self.views[idx];
            let from_x = v.x as f32 + 48.0 * direction as f32;
            let vw = v.w as f32;
            let vh = v.h as f32;
            v.render_x = from_x;
            v.render_y = v.y as f32;
            v.render_w = vw;
            v.render_h = vh;
            v.anim = Some(MoveAnim {
                start: now,
                duration_ms: duration,
                from_x,
                from_y: v.y as f32,
                from_w: vw,
                from_h: vh,
                to_x: v.x as f32,
                to_y: v.y as f32,
                to_w: vw,
                to_h: vh,
            });
            v.opacity = 0.0;
            v.fade = Some(FadeAnim {
                start: now,
                duration_ms: duration,
                from: 0.0,
                to: 1.0,
            });
            updates.push((idx, from_x.round() as i32, v.y));
        }
        for (idx, x, y) in updates {
            if idx < self.views.len() && self.views[idx].mapped_in_space {
                let window = self.views[idx].window.clone();
                self.space.map_element(window, (x, y), false);
            }
        }
    }

    /// Advance window position, opacity, border and close animations; called
    /// once per frame.
    pub fn tick_animations(&mut self) {
        let animating = !self.closing.is_empty()
            || self.views.iter().any(|v| {
                v.anim.is_some() || v.fade.is_some() || v.border_anim.is_some() || v.opacity < 0.999
            });
        if animating {
            self.touch_scene();
        }
        let now = Instant::now();
        let curve = self.config.animations.curve;
        let mut position_updates = Vec::new();
        for idx in 0..self.views.len() {
            if let Some(anim) = self.views[idx].anim.clone() {
                let elapsed = now.duration_since(anim.start).as_secs_f32() * 1000.0;
                let t = if anim.duration_ms == 0 {
                    1.0
                } else {
                    (elapsed / anim.duration_ms as f32).clamp(0.0, 1.0)
                };
                let eased = curve.apply(t);
                let rx = anim.from_x + (anim.to_x - anim.from_x) * eased;
                let ry = anim.from_y + (anim.to_y - anim.from_y) * eased;
                let rw = (anim.from_w + (anim.to_w - anim.from_w) * eased).max(1.0);
                let rh = (anim.from_h + (anim.to_h - anim.from_h) * eased).max(1.0);
                self.views[idx].render_x = rx;
                self.views[idx].render_y = ry;
                self.views[idx].render_w = rw;
                self.views[idx].render_h = rh;
                if t >= 1.0 {
                    self.views[idx].anim = None;
                    self.views[idx].render_x = anim.to_x;
                    self.views[idx].render_y = anim.to_y;
                    self.views[idx].render_w = anim.to_w;
                    self.views[idx].render_h = anim.to_h;
                }
                position_updates.push((idx, rx.round() as i32, ry.round() as i32));
            }
            if let Some(fade) = self.views[idx].fade.clone() {
                let elapsed = now.duration_since(fade.start).as_secs_f32() * 1000.0;
                let t = if fade.duration_ms == 0 {
                    1.0
                } else {
                    (elapsed / fade.duration_ms as f32).clamp(0.0, 1.0)
                };
                let eased = curve.apply(t).clamp(0.0, 1.0);
                self.views[idx].opacity =
                    (fade.from + (fade.to - fade.from) * eased).clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.views[idx].opacity = fade.to;
                    self.views[idx].fade = None;
                }
            }
            if let Some(anim) = self.views[idx].border_anim.clone() {
                let elapsed = now.duration_since(anim.start).as_secs_f32() * 1000.0;
                let t = if anim.duration_ms == 0 {
                    1.0
                } else {
                    (elapsed / anim.duration_ms as f32).clamp(0.0, 1.0)
                };
                self.views[idx].border_color =
                    Color::lerp(anim.from, anim.to, curve.apply(t).clamp(0.0, 1.0));
                if t >= 1.0 {
                    self.views[idx].border_color = anim.to;
                    self.views[idx].border_anim = None;
                }
            }
        }
        for ghost in &mut self.closing {
            let elapsed = now.duration_since(ghost.start).as_secs_f32() * 1000.0;
            let t = if ghost.duration_ms == 0 {
                1.0
            } else {
                (elapsed / ghost.duration_ms as f32).clamp(0.0, 1.0)
            };
            let eased = curve.apply(t).clamp(0.0, 1.0);
            ghost.opacity = (ghost.from_opacity * (1.0 - eased)).clamp(0.0, 1.0);
        }
        self.closing.retain(|ghost| ghost.opacity > 0.002);
        for (idx, x, y) in position_updates {
            if idx < self.views.len() && self.views[idx].mapped_in_space {
                let window = self.views[idx].window.clone();
                self.space.map_element(window, (x, y), false);
            }
        }
    }

    /// True while any per-frame animation still needs ticking.
    pub fn has_running_animations(&self) -> bool {
        !self.closing.is_empty()
            || self.views.iter().any(|v| {
                v.anim.is_some() || v.fade.is_some() || v.border_anim.is_some() || v.opacity < 0.999
            })
    }

    /// Recompute every view's target border color, optionally animating the
    /// change from its current color.
    pub fn sync_all_borders(&mut self, animate: bool) {
        let active = self.config.decorations.active_border;
        let inactive = self.config.decorations.inactive_border;
        let anim_enabled = self.config.animations.enabled
            && self.config.animations.border_transition
            && self.config.animations.duration_ms > 0;
        let duration = self.config.animations.duration_ms.max(0) as u32;
        let now = Instant::now();
        let focused = self.focused;
        for view in &mut self.views {
            let desired = if let Some(color) = view.rule_border_color {
                color
            } else if focused == Some(view.id) {
                active
            } else {
                inactive
            };
            if view.border_target == desired {
                continue;
            }
            let from = view.border_color;
            if animate && anim_enabled {
                view.border_anim = Some(BorderAnim {
                    start: now,
                    duration_ms: duration,
                    from,
                    to: desired,
                });
            } else {
                view.border_color = desired;
                view.border_anim = None;
            }
            view.border_target = desired;
        }
    }

    /// Capture a closing window's last rendered frame and fade it out.
    fn start_close_fade(&mut self, idx: usize) {
        let anim = &self.config.animations;
        if !anim.enabled || !anim.window_close || anim.duration_ms <= 0 {
            return;
        }
        let visible_on_output = {
            let view = &self.views[idx];
            self.output_entry(view.output)
                .map(|entry| view.sticky || view.workspace == entry.active_workspace)
                .unwrap_or(false)
        };
        let output_id = self.views[idx].output;
        let view = &mut self.views[idx];
        if !visible_on_output || view.fullscreen || !view.mapped_in_space || view.opacity <= 0.01 {
            return;
        }
        let Some(frame) = view.last_frame.take() else {
            return;
        };
        let radius = self.config.decorations.corner_radius.max(0);
        self.closing.push(ClosingGhost {
            texture: frame.texture,
            output: output_id,
            x: frame.x,
            y: frame.y,
            w: frame.w,
            h: frame.h,
            radius,
            from_opacity: view.opacity,
            opacity: view.opacity,
            start: Instant::now(),
            duration_ms: anim.duration_ms as u32,
        });
    }

    /// Topmost exclusive-keyboard layer surface on the overlay/top layers.
    pub fn exclusive_layer_surface(&self) -> Option<WlSurface> {
        let entry = self.active_output_entry()?;
        let map = layer_map_for_output(&entry.output);
        for layer in [Layer::Overlay, Layer::Top] {
            if let Some(layer) = map.layers_on(layer).rev().find(|layer| {
                layer.can_receive_keyboard_focus()
                    && layer.cached_state().keyboard_interactivity
                        == KeyboardInteractivity::Exclusive
            }) {
                return Some(layer.wl_surface().clone());
            }
        }
        None
    }

    pub fn focus_layer_surface(&mut self, surface: WlSurface) {
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, Some(surface), serial);
        }
    }

    /// Focus the topmost exclusive layer surface if there is one. Returns
    /// true if such a surface exists.
    pub fn focus_exclusive_layer(&mut self) -> bool {
        let Some(surface) = self.exclusive_layer_surface() else {
            return false;
        };
        let already =
            self.seat.get_keyboard().and_then(|k| k.current_focus()) == Some(surface.clone());
        if !already {
            self.focus_layer_surface(surface);
        }
        true
    }

    fn effective_keyboard_focus(&self, window_surface: Option<WlSurface>) -> Option<WlSurface> {
        self.exclusive_layer_surface().or(window_surface)
    }

    fn unmap_view(&mut self, idx: usize) {
        if self.views[idx].mapped_in_space {
            let window = self.views[idx].window.clone();
            self.space.unmap_elem(&window);
            self.views[idx].mapped_in_space = false;
        }
    }

    pub fn is_view_on_output(&self, output_id: u64, view: &ViewEntry) -> bool {
        let Some(entry) = self.output_entry(output_id) else {
            return false;
        };
        view.output == output_id && (view.sticky || view.workspace == entry.active_workspace)
    }

    pub fn is_view_on_active(&self, view: &ViewEntry) -> bool {
        self.is_view_on_output(self.active_output_id(), view)
    }

    pub fn is_view_visible_on_its_output(&self, view: &ViewEntry) -> bool {
        self.output_entry(view.output)
            .map(|entry| view.sticky || view.workspace == entry.active_workspace)
            .unwrap_or(false)
    }

    fn sync_view_order(&mut self) {
        let live: Vec<(u64, u64)> = self
            .views
            .iter()
            .filter(|v| v.window.alive() && !v.unmanaged)
            .map(|v| (v.id, v.output))
            .collect();
        for entry in &mut self.outputs {
            let out_id = entry.id;
            entry
                .view_order
                .retain(|id| live.iter().any(|(vid, out)| vid == id && *out == out_id));
        }
        for (vid, out_id) in live {
            if let Some(entry) = self.outputs.iter_mut().find(|entry| entry.id == out_id)
                && !entry.view_order.contains(&vid)
            {
                entry.view_order.push(vid);
            }
        }
    }

    fn ordered_tiled_ids(&self, output_id: u64) -> Vec<u64> {
        let Some(entry) = self.output_entry(output_id) else {
            return Vec::new();
        };
        entry
            .view_order
            .iter()
            .copied()
            .filter(|id| {
                self.view_index_by_id(*id).is_some_and(|idx| {
                    let v = &self.views[idx];
                    v.window.alive()
                        && v.rules_applied
                        && self.is_view_on_output(output_id, v)
                        && !v.floating
                        && !v.fullscreen
                        && !v.maximized
                        && !v.unmanaged
                })
            })
            .collect()
    }

    fn tiling_drop_target(&self, view_id: u64) -> Option<DropTarget> {
        let idx = self.view_index_by_id(view_id)?;
        let view = &self.views[idx];
        if !view.window.alive() || view.unmanaged || view.fullscreen || view.maximized {
            return None;
        }
        let output_id = view.output;
        let output_idx = self.output_index_by_id(output_id)?;
        let area = self.usable_area_for(output_idx)?;
        if area.w <= 0 || area.h <= 0 {
            return None;
        }
        let entry = self.output_entry(output_id)?;
        let layout = entry
            .workspace_layouts
            .get(entry.active_workspace as usize)
            .copied()
            .unwrap_or(self.config.layout);
        let mut reduced = self.ordered_tiled_ids(output_id);
        reduced.retain(|id| *id != view_id);
        let cx = view.x as f64 + view.w.max(1) as f64 * 0.5;
        let cy = view.y as f64 + view.h.max(1) as f64 * 0.5;
        let mut nearest: Option<(usize, f64)> = None;
        for (i, id) in reduced.iter().enumerate() {
            let Some(ti) = self.view_index_by_id(*id) else {
                continue;
            };
            let target_view = &self.views[ti];
            let target_rect = Rect::new(
                target_view.x,
                target_view.y,
                target_view.w.max(1),
                target_view.h.max(1),
            );
            let d = rect_distance_sq(cx, cy, target_rect);
            if nearest.is_none_or(|(_, best)| d < best) {
                nearest = Some((i, d));
            }
        }
        let insert_index = nearest.map(|(i, _)| i).unwrap_or(reduced.len());
        let mut new_order = reduced;
        new_order.insert(insert_index, view_id);
        let boxes = tiling::layout_boxes(
            layout,
            new_order.len() as i32,
            area,
            self.config.gaps,
            self.config.nmaster,
            self.config.mfact,
            self.config.split_ratio,
        );
        let preview = *boxes.get(insert_index)?;
        Some(DropTarget {
            output_id,
            new_order,
            preview,
        })
    }

    /// Update or clear the live tiling drop-target highlight while dragging.
    pub fn update_drop_preview(&mut self, view_id: u64, active: bool) {
        if !active {
            self.clear_drop_preview();
            return;
        }
        let visible_floating = self.view_index_by_id(view_id).is_some_and(|idx| {
            let v = &self.views[idx];
            v.window.alive() && v.floating && !v.fullscreen && !v.maximized && !v.unmanaged
        });
        if !visible_floating {
            self.clear_drop_preview();
            return;
        }
        let next = self.tiling_drop_target(view_id).map(|target| DropPreview {
            view_id,
            output: target.output_id,
            rect: target.preview,
        });
        let changed = match (&self.drop_preview, &next) {
            (Some(a), Some(b)) => a.output != b.output || a.rect != b.rect,
            (None, None) => false,
            _ => true,
        };
        self.drop_preview = next;
        if changed {
            self.touch_scene();
            self.request_redraw();
        }
    }

    pub fn clear_drop_preview(&mut self) {
        if self.drop_preview.take().is_some() {
            self.touch_scene();
            self.request_redraw();
        }
    }

    /// Reinsert a dragged tiled window into the nearest tiling slot and animate
    /// its snap back into the layout.
    pub fn finish_tiled_drag(&mut self, view_id: u64) {
        self.drop_preview = None;
        let Some(target) = self.tiling_drop_target(view_id) else {
            self.request_redraw();
            return;
        };
        let target_ws = self
            .output_entry(target.output_id)
            .map(|entry| entry.active_workspace)
            .unwrap_or(0);
        let Some(entry) = self.output_entry_mut(target.output_id) else {
            return;
        };
        if !entry.view_order.contains(&view_id) {
            entry.view_order.push(view_id);
        }
        let new_order = target.new_order;
        let mut slots: Vec<usize> = entry
            .view_order
            .iter()
            .enumerate()
            .filter(|(_, id)| new_order.contains(id))
            .map(|(slot, _)| slot)
            .collect();
        if slots.len() == new_order.len() {
            for (slot, id) in slots.drain(..).zip(new_order) {
                entry.view_order[slot] = id;
            }
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        self.views[idx].floating = false;
        self.views[idx].workspace = target_ws;
        self.active_output = target.output_id;
        self.touch_scene();
        self.arrange();
        if self
            .view_index_by_id(view_id)
            .is_some_and(|i| self.is_view_visible_on_its_output(&self.views[i]))
        {
            self.focus_view(Some(view_id));
        }
        self.request_redraw();
    }

    /// Tile active-workspace views, position floating/maximized views, and sync
    /// Space membership with workspace visibility, independently per output.
    pub fn arrange(&mut self) {
        self.touch_scene();
        self.views.retain(|v| v.window.alive());
        let alive_ids: Vec<u64> = self
            .views
            .iter()
            .filter(|v| v.window.alive())
            .map(|v| v.id)
            .collect();
        self.focus_history.retain(|id| alive_ids.contains(id));

        self.sync_view_order();

        // Hide views that are not on their output's active workspace. Sticky
        // views stay visible on their own output.
        let hidden: Vec<usize> = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                let visible = self
                    .output_entry(v.output)
                    .map(|entry| v.sticky || v.workspace == entry.active_workspace)
                    .unwrap_or(false);
                !visible || !v.window.alive()
            })
            .map(|(i, _)| i)
            .collect();
        for idx in hidden {
            self.unmap_view(idx);
        }

        // Stable stacking layers: tiled < floating < maximized < fullscreen <
        // unmanaged override-redirect surfaces. Focus changes raise within a
        // layer without ever putting tiles above a maximized/fullscreen window.
        for v in &self.views {
            let z = if v.unmanaged {
                50
            } else if v.fullscreen {
                40
            } else if v.maximized {
                30
            } else if v.floating {
                20
            } else {
                10
            };
            v.window.override_z_index(z);
        }

        let gaps = self.config.gaps.max(0);
        let output_ids: Vec<u64> = self.outputs.iter().map(|entry| entry.id).collect();
        for (oi, out_id) in output_ids.iter().copied().enumerate() {
            let Some(area) = self.usable_area_for(oi) else {
                continue;
            };
            let full_output = self.output_rect_for(oi).unwrap_or(area);
            let layout = self
                .output_entry(out_id)
                .and_then(|entry| {
                    entry
                        .workspace_layouts
                        .get(entry.active_workspace as usize)
                        .copied()
                })
                .unwrap_or(self.config.layout);
            // Compute gaps against the full usable area and reduce them
            // uniformly if the cells are too small, so every tiled view is
            // always placed with valid, non-overlapping geometry.
            let tiled: Vec<usize> = self
                .ordered_tiled_ids(out_id)
                .into_iter()
                .filter_map(|id| self.view_index_by_id(id))
                .collect();
            let count = tiled.len() as i32;
            let boxes = tiling::layout_boxes(
                layout,
                count,
                area,
                gaps,
                self.config.nmaster,
                self.config.mfact,
                self.config.split_ratio,
            );
            for (idx, tile) in tiled.iter().copied().zip(boxes) {
                self.set_view_geometry(idx, tile.x, tile.y, tile.w, tile.h);
                self.configure_view(idx, tile.w, tile.h);
                self.place_view(idx);
            }

            // Floating views keep their own geometry; give new ones a default.
            let floating: Vec<usize> = self
                .views
                .iter()
                .enumerate()
                .filter(|(_, v)| {
                    v.rules_applied
                        && self.is_view_on_output(out_id, v)
                        && v.floating
                        && !v.fullscreen
                        && !v.maximized
                })
                .map(|(i, _)| i)
                .collect();
            let mut cascade_slot = floating
                .iter()
                .filter(|idx| self.views[**idx].w > 0 && self.views[**idx].h > 0)
                .count();
            for idx in floating {
                if self.views[idx].w <= 0 || self.views[idx].h <= 0 {
                    let rect = Self::default_floating_rect(area, cascade_slot);
                    cascade_slot += 1;
                    self.set_view_geometry(idx, rect.x, rect.y, rect.w, rect.h);
                }
                let w = self.views[idx].w;
                let h = self.views[idx].h;
                self.configure_view(idx, w, h);
                self.place_view(idx);
            }

            // Maximized views fill the usable area above tiled/floating windows.
            let maximized: Vec<usize> = self
                .views
                .iter()
                .enumerate()
                .filter(|(_, v)| {
                    v.rules_applied
                        && self.is_view_on_output(out_id, v)
                        && v.maximized
                        && !v.fullscreen
                        && !v.unmanaged
                })
                .map(|(i, _)| i)
                .collect();
            for idx in maximized {
                self.set_view_geometry(idx, area.x, area.y, area.w, area.h);
                self.configure_view(idx, area.w, area.h);
                self.place_view(idx);
            }

            // Fullscreen view covers its whole output above layers. Other
            // active views still get arranged underneath.
            let fullscreen_idx = self
                .views
                .iter()
                .enumerate()
                .filter(|(_, v)| {
                    v.rules_applied
                        && self.is_view_on_output(out_id, v)
                        && v.fullscreen
                        && !v.unmanaged
                })
                .max_by_key(|(idx, v)| (self.focused == Some(v.id), *idx))
                .map(|(idx, _)| idx);
            if let Some(idx) = fullscreen_idx {
                self.set_view_geometry(
                    idx,
                    full_output.x,
                    full_output.y,
                    full_output.w,
                    full_output.h,
                );
                self.configure_view(idx, full_output.w, full_output.h);
                self.place_view(idx);
            }
        }

        // Keep focus valid if the focused view was destroyed/hidden.
        if let Some(focused) = self.focused {
            let still_visible = self
                .view_index_by_id(focused)
                .map(|i| {
                    let v = &self.views[i];
                    self.output_entry(v.output)
                        .map(|entry| v.sticky || v.workspace == entry.active_workspace)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if !still_visible {
                let top = self.recent_focus_on_active();
                self.focus_view(top);
            }
        }

        // Re-stack mapped windows deterministically by z-layer, then put the
        // focused window on top within its own layer.
        for idx in 0..self.views.len() {
            if self.views[idx].mapped_in_space && self.views[idx].window.alive() {
                let window = self.views[idx].window.clone();
                self.space.raise_element(&window, false);
            }
        }
        if let Some(focused) = self.focused
            && let Some(idx) = self.view_index_by_id(focused)
            && self.views[idx].mapped_in_space
        {
            let window = self.views[idx].window.clone();
            self.space.raise_element(&window, false);
        }
    }

    pub fn top_visible_view(&self) -> Option<u64> {
        self.views
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                v.rules_applied && self.is_view_on_active(v) && v.window.alive() && !v.unmanaged
            })
            .max_by_key(|(idx, v)| {
                let layer = if v.fullscreen {
                    40
                } else if v.maximized {
                    30
                } else if v.floating {
                    20
                } else {
                    10
                };
                let order = self
                    .output_entry(v.output)
                    .and_then(|entry| entry.view_order.iter().position(|id| *id == v.id))
                    .unwrap_or(*idx);
                (layer, order, *idx)
            })
            .map(|(_, v)| v.id)
    }

    fn record_focus_history(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.focus_history.retain(|h| *h != id);
            self.focus_history.insert(0, id);
            self.focus_history.truncate(64);
        }
        let alive_ids: Vec<u64> = self
            .views
            .iter()
            .filter(|v| v.window.alive())
            .map(|v| v.id)
            .collect();
        self.focus_history.retain(|h| alive_ids.contains(h));
    }

    pub fn end_mru_cycle(&mut self) {
        if self.mru_cycle.take().is_some() {
            let focused = self.focused;
            self.record_focus_history(focused);
        }
    }

    fn recent_focus_on_active(&self) -> Option<u64> {
        self.focus_history
            .iter()
            .copied()
            .find(|id| {
                self.view_index_by_id(*id)
                    .map(|idx| {
                        let v = &self.views[idx];
                        v.rules_applied
                            && self.is_view_on_active(v)
                            && v.window.alive()
                            && !v.unmanaged
                    })
                    .unwrap_or(false)
            })
            .or_else(|| self.top_visible_view())
    }

    pub fn focus_last(&mut self) {
        let target = self.focus_history.iter().copied().find(|id| {
            Some(*id) != self.focused
                && self
                    .view_index_by_id(*id)
                    .map(|idx| {
                        let v = &self.views[idx];
                        v.rules_applied
                            && self.is_view_on_active(v)
                            && v.window.alive()
                            && !v.unmanaged
                    })
                    .unwrap_or(false)
        });
        if let Some(id) = target {
            self.focus_view(Some(id));
        }
    }

    /// Reveal a view's output/workspace if necessary, lay it out, then focus
    /// it. Returns false if the view no longer exists or is unmanaged.
    pub fn reveal_and_focus_view(&mut self, id: u64) -> bool {
        let Some(idx) = self.view_index_by_id(id) else {
            return false;
        };
        if self.views[idx].unmanaged || !self.views[idx].window.alive() {
            return false;
        }
        let (output_id, workspace, sticky) = {
            let v = &self.views[idx];
            (v.output, v.workspace, v.sticky)
        };
        if self.output_index_by_id(output_id).is_none() {
            return false;
        }
        if let Some(entry) = self.output_entry_mut(output_id)
            && !sticky
        {
            entry.active_workspace = workspace;
        }
        self.active_output = output_id;
        self.mru_cycle = None;
        self.arrange();
        self.focus_view(Some(id));
        self.focused == Some(id)
    }

    pub fn focus_view(&mut self, id: Option<u64>) {
        self.mru_cycle = None;
        let id = id.filter(|id| {
            self.view_index_by_id(*id).is_some_and(|idx| {
                let view = &self.views[idx];
                view.window.alive()
                    && !view.unmanaged
                    && view.rules_applied
                    && self.is_view_visible_on_its_output(view)
            })
        });
        self.set_focus_view(id, true);
    }

    fn set_focus_view(&mut self, id: Option<u64>, record_history: bool) {
        let changed = self.focused != id;
        if changed {
            self.touch_scene();
        }
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(prev) = self.focused
            && let Some(idx) = self.view_index_by_id(prev)
        {
            self.views[idx].window.set_activated(false);
            if let Some(t) = self.view_toplevel(idx)
                && initial_configure_sent(t.wl_surface())
            {
                t.send_pending_configure();
            }
        }
        self.focused = id;
        let mut window_surface = None;
        if let Some(idx) = id.and_then(|v| self.view_index_by_id(v)) {
            let output_id = self.views[idx].output;
            if self.output_index_by_id(output_id).is_some() {
                self.active_output = output_id;
            }
            let window = self.views[idx].window.clone();
            window_surface = window.wl_surface().map(|surface| surface.into_owned());
            self.space.raise_element(&window, true);
            window.set_activated(true);
            if let Some(t) = window.toplevel()
                && initial_configure_sent(t.wl_surface())
            {
                t.send_pending_configure();
            }
        }
        let focus_surface = self.effective_keyboard_focus(window_surface);
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, focus_surface, serial);
        }
        if record_history {
            self.record_focus_history(id);
        }
        self.sync_all_borders(true);
        if changed {
            self.notify(Event::FocusChanged { id: self.focused });
        }
    }

    pub fn focused_view_index(&self) -> Option<usize> {
        self.focused.and_then(|id| self.view_index_by_id(id))
    }

    pub fn focus_cycle(&mut self, dir: i32) {
        let visible: Vec<u64> = self
            .views
            .iter()
            .filter(|v| {
                v.rules_applied && self.is_view_on_active(v) && v.window.alive() && !v.unmanaged
            })
            .map(|v| v.id)
            .collect();
        if visible.is_empty() {
            self.mru_cycle = None;
            self.focus_view(None);
            return;
        }
        let focused_visible = self.focused.filter(|id| visible.contains(id));
        let continuing = self.mru_cycle.is_some();
        let mut cycle = if let Some(prev) = self.mru_cycle.take() {
            let mut order: Vec<u64> = prev
                .order
                .into_iter()
                .filter(|id| visible.contains(id))
                .collect();
            for id in &visible {
                if !order.contains(id) {
                    order.push(*id);
                }
            }
            let index = if order.is_empty() {
                0
            } else {
                prev.index.min(order.len() - 1)
            };
            MruCycle { order, index }
        } else {
            let mut order: Vec<u64> = Vec::with_capacity(visible.len());
            if let Some(focused) = focused_visible {
                order.push(focused);
            }
            let focused = self.focused;
            for id in &self.focus_history {
                if Some(*id) != focused && visible.contains(id) && !order.contains(id) {
                    order.push(*id);
                }
            }
            for id in &visible {
                if !order.contains(id) {
                    order.push(*id);
                }
            }
            MruCycle { order, index: 0 }
        };
        let len = cycle.order.len();
        if continuing || focused_visible.is_some() {
            let step: isize = if dir >= 0 { 1 } else { -1 };
            cycle.index = ((cycle.index as isize + step).rem_euclid(len as isize)) as usize;
        } else {
            // No focused window on this output: focus the best candidate
            // instead of stepping past it.
            cycle.index = 0;
        }
        let target = cycle.order[cycle.index];
        self.mru_cycle = Some(cycle);
        if Some(target) != self.focused {
            self.set_focus_view(Some(target), false);
        }
    }

    pub fn swap_tiled(&mut self, dir: i32) {
        let Some(focused) = self.focused else {
            return;
        };
        let output_id = self.active_output_id();
        let order = self.ordered_tiled_ids(output_id);
        let Some(pos) = order.iter().position(|id| *id == focused) else {
            return;
        };
        let n = order.len() as isize;
        if n < 2 {
            return;
        }
        let target_pos = ((pos as isize + dir as isize).rem_euclid(n)) as usize;
        let target_id = order[target_pos];
        let Some(entry) = self.output_entry_mut(output_id) else {
            return;
        };
        let Some(a) = entry.view_order.iter().position(|id| *id == focused) else {
            return;
        };
        let Some(b) = entry.view_order.iter().position(|id| *id == target_id) else {
            return;
        };
        entry.view_order.swap(a, b);
        self.arrange();
    }

    pub fn switch_workspace(&mut self, ws: u8) -> Result<(), RpcError> {
        let count = self.workspaces();
        if ws >= count {
            return Err(RpcError::new(
                error_codes::INVALID_PARAMS,
                format!("workspace {ws} out of range 0..{count}"),
            ));
        }
        let Some(entry) = self.active_output_entry_mut() else {
            return Err(RpcError::new(
                error_codes::INTERNAL_ERROR,
                "no active output",
            ));
        };
        if ws == entry.active_workspace {
            return Ok(());
        }
        let prev = entry.active_workspace;
        entry.active_workspace = ws;
        self.mru_cycle = None;
        // arrange() repairs focus atomically if the previously focused view
        // was hidden on this output; the explicit focus below also moves
        // focus when the old focused view lived on a different output.
        self.arrange();
        self.start_workspace_switch_animation(prev, ws);
        let top = self.recent_focus_on_active();
        self.focus_view(top);
        self.notify(Event::WorkspaceChanged { workspace: ws });
        Ok(())
    }

    /// Change the active output (pointer crossing outputs or programmatic
    /// focus). Keyboard focus moves to the top visible window on that output
    /// when the previous focused window belonged elsewhere.
    pub fn focus_output(&mut self, idx: usize) {
        let Some(entry) = self.outputs.get(idx) else {
            return;
        };
        let id = entry.id;
        if self.active_output == id {
            return;
        }
        self.active_output = id;
        self.focus_exclusive_layer();
        let top = self.recent_focus_on_active();
        self.focus_view(top);
        self.touch_scene();
    }

    pub fn workspaces(&self) -> u8 {
        self.config.workspaces.clamp(1, 9) as u8
    }

    pub fn snapshot(&self) -> StateSnapshot {
        let outputs = self
            .outputs
            .iter()
            .map(|entry| {
                let mode = entry.output.current_mode();
                let (width, height) = mode.map(|m| (m.size.w, m.size.h)).unwrap_or((1280, 800));
                OutputState {
                    name: entry.output.name(),
                    width,
                    height,
                    refresh_mhz: mode.map(|m| m.refresh).unwrap_or(60_000),
                    vrr: entry.vrr_active,
                    active_workspace: entry.active_workspace,
                    focused: entry.id == self.active_output,
                }
            })
            .collect();
        let windows = self
            .views
            .iter()
            .filter(|v| v.window.alive())
            .map(|v| {
                let (app_id, title, class, xwayland) = window_meta(&v.window);
                WindowState {
                    id: v.id,
                    output: self
                        .output_entry(v.output)
                        .map(|entry| entry.output.name())
                        .unwrap_or_default(),
                    app_id,
                    title,
                    class,
                    xwayland,
                    workspace: v.workspace,
                    floating: v.floating,
                    fullscreen: v.fullscreen,
                    maximized: v.maximized,
                    sticky: v.sticky,
                    focused: self.focused == Some(v.id),
                    x: v.x,
                    y: v.y,
                    width: v.w,
                    height: v.h,
                }
            })
            .collect();
        StateSnapshot {
            outputs,
            windows,
            active_workspace: self.active_workspace(),
            workspaces: self.workspaces(),
            layout: self.active_layout(),
            focused_window: self.focused,
            x11_display: self.x11_display,
        }
    }

    fn window_state_for(&self, idx: usize) -> Option<WindowState> {
        let v = &self.views[idx];
        if !v.window.alive() {
            return None;
        }
        let (app_id, title, class, xwayland) = window_meta(&v.window);
        Some(WindowState {
            id: v.id,
            output: self
                .output_entry(v.output)
                .map(|entry| entry.output.name())
                .unwrap_or_default(),
            app_id,
            title,
            class,
            xwayland,
            workspace: v.workspace,
            floating: v.floating,
            fullscreen: v.fullscreen,
            maximized: v.maximized,
            sticky: v.sticky,
            focused: self.focused == Some(v.id),
            x: v.x,
            y: v.y,
            width: v.w,
            height: v.h,
        })
    }

    /// Send `wp_presentation.feedback` presented events for surfaces that
    /// requested feedback during the last commit.
    pub fn present_presentation_feedback(&mut self) {
        for idx in 0..self.outputs.len() {
            self.present_presentation_feedback_for(idx);
        }
    }

    pub fn present_presentation_feedback_for(&mut self, output_idx: usize) {
        let Some(entry) = self.outputs.get(output_idx) else {
            return;
        };
        let output = entry.output.clone();
        let output_id = entry.id;
        let mut callbacks = Vec::new();
        let mut surfaces: Vec<WlSurface> = Vec::new();
        for view in &self.views {
            if view.output == output_id
                && let Some(surface) = view.window.wl_surface()
            {
                surfaces.push(surface.into_owned());
            }
        }
        {
            let map = layer_map_for_output(&output);
            for layer in map.layers() {
                surfaces.push(layer.wl_surface().clone());
            }
        }
        for (surface, wl_output) in &self.lock_surfaces {
            if wl_output.is_alive() && self.output_id_for_wl(wl_output) == Some(output_id) {
                surfaces.push(surface.wl_surface().clone());
            }
        }
        for surface in &surfaces {
            let mut taken = Vec::new();
            with_states(surface, |states| {
                let mut cached = states.cached_state.get::<PresentationFeedbackCachedState>();
                let current = cached.current();
                taken = std::mem::take(&mut current.callbacks);
            });
            callbacks.extend(taken);
        }
        if callbacks.is_empty() {
            return;
        }
        self.presentation_seq = self.presentation_seq.wrapping_add(1);
        let seq = self.presentation_seq;
        let time = self.start_time.elapsed();
        let refresh = output
            .current_mode()
            .filter(|mode| mode.refresh > 0)
            .map(|mode| {
                Refresh::fixed(std::time::Duration::from_secs_f64(
                    1000.0 / mode.refresh as f64,
                ))
            })
            .unwrap_or(Refresh::Unknown);
        for feedback in callbacks {
            feedback.presented(
                &output,
                time,
                refresh,
                seq,
                wp_presentation_feedback::Kind::Vsync,
            );
        }
    }

    pub fn notify(&self, event: Event) {
        if let Some(service) = &self.config_service {
            let _ = service.notify_event(event);
        }
    }

    fn apply_keymap(&mut self) {
        let keyboard_cfg = self.config.keyboard.clone();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let xkb_config = if keyboard_cfg.layout.is_empty()
            && keyboard_cfg.variant.is_empty()
            && keyboard_cfg.options.is_empty()
        {
            XkbConfig::default()
        } else {
            XkbConfig {
                rules: "",
                model: "",
                layout: &keyboard_cfg.layout,
                variant: &keyboard_cfg.variant,
                options: if keyboard_cfg.options.is_empty() {
                    None
                } else {
                    Some(keyboard_cfg.options.clone())
                },
            }
        };
        if let Err(e) = keyboard.set_xkb_config(self, xkb_config) {
            error!("keyboard: cannot compile keymap: {e}");
        }
    }

    pub fn apply_config(&mut self, config: Config, revision: u64) {
        self.touch_scene();
        let rules_changed = self.config.rules != config.rules;
        let layout_changed = self.config.layout != config.layout;
        self.config = config;
        let count = self.workspaces();
        for entry in &mut self.outputs {
            if layout_changed {
                for ws in 0..9 {
                    if !entry
                        .workspace_layout_custom
                        .get(ws)
                        .copied()
                        .unwrap_or(false)
                    {
                        entry.workspace_layouts[ws] = self.config.layout;
                    }
                }
            }
            if entry.active_workspace >= count {
                entry.active_workspace = count - 1;
            }
        }
        self.config_revision = revision;
        self.config_fallback = false;
        for view in &mut self.views {
            if view.workspace >= count {
                view.workspace = 0;
            }
        }
        self.compiled_bindings = compile_bindings(&self.config);
        self.sync_all_output_scales();
        self.wallpaper.tried_path.clear();
        self.warnbar.key = None;
        if !self.config.animations.enabled || !self.config.animations.window_close {
            self.closing.clear();
        }
        if !self.config.animations.enabled {
            for view in &mut self.views {
                view.anim = None;
                view.render_x = view.x as f32;
                view.render_y = view.y as f32;
                view.render_w = view.w.max(1) as f32;
                view.render_h = view.h.max(1) as f32;
            }
        }
        self.apply_keymap();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.change_repeat_info(
                self.config.input.keyboard_repeat_rate,
                self.config.input.keyboard_repeat_delay,
            );
        }
        crate::udev::apply_libinput_config(&self.config.input, &mut self.input_devices);
        self.sync_all_borders(false);
        if rules_changed {
            let ids: Vec<u64> = self.views.iter().map(|v| v.id).collect();
            for id in ids {
                if let Some(idx) = self.view_index_by_id(id) {
                    self.reevaluate_rules_for_view(idx);
                }
            }
        }
        self.arrange();
        if self.focused.is_none() {
            let top = self.top_visible_view();
            self.focus_view(top);
        }
        info!(
            "config applied rev={} gaps={} mfact={} nmaster={} workspaces={} bindings={}",
            revision,
            self.config.gaps,
            self.config.mfact,
            self.config.nmaster,
            self.config.workspaces,
            self.compiled_bindings.len()
        );
    }

    pub fn handle_keybinding(&mut self, mods: &ModifiersState, sym: xkb::Keysym) -> bool {
        let mut mask = 0u32;
        if mods.shift {
            mask |= aquawm_core::config::MOD_SHIFT;
        }
        if mods.ctrl {
            mask |= aquawm_core::config::MOD_CTRL;
        }
        if mods.alt {
            mask |= aquawm_core::config::MOD_ALT;
        }
        if mods.logo {
            mask |= aquawm_core::config::MOD_SUPER;
        }
        let action = self
            .compiled_bindings
            .iter()
            .find(|b| b.mods == mask && b.sym == sym)
            .map(|b| b.action.clone());
        if let Some(action) = action {
            if !matches!(action, Action::FocusNext | Action::FocusPrev) {
                self.mru_cycle = None;
            }
            if let Err(e) = self.run_action(action) {
                warn!("action failed: {}", e.message);
            }
            true
        } else {
            false
        }
    }

    pub fn run_action(&mut self, action: Action) -> Result<(), RpcError> {
        match action {
            Action::SpawnTerminal => {
                self.spawn_terminal();
                Ok(())
            }
            Action::Spawn { argv } => spawn_detached(
                &argv,
                &Default::default(),
                &self.socket_name,
                self.x11_display,
            )
            .map_err(|e| RpcError::new(error_codes::INTERNAL_ERROR, e)),
            Action::Close => {
                if let Some(idx) = self.focused_view_index() {
                    if let Some(t) = self.view_toplevel(idx) {
                        t.send_close();
                    } else if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
                        if let Err(e) = x11.close() {
                            debug!("x11 close failed: {e}");
                        }
                    }
                }
                Ok(())
            }
            Action::Quit => {
                self.notify(Event::Shutdown);
                self.loop_signal.stop();
                Ok(())
            }
            Action::FocusNext => {
                self.focus_cycle(1);
                Ok(())
            }
            Action::FocusPrev => {
                self.focus_cycle(-1);
                Ok(())
            }
            Action::FocusLast => {
                self.focus_last();
                Ok(())
            }
            Action::ToggleFloating => {
                if let Some(idx) = self.focused_view_index() {
                    self.views[idx].floating = !self.views[idx].floating;
                    self.arrange();
                }
                Ok(())
            }
            Action::ToggleFullscreen => {
                if let Some(idx) = self.focused_view_index() {
                    let id = self.views[idx].id;
                    let new = !self.views[idx].fullscreen;
                    self.set_view_fullscreen_by_id(id, new);
                }
                Ok(())
            }
            Action::ToggleMaximized => {
                if let Some(idx) = self.focused_view_index() {
                    let id = self.views[idx].id;
                    let maximized = !self.views[idx].maximized;
                    self.set_view_maximized_by_id(id, maximized);
                }
                Ok(())
            }
            Action::ToggleSticky => {
                if let Some(idx) = self.focused_view_index() {
                    self.views[idx].sticky = !self.views[idx].sticky;
                    // arrange() keeps focus if still visible, otherwise it
                    // deactivates this view and focuses the next visible one.
                    self.arrange();
                }
                Ok(())
            }
            Action::CycleLayout => {
                let next = self.active_layout().next();
                let ws = self.active_workspace() as usize;
                if let Some(entry) = self.active_output_entry_mut() {
                    if let Some(slot) = entry.workspace_layouts.get_mut(ws) {
                        *slot = next;
                    }
                    if let Some(custom) = entry.workspace_layout_custom.get_mut(ws) {
                        *custom = true;
                    }
                }
                self.arrange();
                self.notify(Event::LayoutChanged { layout: next });
                Ok(())
            }
            Action::Layout(layout) => {
                let ws = self.active_workspace() as usize;
                if let Some(entry) = self.active_output_entry_mut() {
                    if let Some(slot) = entry.workspace_layouts.get_mut(ws) {
                        *slot = layout;
                    }
                    if let Some(custom) = entry.workspace_layout_custom.get_mut(ws) {
                        *custom = true;
                    }
                }
                self.arrange();
                self.notify(Event::LayoutChanged { layout });
                Ok(())
            }
            Action::GrowMaster => {
                self.config.mfact = (self.config.mfact + 0.05).clamp(0.05, 0.95);
                self.arrange();
                Ok(())
            }
            Action::ShrinkMaster => {
                self.config.mfact = (self.config.mfact - 0.05).clamp(0.05, 0.95);
                self.arrange();
                Ok(())
            }
            Action::SwapNext => {
                self.swap_tiled(1);
                Ok(())
            }
            Action::SwapPrev => {
                self.swap_tiled(-1);
                Ok(())
            }
            Action::WorkspaceNext => {
                let next = (self.active_workspace() + 1) % self.workspaces();
                self.switch_workspace(next)
            }
            Action::WorkspacePrev => {
                let count = self.workspaces();
                let prev = (self.active_workspace() + count - 1) % count;
                self.switch_workspace(prev)
            }
            Action::Workspace(n) => {
                let ws = n.saturating_sub(1);
                self.switch_workspace(ws)
            }
            Action::MoveToWorkspace(n) => {
                let ws = n.saturating_sub(1);
                let count = self.workspaces();
                if ws >= count {
                    return Err(RpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("workspace {n} out of range 1..={count}"),
                    ));
                }
                if let Some(idx) = self.focused_view_index() {
                    self.views[idx].workspace = ws;
                    self.mru_cycle = None;
                    self.arrange();
                }
                Ok(())
            }
            Action::ReloadConfig => {
                if let Some(service) = &self.config_service {
                    service.request_reload(ReloadSource::Manual);
                } else {
                    info!("reload requested but no config service is running");
                }
                Ok(())
            }
            Action::Notify { name } => {
                self.notify(Event::BindingPressed { name });
                Ok(())
            }
        }
    }

    fn spawn_terminal(&self) {
        let configured = self.config.terminal.clone();
        let mut candidates: Vec<String> = Vec::new();
        for name in [
            configured.as_str(),
            "kitty",
            "foot",
            "alacritty",
            "weston-terminal",
            "xterm",
        ] {
            if !name.is_empty() && !candidates.iter().any(|c| c == name) {
                candidates.push(name.to_string());
            }
        }
        for candidate in candidates {
            let argv = [candidate.clone()];
            match spawn_detached(
                &argv,
                &Default::default(),
                &self.socket_name,
                self.x11_display,
            ) {
                Ok(()) => {
                    info!("spawn-terminal: spawned {candidate}");
                    return;
                }
                Err(e) => debug!("spawn-terminal: {candidate}: {e}"),
            }
        }
        error!("spawn-terminal: no terminal on PATH (tried {configured})");
    }

    // ------------------------------------------------------------------
    // New toplevel / commit / destroy hooks
    // ------------------------------------------------------------------

    pub fn view_index_by_x11(&self, surface: &X11Surface) -> Option<usize> {
        self.views.iter().position(|v| {
            v.window
                .x11_surface()
                .map(|x| x == surface)
                .unwrap_or(false)
        })
    }

    pub fn add_x11_window(&mut self, x11: X11Surface, floating: bool, focus: bool) -> u64 {
        let unmanaged = x11.is_override_redirect();
        let floating = floating || unmanaged;
        let window = Window::new_x11_window(x11.clone());
        let geometry = x11.geometry();
        let id = self.next_view_id;
        self.next_view_id += 1;
        let inactive_border = self.config.decorations.inactive_border;
        let foreign_toplevel = if unmanaged {
            None
        } else {
            let (app_id, title, _, _) = window_meta(&window);
            Some(
                self.foreign_toplevel_list_state
                    .new_toplevel::<Self>(title, app_id),
            )
        };
        self.views.push(ViewEntry {
            id,
            window,
            output: self.active_output_id(),
            workspace: self.active_workspace(),
            floating,
            fullscreen: false,
            maximized: false,
            sticky: false,
            unmanaged,
            rule_floating: None,
            rule_workspace: None,
            rule_fullscreen: None,
            rule_maximized: None,
            rule_sticky: None,
            rule_opacity: None,
            rule_border_color: None,
            x: geometry.loc.x,
            y: geometry.loc.y,
            w: geometry.size.w.max(1),
            h: geometry.size.h.max(1),
            configured_size: None,
            configured_x11_rect: None,
            restore_geometry: None,
            rules_applied: false,
            mapped_in_space: false,
            render_x: geometry.loc.x as f32,
            render_y: geometry.loc.y as f32,
            render_w: geometry.size.w.max(1) as f32,
            render_h: geometry.size.h.max(1) as f32,
            anim: None,
            opacity: 1.0,
            fade: None,
            border_color: inactive_border,
            border_target: inactive_border,
            border_anim: None,
            last_frame: None,
            blur_cache: None,
            foreign_toplevel,
        });
        let idx = self.views.len() - 1;
        self.start_open_fade(idx);
        self.apply_rules_to_view(idx);
        self.arrange();
        let on_active = self.is_view_on_active(&self.views[idx]);
        if focus && !unmanaged {
            if on_active {
                self.focus_view(Some(id));
            } else {
                self.arrange();
                let top = self.recent_focus_on_active();
                self.focus_view(top);
            }
        }
        if let Some(state) = self.window_state_for(idx) {
            self.notify(Event::WindowOpened { window: state });
        }
        id
    }

    pub fn remove_x11_view(&mut self, surface: &X11Surface) {
        let Some(idx) = self.view_index_by_x11(surface) else {
            return;
        };
        let id = self.views[idx].id;
        self.start_close_fade(idx);
        self.unmap_view(idx);
        let window = self.views[idx].window.clone();
        self.space.unmap_elem(&window);
        if let Some(handle) = self.views[idx].foreign_toplevel.take() {
            self.foreign_toplevel_list_state.remove_toplevel(&handle);
        }
        self.views.remove(idx);
        self.focus_history.retain(|h| *h != id);
        self.mru_cycle = None;
        // arrange() sees the focused view is gone, deactivates/focuses the
        // next candidate and emits FocusChanged (including id: None).
        self.arrange();
        self.notify(Event::WindowClosed { id });
    }

    pub fn x11_configure_request(
        &mut self,
        surface: &X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
    ) {
        let Some(idx) = self.view_index_by_x11(surface) else {
            return;
        };
        self.touch_scene();
        if self.views[idx].floating && !self.views[idx].fullscreen && !self.views[idx].maximized {
            if let Some(nx) = x {
                self.views[idx].x = nx;
                self.views[idx].render_x = nx as f32;
            }
            if let Some(ny) = y {
                self.views[idx].y = ny;
                self.views[idx].render_y = ny as f32;
            }
            if let Some(nw) = w {
                self.views[idx].w = (nw as i32).max(1);
            }
            if let Some(nh) = h {
                self.views[idx].h = (nh as i32).max(1);
            }
            let (nx, ny, nw, nh) = (
                self.views[idx].x,
                self.views[idx].y,
                self.views[idx].w,
                self.views[idx].h,
            );
            let output_id = self.views[idx].output;
            let (nx, ny) = self.keep_floating_xy(output_id, nx, ny, nw, nh, 64);
            self.views[idx].x = nx;
            self.views[idx].y = ny;
            self.views[idx].render_x = nx as f32;
            self.views[idx].render_y = ny as f32;
            self.views[idx].render_w = nw as f32;
            self.views[idx].render_h = nh as f32;
            self.views[idx].anim = None;
            let window = self.views[idx].window.clone();
            self.space.map_element(window, (nx, ny), false);
            self.views[idx].configured_size = Some((nw, nh));
            self.views[idx].configured_x11_rect = Some((nx, ny, nw, nh));
            let rect = smithay::utils::Rectangle::new((nx, ny).into(), (nw, nh).into());
            let _ = surface.configure(Some(rect));
        } else {
            self.arrange();
        }
    }

    pub fn x11_configure_notify(&mut self, surface: &X11Surface, geometry: Rect) {
        let Some(idx) = self.view_index_by_x11(surface) else {
            return;
        };
        if !self.views[idx].floating || self.views[idx].fullscreen || self.views[idx].maximized {
            return;
        }
        self.touch_scene();
        let w = geometry.w.max(1);
        let h = geometry.h.max(1);
        let output_id = self.views[idx].output;
        let (x, y) = self.keep_floating_xy(output_id, geometry.x, geometry.y, w, h, 64);
        self.views[idx].x = x;
        self.views[idx].y = y;
        self.views[idx].render_x = x as f32;
        self.views[idx].render_y = y as f32;
        self.views[idx].w = w;
        self.views[idx].h = h;
        self.views[idx].render_w = w as f32;
        self.views[idx].render_h = h as f32;
        self.views[idx].anim = None;
        let window = self.views[idx].window.clone();
        self.space.map_element(window, (x, y), false);
    }

    pub fn start_x11_grab(
        &mut self,
        view_id: u64,
        button: u32,
        resize: bool,
        edges: u8,
        serial: smithay::utils::Serial,
    ) {
        if !self.prepare_view_for_grab(view_id) {
            return;
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        if resize && !self.views[idx].floating {
            self.views[idx].floating = true;
            self.arrange();
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        let start_tiled = !self.views[idx].floating && !resize;
        let (x, y, w, h) = (
            self.views[idx].x,
            self.views[idx].y,
            self.views[idx].w.max(1),
            self.views[idx].h.max(1),
        );
        let location = self.pointer_location;
        let focus = self.pointer_focus_under(location);
        let start_data = smithay::input::pointer::GrabStartData {
            focus,
            button,
            location,
        };
        let mode = if resize {
            crate::grabs::GrabMode::Resize {
                edges,
                orig_x: x,
                orig_y: y,
                orig_w: w,
                orig_h: h,
            }
        } else {
            crate::grabs::GrabMode::Move {
                start_tiled,
                orig_x: x,
                orig_y: y,
            }
        };
        let grab = crate::grabs::ViewGrab {
            start_data,
            view_id,
            mode,
            last_location: location,
            detached: !start_tiled,
        };
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
        }
    }

    pub fn add_toplevel(&mut self, toplevel: ToplevelSurface) -> u64 {
        let window = Window::new_wayland_window(toplevel);
        let id = self.next_view_id;
        self.next_view_id += 1;
        let inactive_border = self.config.decorations.inactive_border;
        let foreign_toplevel = {
            let (app_id, title, _, _) = window_meta(&window);
            Some(
                self.foreign_toplevel_list_state
                    .new_toplevel::<Self>(title, app_id),
            )
        };
        self.views.push(ViewEntry {
            id,
            window,
            output: self.active_output_id(),
            workspace: self.active_workspace(),
            floating: false,
            fullscreen: false,
            maximized: false,
            sticky: false,
            unmanaged: false,
            rule_floating: None,
            rule_workspace: None,
            rule_fullscreen: None,
            rule_maximized: None,
            rule_sticky: None,
            rule_opacity: None,
            rule_border_color: None,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            configured_size: None,
            configured_x11_rect: None,
            restore_geometry: None,
            rules_applied: false,
            mapped_in_space: false,
            render_x: 0.0,
            render_y: 0.0,
            render_w: 0.0,
            render_h: 0.0,
            anim: None,
            opacity: 1.0,
            fade: None,
            border_color: inactive_border,
            border_target: inactive_border,
            border_anim: None,
            last_frame: None,
            blur_cache: None,
            foreign_toplevel,
        });
        let idx = self.views.len() - 1;
        self.start_open_fade(idx);
        // Rules need the first commit's app_id/title; focus and layout happen
        // there so floating/workspace rules see the real metadata.
        self.arrange();
        if let Some(idx) = self.view_index_by_id(id)
            && let Some(state) = self.window_state_for(idx)
        {
            self.notify(Event::WindowOpened { window: state });
        }
        id
    }

    fn compute_rules(&self, app_id: &str, title: &str, xwayland: bool) -> RuleOutcome {
        let mut out = RuleOutcome::default();
        for rule in &self.config.rules {
            if !rule_matches(rule, app_id, title, xwayland) {
                continue;
            }
            if let Some(f) = rule.floating {
                out.floating = Some(f);
            }
            if rule.workspace >= 1 && rule.workspace <= self.config.workspaces {
                out.workspace = Some((rule.workspace - 1) as u8);
            }
            if let Some(f) = rule.fullscreen {
                out.fullscreen = Some(f);
            }
            if let Some(m) = rule.maximized {
                out.maximized = Some(m);
            }
            if let Some(s) = rule.sticky {
                out.sticky = Some(s);
            }
            if let Some(o) = rule.opacity {
                out.opacity = Some(o);
            }
            if let Some(c) = rule.border_color {
                out.border_color = Some(c);
            }
        }
        out
    }

    fn stored_rule_outcome(&self, idx: usize) -> RuleOutcome {
        let v = &self.views[idx];
        RuleOutcome {
            floating: v.rule_floating,
            workspace: v.rule_workspace,
            fullscreen: v.rule_fullscreen,
            maximized: v.rule_maximized,
            sticky: v.rule_sticky,
            opacity: v.rule_opacity,
            border_color: v.rule_border_color,
        }
    }

    fn store_rule_outcome(&mut self, idx: usize, out: RuleOutcome) {
        let v = &mut self.views[idx];
        v.rule_floating = out.floating;
        v.rule_workspace = out.workspace;
        v.rule_fullscreen = out.fullscreen;
        v.rule_maximized = out.maximized;
        v.rule_sticky = out.sticky;
        v.rule_opacity = out.opacity;
        v.rule_border_color = out.border_color;
    }

    fn sync_xdg_states(&mut self, idx: usize) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let fullscreen = self.views[idx].fullscreen;
        let maximized = self.views[idx].maximized;
        if let Some(toplevel) = self.view_toplevel(idx) {
            toplevel.with_pending_state(|state| {
                if fullscreen {
                    state.states.set(State::Fullscreen);
                } else {
                    state.states.unset(State::Fullscreen);
                }
                if maximized {
                    state.states.set(State::Maximized);
                } else {
                    state.states.unset(State::Maximized);
                }
            });
            if initial_configure_sent(toplevel.wl_surface()) {
                toplevel.send_pending_configure();
            }
        }
    }

    fn apply_rules_to_view(&mut self, idx: usize) {
        if self.views[idx].unmanaged {
            self.views[idx].rules_applied = true;
            return;
        }
        let (app_id, title, _class, xwayland) = window_meta(&self.views[idx].window);
        let out = self.compute_rules(&app_id, &title, xwayland);
        self.store_rule_outcome(idx, out);
        if let Some(f) = out.floating {
            self.views[idx].floating = f;
        }
        if let Some(ws) = out.workspace {
            self.views[idx].workspace = ws;
        }
        let old_fullscreen = self.views[idx].fullscreen;
        let old_maximized = self.views[idx].maximized;
        let new_fullscreen = out.fullscreen.unwrap_or(old_fullscreen);
        let new_maximized = out.maximized.unwrap_or(old_maximized);
        if !old_fullscreen && !old_maximized && (new_fullscreen || new_maximized) {
            self.save_geometry_before_special(idx);
        }
        if !new_fullscreen && !new_maximized && (old_fullscreen || old_maximized) {
            self.restore_special_geometry(idx);
        }
        self.views[idx].fullscreen = new_fullscreen;
        self.views[idx].maximized = new_maximized;
        if new_fullscreen {
            let output_id = self.views[idx].output;
            let view_id = self.views[idx].id;
            self.clear_other_fullscreen(output_id, view_id);
        }
        if let Some(s) = out.sticky {
            self.views[idx].sticky = s;
        }
        self.sync_xdg_states(idx);
        if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
            let _ = x11.set_fullscreen(self.views[idx].fullscreen);
            let _ = x11.set_maximized(self.views[idx].maximized);
        }
        self.views[idx].rules_applied = true;
    }

    /// Re-evaluate rules when app_id/class/title or config rules change, only
    /// touching geometry/workspace when the matching rule outcome changed.
    pub fn reevaluate_rules_for_view(&mut self, idx: usize) {
        if idx >= self.views.len() || self.views[idx].unmanaged || !self.views[idx].rules_applied {
            return;
        }
        let (app_id, title, _class, xwayland) = window_meta(&self.views[idx].window);
        let new = self.compute_rules(&app_id, &title, xwayland);
        let old = self.stored_rule_outcome(idx);
        if old == new {
            return;
        }
        if old.floating != new.floating {
            self.views[idx].floating = new.floating.unwrap_or(false);
        }
        if old.workspace != new.workspace
            && let Some(ws) = new.workspace
            && ws < self.workspaces()
        {
            self.views[idx].workspace = ws;
        }
        let old_fullscreen = self.views[idx].fullscreen;
        let old_maximized = self.views[idx].maximized;
        let new_fullscreen = if old.fullscreen != new.fullscreen {
            new.fullscreen.unwrap_or(false)
        } else {
            old_fullscreen
        };
        let new_maximized = if old.maximized != new.maximized {
            new.maximized.unwrap_or(false)
        } else {
            old_maximized
        };
        if !old_fullscreen && !old_maximized && (new_fullscreen || new_maximized) {
            self.save_geometry_before_special(idx);
        }
        if !new_fullscreen && !new_maximized && (old_fullscreen || old_maximized) {
            self.restore_special_geometry(idx);
        }
        if old_fullscreen != new_fullscreen {
            self.views[idx].fullscreen = new_fullscreen;
            if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
                let _ = x11.set_fullscreen(new_fullscreen);
            }
        }
        if old_maximized != new_maximized {
            self.views[idx].maximized = new_maximized;
            if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
                let _ = x11.set_maximized(new_maximized);
            }
        }
        if new_fullscreen {
            let output_id = self.views[idx].output;
            let view_id = self.views[idx].id;
            self.clear_other_fullscreen(output_id, view_id);
        }
        if old.sticky != new.sticky {
            self.views[idx].sticky = new.sticky.unwrap_or(false);
        }
        if old.opacity != new.opacity || old.border_color != new.border_color {
            self.sync_all_borders(true);
        }
        self.store_rule_outcome(idx, new);
        self.sync_xdg_states(idx);
        // arrange() repairs focus atomically if the view became hidden.
        self.arrange();
    }

    pub fn handle_surface_commit(&mut self, surface: &WlSurface) {
        self.touch_scene();
        if self.handle_layer_commit(surface) {
            return;
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(mut idx) = self.view_index_by_surface(&root) {
            let window = self.views[idx].window.clone();
            window.on_commit();
            if self.view_toplevel(idx).is_none() {
                return;
            }
            if !self.views[idx].rules_applied {
                self.apply_rules_to_view(idx);
                self.arrange();
                if let Some(idx) = self.view_index_by_surface(&root) {
                    if self.is_view_on_active(&self.views[idx]) {
                        let id = self.views[idx].id;
                        self.focus_view(Some(id));
                    } else {
                        let top = self.recent_focus_on_active();
                        self.focus_view(top);
                    }
                }
                if let Some(new_idx) = self.view_index_by_surface(&root) {
                    idx = new_idx;
                }
            }
            // Send the initial configure only after rules/layout/focus have
            // populated the pending state, so clients get one coherent
            // configure (some CSD clients mishandle multiple initial ones).
            if let Some(toplevel) = self.view_toplevel(idx)
                && !initial_configure_sent(toplevel.wl_surface())
            {
                toplevel.send_configure();
            }
        } else if let Some(idx) = self.views.iter().position(|v| {
            v.window
                .x11_surface()
                .and_then(|x| x.wl_surface())
                .map(|s| s == root)
                .unwrap_or(false)
        }) {
            // X11 surfaces are managed by the XWM, but keep bbox/popups fresh.
            let window = self.views[idx].window.clone();
            window.on_commit();
        }
        self.popups.commit(surface);
        if let Some(popup) = self.popups.find_popup(surface)
            && let smithay::desktop::PopupKind::Xdg(xdg) = popup
            && !xdg.is_initial_configure_sent()
        {
            let _ = xdg.send_configure();
        }
        if !is_sync_subsurface(surface) {
            debug!("surface commit handled");
        }
    }

    pub fn remove_toplevel(&mut self, surface: &ToplevelSurface) {
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let id = self.views[idx].id;
        self.start_close_fade(idx);
        self.unmap_view(idx);
        let window = self.views[idx].window.clone();
        self.space.unmap_elem(&window);
        if let Some(handle) = self.views[idx].foreign_toplevel.take() {
            self.foreign_toplevel_list_state.remove_toplevel(&handle);
        }
        self.views.remove(idx);
        self.focus_history.retain(|h| *h != id);
        self.mru_cycle = None;
        // arrange() sees the focused view is gone, deactivates/focuses the
        // next candidate and emits FocusChanged (including id: None).
        self.arrange();
        self.notify(Event::WindowClosed { id });
    }

    fn layer_surface_under_in(
        &self,
        layers: &[Layer],
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>, DesktopLayerSurface)> {
        let output_idx = self
            .output_at(pos)
            .unwrap_or_else(|| self.active_output_index());
        let entry = self.outputs.get(output_idx)?;
        let output_origin = self
            .space
            .output_geometry(&entry.output)
            .map(|geo| geo.loc.to_f64())
            .unwrap_or_default();
        let local_pos = pos - output_origin;
        let map = layer_map_for_output(&entry.output);
        for &layer_kind in layers {
            let Some(layer) = map.layer_under(layer_kind, local_pos).cloned() else {
                continue;
            };
            let Some(geo) = map.layer_geometry(&layer) else {
                continue;
            };
            let abs_loc = output_origin + geo.loc.to_f64();
            if let Some((surface, point)) =
                layer.surface_under(pos - abs_loc, WindowSurfaceType::ALL)
            {
                return Some((surface, point.to_f64() + abs_loc, layer));
            }
        }
        None
    }

    /// Topmost overlay/top layer surface under `pos` (above normal windows).
    pub fn layer_above_windows_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>, DesktopLayerSurface)> {
        self.layer_surface_under_in(&[Layer::Overlay, Layer::Top], pos)
    }

    /// All layer surfaces under `pos`, topmost first.
    pub fn layer_surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>, DesktopLayerSurface)> {
        self.layer_surface_under_in(
            &[Layer::Overlay, Layer::Top, Layer::Bottom, Layer::Background],
            pos,
        )
    }

    /// Topmost mapped window whose painted view rectangle and input region
    /// contain `pos`. Uses the view's layout size (what rendering clips to)
    /// instead of the client's raw committed surface size.
    pub fn window_under(&self, pos: Point<f64, Logical>) -> Option<(Window, Point<i32, Logical>)> {
        for window in self.space.elements().rev() {
            let Some(view) = self.views.iter().find(|v| &v.window == window) else {
                continue;
            };
            if view.render_w <= 0.0 || view.render_h <= 0.0 || !view.rules_applied {
                continue;
            }
            let Some(slot_loc) = self.space.element_location(window) else {
                continue;
            };
            let rect = Rectangle::<i32, Logical>::new(
                slot_loc,
                (
                    view.render_w.max(1.0).round() as i32,
                    view.render_h.max(1.0).round() as i32,
                )
                    .into(),
            );
            if !rect.to_f64().contains(pos) {
                continue;
            }
            // Space hit-testing passes points relative to the surface-tree
            // render origin (slot origin minus window geometry margin).
            let render_loc = slot_loc - window.geometry().loc;
            let local = pos - render_loc.to_f64();
            if window
                .surface_under(local, WindowSurfaceType::ALL)
                .is_some()
            {
                return Some((window.clone(), render_loc));
            }
        }
        None
    }

    pub fn pointer_focus_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(PointerFocus, Point<f64, Logical>)> {
        if let Some((surface, point, _)) =
            self.layer_surface_under_in(&[Layer::Overlay, Layer::Top], pos)
        {
            return Some((PointerFocus::WlSurface(surface), point));
        }
        if let Some((window, location)) = self.window_under(pos) {
            if let Some(x11) = window.x11_surface() {
                return x11
                    .surface_under(pos - location.to_f64(), (0, 0), WindowSurfaceType::ALL)
                    .map(|(_, point)| {
                        (
                            PointerFocus::X11Surface(x11.clone()),
                            (point + location).to_f64(),
                        )
                    });
            }
            return window
                .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(surface, point)| {
                    (
                        PointerFocus::WlSurface(surface),
                        (point + location).to_f64(),
                    )
                });
        }
        self.layer_surface_under_in(&[Layer::Bottom, Layer::Background], pos)
            .map(|(surface, point, _)| (PointerFocus::WlSurface(surface), point))
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some((surface, point, _)) =
            self.layer_surface_under_in(&[Layer::Overlay, Layer::Top], pos)
        {
            return Some((surface, point));
        }
        if let Some((window, location)) = self.window_under(pos) {
            return window
                .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(surface, point)| (surface, (point + location).to_f64()));
        }
        self.layer_surface_under_in(&[Layer::Bottom, Layer::Background], pos)
            .map(|(surface, point, _)| (surface, point))
    }

    pub fn restore_window_keyboard_focus(&mut self) {
        let window_surface = self
            .focused
            .and_then(|id| self.view_index_by_id(id))
            .and_then(|idx| {
                self.views[idx]
                    .window
                    .wl_surface()
                    .map(|surface| surface.into_owned())
            });
        let focus = self.effective_keyboard_focus(window_surface);
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, focus, serial);
        }
    }

    pub fn move_view_to(&mut self, id: u64, x: i32, y: i32) {
        let Some(idx) = self.view_index_by_id(id) else {
            return;
        };
        self.touch_scene();
        let (w, h) = (self.views[idx].w.max(1), self.views[idx].h.max(1));
        let center =
            Point::<f64, Logical>::from((x as f64 + w as f64 * 0.5, y as f64 + h as f64 * 0.5));
        if let Some(target_idx) = self.output_at(center)
            && let Some(entry) = self.outputs.get(target_idx)
            && self.views[idx].output != entry.id
        {
            let (target_id, target_ws) = (entry.id, entry.active_workspace);
            self.views[idx].output = target_id;
            self.views[idx].workspace = target_ws;
            self.active_output = target_id;
        }
        let (w, h) = (self.views[idx].w.max(1), self.views[idx].h.max(1));
        let output_id = self.views[idx].output;
        let (x, y) = self.keep_floating_xy(output_id, x, y, w, h, 64);
        self.views[idx].x = x;
        self.views[idx].y = y;
        self.views[idx].render_x = x as f32;
        self.views[idx].render_y = y as f32;
        self.views[idx].render_w = w as f32;
        self.views[idx].render_h = h as f32;
        self.views[idx].anim = None;
        let window = self.views[idx].window.clone();
        self.space.map_element(window, (x, y), false);
        self.configure_view(idx, w, h);
    }

    pub fn resize_view_to(&mut self, id: u64, x: i32, y: i32, w: i32, h: i32) {
        let Some(idx) = self.view_index_by_id(id) else {
            return;
        };
        self.touch_scene();
        self.views[idx].x = x;
        self.views[idx].y = y;
        self.views[idx].w = w;
        self.views[idx].h = h;
        self.views[idx].render_x = x as f32;
        self.views[idx].render_y = y as f32;
        self.views[idx].render_w = w.max(1) as f32;
        self.views[idx].render_h = h.max(1) as f32;
        self.views[idx].anim = None;
        let window = self.views[idx].window.clone();
        self.space.map_element(window, (x, y), false);
        self.configure_view(idx, w, h);
    }

    /// Start an interactive move/resize grab from a compositor keybinding
    /// (Super+Left-drag / Super+Right-drag).
    pub fn begin_super_drag(
        &mut self,
        view_id: u64,
        button: u32,
        resize: bool,
        serial: smithay::utils::Serial,
    ) {
        if !self.prepare_view_for_grab(view_id) {
            return;
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        if resize && !self.views[idx].floating {
            self.views[idx].floating = true;
            self.arrange();
        }
        let Some(idx) = self.view_index_by_id(view_id) else {
            return;
        };
        let start_tiled = !self.views[idx].floating && !resize;
        let (x, y, w, h) = (
            self.views[idx].x,
            self.views[idx].y,
            self.views[idx].w.max(1),
            self.views[idx].h.max(1),
        );
        let location = self.pointer_location;
        let focus = self.pointer_focus_under(location);
        let start_data = smithay::input::pointer::GrabStartData {
            focus,
            button,
            location,
        };
        let mode = if resize {
            crate::grabs::GrabMode::Resize {
                edges: crate::grabs::EDGE_BOTTOM | crate::grabs::EDGE_RIGHT,
                orig_x: x,
                orig_y: y,
                orig_w: w,
                orig_h: h,
            }
        } else {
            crate::grabs::GrabMode::Move {
                start_tiled,
                orig_x: x,
                orig_y: y,
            }
        };
        let grab = crate::grabs::ViewGrab {
            start_data,
            view_id,
            mode,
            last_location: location,
            detached: !start_tiled,
        };
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.set_grab(self, grab, serial, smithay::input::pointer::Focus::Clear);
        }
    }

    pub fn handle_layer_commit(&mut self, surface: &WlSurface) -> bool {
        let mut layer_hit = false;
        for entry in &self.outputs {
            let mut map = layer_map_for_output(&entry.output);
            let Some(layer) = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()
            else {
                continue;
            };
            let initial_configure_sent = with_states(surface, |states| {
                states
                    .data_map
                    .get::<LayerSurfaceData>()
                    .map(|d| d.lock().unwrap().initial_configure_sent)
                    .unwrap_or(true)
            });
            map.arrange();
            if !initial_configure_sent {
                layer.layer_surface().send_configure();
            }
            layer_hit = true;
            break;
        }
        if layer_hit {
            self.arrange();
            self.focus_exclusive_layer();
        }
        layer_hit
    }

    pub fn add_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        self.touch_scene();
        let output_id = output
            .as_ref()
            .and_then(|output| self.output_id_for_wl(output))
            .unwrap_or_else(|| self.active_output_id());
        let Some(entry) = self.output_entry(output_id) else {
            warn!("failed to map layer surface: no output available");
            return;
        };
        let mut map = layer_map_for_output(&entry.output);
        if let Err(e) = map.map_layer(&DesktopLayerSurface::new(surface, namespace)) {
            warn!("failed to map layer surface: {e}");
            return;
        }
        map.arrange();
        drop(map);
        self.arrange();
    }

    pub fn remove_layer_surface(&mut self, surface: &WlrLayerSurface) {
        self.touch_scene();
        let removed_surface = surface.wl_surface().clone();
        for entry in &self.outputs {
            let mut map = layer_map_for_output(&entry.output);
            let found = map
                .layers()
                .find(|layer| layer.layer_surface() == surface)
                .cloned();
            if let Some(layer) = found {
                map.unmap_layer(&layer);
                break;
            }
        }
        self.arrange();
        let had_focus =
            self.seat.get_keyboard().and_then(|k| k.current_focus()) == Some(removed_surface);
        if had_focus && !self.focus_exclusive_layer() {
            self.restore_window_keyboard_focus();
        }
    }

    fn save_geometry_before_special(&mut self, idx: usize) {
        let v = &mut self.views[idx];
        if !v.unmanaged && v.w > 0 && v.h > 0 && v.restore_geometry.is_none() {
            v.restore_geometry = Some((v.x, v.y, v.w, v.h));
        }
    }

    fn restore_special_geometry(&mut self, idx: usize) {
        if let Some((x, y, w, h)) = self.views[idx].restore_geometry.take() {
            let v = &mut self.views[idx];
            v.x = x;
            v.y = y;
            v.w = w;
            v.h = h;
            v.render_x = x as f32;
            v.render_y = y as f32;
            v.render_w = w as f32;
            v.render_h = h as f32;
            v.anim = None;
        }
    }

    fn default_floating_rect(area: Rect, slot: usize) -> Rect {
        let w = 640.min(area.w.max(1));
        let h = 480.min(area.h.max(1));
        let max_x = (area.w - w).max(0);
        let max_y = (area.h - h).max(0);
        let step = slot.min(8) as i32;
        let x = (area.x + (area.w - w) / 2 + step * 32).clamp(area.x, area.x + max_x);
        let y = (area.y + (area.h - h) / 2 + step * 28).clamp(area.y, area.y + max_y);
        Rect::new(x, y, w, h)
    }

    /// Drop any other fullscreen views on the same output so fullscreen is a
    /// single-window state and no view is left marked fullscreen with stale
    /// geometry.
    fn clear_other_fullscreen(&mut self, output_id: u64, keep_id: u64) {
        let others: Vec<u64> = self
            .views
            .iter()
            .filter(|v| {
                v.id != keep_id
                    && v.output == output_id
                    && v.fullscreen
                    && !v.unmanaged
                    && v.window.alive()
            })
            .map(|v| v.id)
            .collect();
        for id in others {
            let Some(idx) = self.view_index_by_id(id) else {
                continue;
            };
            let maximized = self.views[idx].maximized;
            self.views[idx].fullscreen = false;
            if !maximized {
                self.restore_special_geometry(idx);
            }
            self.sync_xdg_states(idx);
            if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
                let _ = x11.set_fullscreen(false);
            }
        }
    }

    /// Leave fullscreen/maximized before an interactive move or resize so
    /// dragging never moves a special-state window or mutates its saved rect.
    pub fn prepare_view_for_grab(&mut self, id: u64) -> bool {
        if self.view_index_by_id(id).is_none() {
            return false;
        }
        if self
            .view_index_by_id(id)
            .is_some_and(|idx| self.views[idx].fullscreen)
        {
            self.set_view_fullscreen_by_id(id, false);
        }
        if self
            .view_index_by_id(id)
            .is_some_and(|idx| self.views[idx].maximized)
        {
            self.set_view_maximized_by_id(id, false);
        }
        self.view_index_by_id(id).is_some()
    }

    /// Convert a tiled view to floating only once a move drag exceeds the
    /// click threshold, avoiding a layout flash on a plain Super+drag click.
    pub fn detach_view_for_drag(&mut self, id: u64) {
        let Some(idx) = self.view_index_by_id(id) else {
            return;
        };
        if !self.views[idx].floating {
            self.views[idx].floating = true;
            self.arrange();
        }
    }

    fn floating_bounds(&self, output_id: u64) -> Option<Rect> {
        self.output_index_by_id(output_id)
            .and_then(|idx| self.output_rect_for(idx))
            .or_else(|| self.desktop_bounds())
    }

    fn keep_floating_xy(
        &self,
        output_id: u64,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        keep_visible: i32,
    ) -> (i32, i32) {
        let Some(bounds) = self.floating_bounds(output_id) else {
            return (x, y);
        };
        constrain_floating_xy(bounds, x, y, w, h, keep_visible)
    }

    fn fit_floating_view(&mut self, idx: usize, keep_only: bool) {
        let v = &self.views[idx];
        if !v.floating || v.fullscreen || v.maximized || v.unmanaged || !v.window.alive() {
            return;
        }
        let Some(bounds) = self.floating_bounds(v.output) else {
            return;
        };
        if bounds.w <= 0 || bounds.h <= 0 {
            return;
        }
        let (mut x, mut y, mut w, mut h) = (v.x, v.y, v.w.max(1), v.h.max(1));
        if keep_only {
            (x, y) = self.keep_floating_xy(v.output, x, y, w, h, 64);
        } else {
            w = w.min(bounds.w).max(1);
            h = h.min(bounds.h).max(1);
            x = x.clamp(bounds.x, bounds.x + bounds.w - w);
            y = y.clamp(bounds.y, bounds.y + bounds.h - h);
        }
        if (x, y, w, h) == (v.x, v.y, v.w.max(1), v.h.max(1)) {
            return;
        }
        self.touch_scene();
        let was_mapped = self.views[idx].mapped_in_space;
        {
            let v = &mut self.views[idx];
            v.x = x;
            v.y = y;
            v.w = w;
            v.h = h;
            v.render_x = x as f32;
            v.render_y = y as f32;
            v.render_w = w as f32;
            v.render_h = h as f32;
            v.anim = None;
        }
        if was_mapped {
            let window = self.views[idx].window.clone();
            self.space.map_element(window, (x, y), false);
        }
        self.configure_view(idx, w, h);
    }

    pub fn finish_view_grab(&mut self, id: u64) {
        self.clear_drop_preview();
        if let Some(idx) = self.view_index_by_id(id) {
            self.fit_floating_view(idx, false);
        }
    }

    /// Keep floating windows reachable after topology/mode/scale changes.
    pub fn contain_floating_views(&mut self) {
        for idx in 0..self.views.len() {
            self.fit_floating_view(idx, false);
        }
    }

    pub fn set_view_fullscreen_by_id(&mut self, id: u64, fullscreen: bool) {
        let Some(idx) = self.view_index_by_id(id) else {
            return;
        };
        let old_fullscreen = self.views[idx].fullscreen;
        let old_maximized = self.views[idx].maximized;
        if fullscreen && !old_fullscreen && !old_maximized {
            self.save_geometry_before_special(idx);
        }
        if fullscreen {
            let output_id = self.views[idx].output;
            self.clear_other_fullscreen(output_id, id);
        }
        let idx = self.view_index_by_id(id).unwrap_or(idx);
        self.views[idx].fullscreen = fullscreen;
        if !fullscreen && !self.views[idx].maximized {
            self.restore_special_geometry(idx);
        }
        self.sync_xdg_states(idx);
        if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
            if let Err(e) = x11.set_fullscreen(fullscreen) {
                debug!("x11 fullscreen failed: {e}");
            }
        }
        self.arrange();
        if self
            .view_index_by_id(id)
            .is_some_and(|idx| self.is_view_visible_on_its_output(&self.views[idx]))
        {
            self.focus_view(Some(id));
        }
    }

    pub fn set_view_maximized_by_id(&mut self, id: u64, maximized: bool) {
        let Some(idx) = self.view_index_by_id(id) else {
            return;
        };
        let old_maximized = self.views[idx].maximized;
        let old_fullscreen = self.views[idx].fullscreen;
        if maximized && !old_maximized && !old_fullscreen {
            self.save_geometry_before_special(idx);
        }
        self.views[idx].maximized = maximized;
        if !maximized && !self.views[idx].fullscreen {
            self.restore_special_geometry(idx);
        }
        self.sync_xdg_states(idx);
        if let Some(x11) = self.views[idx].window.x11_surface().cloned() {
            if let Err(e) = x11.set_maximized(maximized) {
                debug!("x11 maximize failed: {e}");
            }
        }
        self.arrange();
        if self
            .view_index_by_id(id)
            .is_some_and(|idx| self.is_view_visible_on_its_output(&self.views[idx]))
        {
            self.focus_view(Some(id));
        }
    }

    pub fn set_fullscreen(&mut self, surface: &ToplevelSurface, fullscreen: bool) {
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let id = self.views[idx].id;
        self.set_view_fullscreen_by_id(id, fullscreen);
    }

    pub fn set_maximized(&mut self, surface: &ToplevelSurface, maximized: bool) {
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let id = self.views[idx].id;
        self.set_view_maximized_by_id(id, maximized);
    }

    pub fn notify_title_changed(&mut self, surface: &ToplevelSurface) {
        let Some(idx) = self.view_index_by_surface(surface.wl_surface()) else {
            return;
        };
        let id = self.views[idx].id;
        let (app_id, title) = toplevel_meta(surface);
        if let Some(handle) = &self.views[idx].foreign_toplevel {
            handle.send_title(&title);
            handle.send_app_id(&app_id);
            handle.send_done();
        }
        self.reevaluate_rules_for_view(idx);
        self.notify(Event::WindowTitleChanged { id, title });
    }

    /// Called by the XWM when an X11 window property (title/class) changes.
    pub fn notify_x11_changed(&mut self, surface: &X11Surface, title_changed: bool) {
        let Some(idx) = self.view_index_by_x11(surface) else {
            return;
        };
        let id = self.views[idx].id;
        let title = surface.title();
        let class = surface.class();
        if let Some(handle) = &self.views[idx].foreign_toplevel {
            handle.send_title(&title);
            handle.send_app_id(&class);
            handle.send_done();
        }
        self.reevaluate_rules_for_view(idx);
        if title_changed {
            self.notify(Event::WindowTitleChanged { id, title });
        }
    }

    // ------------------------------------------------------------------
    // Config service protocol handling
    // ------------------------------------------------------------------

    pub fn on_service_event(&mut self, event: ServiceEvent) {
        match event {
            ServiceEvent::Message { client, message } => match message {
                proto::Incoming::Request(req) => self.handle_request(client, req),
                proto::Incoming::Notification { .. } => {}
                proto::Incoming::Response { .. } => {}
            },
            ServiceEvent::ClientConnected { client } => debug!("config client {client} connected"),
            ServiceEvent::ClientDisconnected { client } => {
                debug!("config client {client} disconnected")
            }
            ServiceEvent::ConfigProgramSpawned { pid } => {
                info!("config program spawned (pid {pid})")
            }
            ServiceEvent::ConfigProgramExited { code, success } => {
                info!("config program exited (code={code:?}, success={success})")
            }
            ServiceEvent::ConfigProgramSpawnFailed { message } => {
                error!("config program spawn failed: {message}")
            }
            ServiceEvent::ReloadRequested { source } => {
                info!("config reload requested ({source:?})")
            }
            ServiceEvent::WatchError { message } => warn!("config watch: {message}"),
        }
    }

    fn respond(&self, client: ClientId, id: proto::Id, result: Value) {
        if let Some(service) = &self.config_service {
            let response = match proto::Response::success(id.clone(), result) {
                Ok(r) => r,
                Err(e) => proto::Response::error(
                    id,
                    RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                ),
            };
            let _ = service.respond(client, response);
        }
    }

    fn respond_error(&self, client: ClientId, id: proto::Id, error: RpcError) {
        if let Some(service) = &self.config_service {
            let _ = service.respond(client, proto::Response::error(id, error));
        }
    }

    fn handle_request(&mut self, client: ClientId, req: proto::Request) {
        let id = req.id.clone();
        match req.method.as_str() {
            method::APPLY_CONFIG => match validate_apply_params(req.params) {
                Ok(applied) => {
                    self.apply_config(applied.config, applied.revision);
                    let result = ApplyConfigResult {
                        revision: applied.revision,
                        warnings: vec![],
                    };
                    self.notify(Event::ConfigApplied {
                        revision: applied.revision,
                    });
                    match serde_json::to_value(result) {
                        Ok(value) => self.respond(client, id, value),
                        Err(e) => self.respond_error(
                            client,
                            id,
                            RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                        ),
                    }
                }
                Err(error) => {
                    self.notify(Event::ConfigError {
                        message: error.message.clone(),
                    });
                    self.respond_error(client, id, error);
                }
            },
            method::GET_STATE => match serde_json::to_value(self.snapshot()) {
                Ok(value) => self.respond(client, id, value),
                Err(e) => self.respond_error(
                    client,
                    id,
                    RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                ),
            },
            method::RUN_ACTION => {
                let parsed: Result<ActionParams, _> =
                    serde_json::from_value(req.params.unwrap_or(Value::Null));
                match parsed {
                    Ok(params) => match self.run_action(params.action) {
                        Ok(()) => self.respond(client, id, Value::Null),
                        Err(e) => self.respond_error(client, id, e),
                    },
                    Err(e) => self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::INVALID_PARAMS, format!("invalid action: {e}")),
                    ),
                }
            }
            method::SPAWN => {
                let parsed: Result<proto::SpawnParams, _> =
                    serde_json::from_value(req.params.unwrap_or(Value::Null));
                match parsed {
                    Ok(params) => {
                        match spawn_detached(
                            &params.argv,
                            &params.env,
                            &self.socket_name,
                            self.x11_display,
                        ) {
                            Ok(()) => self.respond(client, id, Value::Null),
                            Err(e) => self.respond_error(
                                client,
                                id,
                                RpcError::new(error_codes::INTERNAL_ERROR, e),
                            ),
                        }
                    }
                    Err(e) => self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::INVALID_PARAMS, format!("invalid spawn: {e}")),
                    ),
                }
            }
            method::CLOSE_WINDOW => {
                self.handle_window_command(client, id, req.params, |state, idx| {
                    if let Some(t) = state.view_toplevel(idx) {
                        t.send_close();
                    } else if let Some(x11) = state.views[idx].window.x11_surface().cloned() {
                        if let Err(e) = x11.close() {
                            debug!("x11 close failed: {e}");
                        }
                    }
                })
            }
            method::FOCUS_WINDOW => {
                self.handle_window_command(client, id, req.params, |state, idx| {
                    let id = state.views[idx].id;
                    state.reveal_and_focus_view(id);
                })
            }
            method::SET_WINDOW_FLOATING => {
                let parsed: Result<proto::SetWindowFloatingParams, _> =
                    serde_json::from_value(req.params.unwrap_or(Value::Null));
                match parsed {
                    Ok(params) => {
                        if let Some(idx) = self.view_index_by_id(params.id) {
                            self.views[idx].floating = params.floating;
                            let view_id = self.views[idx].id;
                            self.arrange();
                            if self
                                .view_index_by_id(view_id)
                                .is_some_and(|i| self.is_view_visible_on_its_output(&self.views[i]))
                            {
                                self.focus_view(Some(view_id));
                            }
                            self.respond(client, id, Value::Null);
                        } else {
                            self.respond_error(
                                client,
                                id,
                                RpcError::new(error_codes::NOT_FOUND, "window not found"),
                            );
                        }
                    }
                    Err(e) => self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")),
                    ),
                }
            }
            method::MOVE_WINDOW => {
                let parsed: Result<proto::MoveWindowParams, _> =
                    serde_json::from_value(req.params.unwrap_or(Value::Null));
                match parsed {
                    Ok(params) => {
                        if params.workspace >= self.workspaces() {
                            self.respond_error(
                                client,
                                id,
                                RpcError::new(
                                    error_codes::INVALID_PARAMS,
                                    format!("workspace out of range: {}", params.workspace),
                                ),
                            );
                        } else if let Some(idx) = self.view_index_by_id(params.id) {
                            self.views[idx].workspace = params.workspace;
                            self.mru_cycle = None;
                            self.arrange();
                            if self.focused.is_none() {
                                let top = self.recent_focus_on_active();
                                self.focus_view(top);
                            }
                            self.respond(client, id, Value::Null);
                        } else {
                            self.respond_error(
                                client,
                                id,
                                RpcError::new(error_codes::NOT_FOUND, "window not found"),
                            );
                        }
                    }
                    Err(e) => self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")),
                    ),
                }
            }
            method::SWITCH_WORKSPACE => {
                let parsed: Result<proto::SwitchWorkspaceParams, _> =
                    serde_json::from_value(req.params.unwrap_or(Value::Null));
                match parsed {
                    Ok(params) => match self.switch_workspace(params.workspace) {
                        Ok(()) => self.respond(client, id, Value::Null),
                        Err(e) => self.respond_error(client, id, e),
                    },
                    Err(e) => self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")),
                    ),
                }
            }
            method::QUIT => {
                self.respond(client, id, Value::Null);
                self.notify(Event::Shutdown);
                self.loop_signal.stop();
            }
            other => self.respond_error(
                client,
                id,
                RpcError::new(
                    error_codes::METHOD_NOT_FOUND,
                    format!("unknown method: {other}"),
                ),
            ),
        }
    }

    fn handle_window_command(
        &mut self,
        client: ClientId,
        id: proto::Id,
        params: Option<Value>,
        mut f: impl FnMut(&mut Self, usize),
    ) {
        let parsed: Result<proto::WindowParams, _> =
            serde_json::from_value(params.unwrap_or(Value::Null));
        match parsed {
            Ok(p) => {
                if let Some(idx) = self.view_index_by_id(p.id) {
                    f(self, idx);
                    self.respond(client, id, Value::Null);
                } else {
                    self.respond_error(
                        client,
                        id,
                        RpcError::new(error_codes::NOT_FOUND, "window not found"),
                    );
                }
            }
            Err(e) => self.respond_error(
                client,
                id,
                RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")),
            ),
        }
    }
}

/// Procedurally generate a small arrow cursor (11x18 RGBA8, hotspot 0,0).
pub fn make_default_cursor() -> (Vec<u8>, i32, i32) {
    const W: i32 = 11;
    const H: i32 = 18;
    const POLY: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 13.0),
        (3.0, 10.0),
        (5.0, 16.0),
        (7.0, 15.0),
        (5.0, 9.0),
        (9.0, 9.0),
    ];
    fn inside(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
        let mut hit = false;
        let n = poly.len();
        for i in 0..n {
            let (x1, y1) = poly[i];
            let (x2, y2) = poly[(i + 1) % n];
            let cond = (y1 > py) != (y2 > py);
            if cond {
                let xint = x1 + (py - y1) * (x2 - x1) / (y2 - y1);
                if px < xint {
                    hit = !hit;
                }
            }
        }
        hit
    }
    let mut pixels = vec![0u8; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let cx = x as f32 + 0.5;
            let cy = y as f32 + 0.5;
            let fill = inside(cx, cy, &POLY);
            let mut outline = false;
            if !fill {
                'outer: for dy in -1..=1 {
                    for dx in -1..=1 {
                        if inside(cx + dx as f32, cy + dy as f32, &POLY) {
                            outline = true;
                            break 'outer;
                        }
                    }
                }
            }
            if fill || outline {
                let i = ((y * W + x) * 4) as usize;
                if fill {
                    pixels[i] = 255;
                    pixels[i + 1] = 255;
                    pixels[i + 2] = 255;
                }
                pixels[i + 3] = 255;
            }
        }
    }
    (pixels, W, H)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_floating_rect_cascades_inside_area() {
        let area = Rect::new(0, 0, 1280, 800);
        let first = AquaWM::default_floating_rect(area, 0);
        assert_eq!((first.w, first.h), (640, 480));
        assert_eq!(first.x, 320);
        assert_eq!(first.y, 160);
        for slot in 0..32 {
            let r = AquaWM::default_floating_rect(area, slot);
            assert!(r.x >= area.x && r.y >= area.y);
            assert!(r.x + r.w <= area.x + area.w);
            assert!(r.y + r.h <= area.y + area.h);
        }
    }

    #[test]
    fn drop_target_distance_and_insertion_order() {
        let a = Rect::new(0, 0, 640, 800);
        let b = Rect::new(640, 0, 640, 800);
        assert_eq!(rect_distance_sq(100.0, 100.0, a), 0.0);
        assert!(rect_distance_sq(900.0, 100.0, a) > rect_distance_sq(900.0, 100.0, b));
        let reduced = vec![1u64, 2, 3];
        let mut with_drop = reduced;
        with_drop.insert(1, 99);
        assert_eq!(with_drop, vec![1, 99, 2, 3]);
    }

    #[test]
    fn floating_constraint_keeps_window_reachable() {
        let bounds = Rect::new(1920, 0, 1920, 1080);
        let (x, y) = constrain_floating_xy(bounds, 99999, 99999, 400, 300, 64);
        assert_eq!(x, bounds.x + bounds.w - 64);
        assert_eq!(y, bounds.y + bounds.h - 64);
        assert!(x + 400 > bounds.x + bounds.w);
        assert!(y + 300 > bounds.y + bounds.h);

        let (x, y) = constrain_floating_xy(bounds, -99999, -99999, 400, 300, 64);
        assert_eq!(x, bounds.x - 400 + 64);
        assert_eq!(y, bounds.y - 300 + 64);

        // Larger than its output: still overlays the output instead of panicking.
        let (x, y) = constrain_floating_xy(bounds, 0, 0, 3000, 2000, 64);
        assert!(x < bounds.x + bounds.w && x + 3000 > bounds.x);
        assert!(y < bounds.y + bounds.h && y + 2000 > bounds.y);
    }
}

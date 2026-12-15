//! AquaWM compositor entry point (nested Smithay/winit MVP).

mod gamma;
mod grabs;
mod handlers;
mod imagecopy;
mod input;
mod pad_input;
mod render;
mod screencopy;
mod state;
mod udev;
mod virtual_input;
mod winit_backend;

use aquawm_config::{ConfigProgram, default_socket_path};
use aquawm_core::config::resolve_config_path;
use aquawm_egl::WaylandSource;
use clap::Parser;
use handlers::ClientState;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{
    Reorder, ResizeEdge as XwmResizeEdge, WmWindowProperty, X11Window, XwmId,
};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

pub struct CalloopData {
    pub state: state::AquaWM,
    pub hardware: Option<udev::HardwareBackend>,
    pub pending_command: Option<String>,
    pub redraw_queued: bool,
}

impl CalloopData {
    /// Ask the hardware backend to render a frame soon (no-op for winit,
    /// which drives redraws from its own event source).
    pub fn request_redraw(&mut self) {
        self.request_redraw_after(Duration::from_millis(1));
    }

    pub fn request_redraw_after(&mut self, delay: Duration) {
        if self.hardware.is_none() || self.redraw_queued {
            return;
        }
        self.redraw_queued = true;
        let handle = self.state.loop_handle.clone();
        let inserted = handle.insert_source(
            Timer::from_duration(delay),
            |_, _, data: &mut CalloopData| {
                data.redraw_queued = false;
                crate::udev::render_hardware(data);
                TimeoutAction::Drop
            },
        );
        if inserted.is_err() {
            self.redraw_queued = false;
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "aquawm",
    version,
    about = "AquaWM tiling Wayland compositor (Smithay)"
)]
struct Cli {
    /// Config program to spawn (executable in any language).
    #[arg(long)]
    config_prog: Option<PathBuf>,
    /// Arguments passed to the config program.
    #[arg(long, trailing_var_arg = true)]
    config_args: Vec<String>,
    /// Override config protocol socket path.
    #[arg(long)]
    config_socket: Option<PathBuf>,
    /// Do not auto-discover ~/.config/aquawm/config as config program.
    #[arg(long)]
    no_config: bool,
    /// Command to spawn after startup (optional, for testing).
    #[arg(long)]
    command: Option<String>,
    /// Do not start XWayland / the X11 window manager.
    #[arg(long)]
    no_xwayland: bool,
    /// Backend: auto, winit (nested), or udev (DRM/KMS hardware).
    #[arg(long, default_value = "auto")]
    backend: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Ok(filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter("aquawm=info,smithay=warn")
            .init();
    }

    let mut cli = Cli::parse();
    let want_xwayland = !cli.no_xwayland;
    let pending_command = cli.command.take();

    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
    let (signal_tx, signal_channel) = channel::channel::<i32>();
    event_loop
        .handle()
        .insert_source(signal_channel, |event, _, data| {
            if let channel::Event::Msg(signal) = event {
                tracing::info!(signal, "received signal, shutting down");
                data.state.notify(aquawm_proto::Event::Shutdown);
                data.state.loop_signal.stop();
            }
        })?;
    // signal-hook installs process-wide handlers without changing the signal
    // mask, so spawned children (XWayland, config program, terminals) keep
    // normal signal delivery and remain killable.
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
    ])?;
    std::thread::Builder::new()
        .name("aquawm-signals".into())
        .spawn(move || {
            if let Some(signal) = signals.forever().next() {
                let _ = signal_tx.send(signal);
            }
        })?;
    let display: Display<state::AquaWM> = Display::new()?;
    let display_handle: DisplayHandle = display.handle();

    let listening_socket = ListeningSocketSource::new_auto()?;
    let socket_name = listening_socket.socket_name().to_os_string();
    event_loop.handle().insert_source(
        listening_socket,
        |client_stream, _, data: &mut CalloopData| {
            let client_state = Arc::new(ClientState::default());
            match data
                .state
                .display_handle
                .insert_client(client_stream, client_state)
            {
                Ok(_) => tracing::debug!("inserted wayland client"),
                Err(e) => tracing::warn!("failed to insert wayland client: {e}"),
            }
        },
    )?;

    let default_path = resolve_config_path(Path::new(""));
    let default_executable = default_path.is_file()
        && std::fs::metadata(&default_path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
    let (mut program, config_path) = match cli.config_prog {
        Some(prog) => {
            let mut cp = ConfigProgram::new(&prog);
            for arg in cli.config_args {
                cp = cp.with_arg(arg);
            }
            (Some(cp), prog)
        }
        None if !cli.no_config && default_executable => (
            Some(ConfigProgram::new(&default_path)),
            default_path.clone(),
        ),
        None => (None, default_path.clone()),
    };
    if let Some(prog) = program.take() {
        program = Some(prog.with_env(
            "WAYLAND_DISPLAY",
            socket_name.to_string_lossy().into_owned(),
        ));
    }

    let config_socket = cli.config_socket.unwrap_or_else(default_socket_path);
    let state = state::AquaWM::new(
        &mut event_loop,
        &display_handle,
        socket_name.clone(),
        program,
        config_path,
        config_socket,
        want_xwayland,
    )?;

    event_loop.handle().insert_source(
        WaylandSource::new(display),
        |(), display, data: &mut CalloopData| {
            match display.dispatch_clients(&mut data.state) {
                Ok(n) => tracing::debug!("dispatched {n} wayland requests"),
                Err(e) => tracing::error!("wayland dispatch error: {e}"),
            }
            if let Err(e) = display.flush_clients() {
                tracing::error!("wayland flush error: {e}");
            }
            crate::udev::apply_gamma(data);
            data.request_redraw();
            Ok(smithay::reexports::calloop::PostAction::Continue)
        },
    )?;

    let mut data = CalloopData {
        state,
        hardware: None,
        pending_command,
        redraw_queued: false,
    };
    // XWayland: spawn the server and attach our X11 window manager once it is
    // ready. The config program is started once `DISPLAY` is known (or right
    // away if XWayland is disabled or fails), so config programs can spawn
    // X11 clients directly.
    if want_xwayland {
        match XWayland::spawn(
            &display_handle,
            None,
            std::iter::empty::<(String, String)>(),
            true,
            Stdio::null(),
            Stdio::null(),
            |_| (),
        ) {
            Ok((xwayland, client)) => {
                let wm_loop_handle = event_loop.handle();
                event_loop.handle().insert_source(
                    xwayland,
                    move |event, _, data: &mut CalloopData| match event {
                        XWaylandEvent::Ready {
                            x11_socket,
                            display_number,
                        } => {
                            match X11Wm::start_wm(
                                wm_loop_handle.clone(),
                                x11_socket,
                                client.clone(),
                            ) {
                                Ok(wm) => {
                                    data.state.xwm = Some(wm);
                                    data.state.x11_display = Some(display_number);
                                    tracing::info!(display_number, "XWayland ready");
                                    data.state.notify(aquawm_proto::Event::XWaylandReady {
                                        display: display_number,
                                    });
                                }
                                Err(e) => {
                                    tracing::error!("failed to start X11 WM: {e}");
                                }
                            }
                            let env = [("DISPLAY".to_string(), format!(":{display_number}"))];
                            data.state.start_config_program(&env);
                            if let Some(command) = data.pending_command.take() {
                                data.state.spawn_shell(&command, Some(display_number));
                            }
                        }
                        XWaylandEvent::Error => {
                            tracing::warn!("XWayland failed to start");
                            data.state.start_config_program(&[]);
                            if let Some(command) = data.pending_command.take() {
                                data.state.spawn_shell(&command, None);
                            }
                        }
                    },
                )?;
            }
            Err(e) => {
                tracing::warn!("could not spawn XWayland (X11 apps unavailable): {e}");
                data.state.start_config_program(&[]);
                if let Some(command) = data.pending_command.take() {
                    data.state.spawn_shell(&command, None);
                }
            }
        }
    } else {
        data.state.start_config_program(&[]);
        if let Some(command) = data.pending_command.take() {
            data.state.spawn_shell(&command, None);
        }
    }

    let use_udev = match cli.backend.as_str() {
        "udev" => true,
        "winit" => false,
        "auto" => {
            std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none()
        }
        other => return Err(format!("unknown backend: {other}").into()),
    };
    if use_udev {
        udev::init_udev(&mut event_loop, &mut data)?;
    } else {
        winit_backend::init_winit(&mut event_loop, &mut data)?;
    }

    eprintln!(
        "aquawm: running on WAYLAND_DISPLAY={}",
        socket_name.to_string_lossy()
    );

    event_loop.run(None, &mut data, |_| {})?;

    if let Some(service) = data.state.config_service.take() {
        service.stop();
    }
    Ok(())
}

impl XWaylandShellHandler for CalloopData {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        self.state.xwayland_shell_state()
    }
}

impl XwmHandler for CalloopData {
    fn xwm_state(&mut self, xwm: XwmId) -> &mut X11Wm {
        XwmHandler::xwm_state(&mut self.state, xwm)
    }
    fn new_window(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::new_window(&mut self.state, xwm, window)
    }
    fn new_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::new_override_redirect_window(&mut self.state, xwm, window)
    }
    fn map_window_request(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::map_window_request(&mut self.state, xwm, window)
    }
    fn mapped_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::mapped_override_redirect_window(&mut self.state, xwm, window)
    }
    fn unmapped_window(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::unmapped_window(&mut self.state, xwm, window)
    }
    fn destroyed_window(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::destroyed_window(&mut self.state, xwm, window)
    }
    fn configure_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        reorder: Option<Reorder>,
    ) {
        XwmHandler::configure_request(&mut self.state, xwm, window, x, y, w, h, reorder)
    }
    fn configure_notify(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        geometry: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
        above: Option<X11Window>,
    ) {
        XwmHandler::configure_notify(&mut self.state, xwm, window, geometry, above)
    }
    fn property_notify(&mut self, xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        XwmHandler::property_notify(&mut self.state, xwm, window, property)
    }
    fn allow_selection_access(&mut self, xwm: XwmId, selection: SelectionTarget) -> bool {
        XwmHandler::allow_selection_access(&mut self.state, xwm, selection)
    }
    fn send_selection(
        &mut self,
        xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        XwmHandler::send_selection(&mut self.state, xwm, selection, mime_type, fd)
    }
    fn new_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        XwmHandler::new_selection(&mut self.state, xwm, selection, mime_types)
    }
    fn cleared_selection(&mut self, xwm: XwmId, selection: SelectionTarget) {
        XwmHandler::cleared_selection(&mut self.state, xwm, selection)
    }
    fn maximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::maximize_request(&mut self.state, xwm, window)
    }
    fn unmaximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::unmaximize_request(&mut self.state, xwm, window)
    }
    fn fullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::fullscreen_request(&mut self.state, xwm, window)
    }
    fn unfullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        XwmHandler::unfullscreen_request(&mut self.state, xwm, window)
    }
    fn move_request(&mut self, xwm: XwmId, window: X11Surface, button: u32) {
        XwmHandler::move_request(&mut self.state, xwm, window, button)
    }
    fn resize_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        button: u32,
        resize_edge: XwmResizeEdge,
    ) {
        XwmHandler::resize_request(&mut self.state, xwm, window, button, resize_edge)
    }
}

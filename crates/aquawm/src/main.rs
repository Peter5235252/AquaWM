//! AquaWM compositor entry point (nested Smithay/winit MVP).

mod grabs;
mod handlers;
mod input;
mod render;
mod state;
mod udev;
mod winit_backend;

use aquawm_config::{ConfigProgram, default_socket_path};
use aquawm_core::config::default_config_path;
use aquawm_egl::WaylandSource;
use clap::Parser;
use handlers::ClientState;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{Reorder, ResizeEdge as XwmResizeEdge, X11Window, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

pub struct CalloopData {
    pub state: state::AquaWM,
    pub hardware: Option<udev::HardwareBackend>,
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

    let cli = Cli::parse();

    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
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

    let default_path = default_config_path();
    let (mut program, config_path) = match cli.config_prog {
        Some(prog) => {
            let mut cp = ConfigProgram::new(&prog);
            for arg in cli.config_args {
                cp = cp.with_arg(arg);
            }
            (Some(cp), prog)
        }
        None if !cli.no_config && default_path.exists() => (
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
    );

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
            Ok(smithay::reexports::calloop::PostAction::Continue)
        },
    )?;

    let mut data = CalloopData {
        state,
        hardware: None,
    };
    // XWayland: spawn the server (idle until an X11 client connects) and
    // attach our X11 window manager once it is ready.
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
                        match X11Wm::start_wm(wm_loop_handle.clone(), x11_socket, client.clone()) {
                            Ok(wm) => {
                                data.state.xwm = Some(wm);
                                data.state.x11_display = Some(display_number);
                                tracing::info!(display_number, "XWayland ready");
                            }
                            Err(e) => tracing::error!("failed to start X11 WM: {e}"),
                        }
                    }
                    XWaylandEvent::Error => {
                        tracing::warn!("XWayland failed to start");
                    }
                },
            )?;
        }
        Err(e) => tracing::warn!("could not spawn XWayland (X11 apps unavailable): {e}"),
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
    if let Some(command) = cli.command {
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("WAYLAND_DISPLAY", &socket_name)
            .spawn();
    }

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

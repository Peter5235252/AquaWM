//! Headless demo/reference host for the AquaWM configuration protocol.
//!
//! The real compositor will replace this with its own state machine; this
//! binary exercises the whole socket/config-program pipeline without
//! requiring a display server, and is used by the CLI integration tests.

use aquawm_config::{
    ClientId, ConfigProgram, ReloadSource, ServiceEvent, ServiceHandle, ServiceOptions,
    default_socket_path, validate_apply_params,
};
use aquawm_core::Config;
use aquawm_proto::{
    self as proto, Action, ActionParams, ApplyConfigResult, Event, RpcError, StateSnapshot,
    error_codes, method,
};
use clap::Parser;
use serde_json::Value;
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;

#[derive(Parser, Debug)]
#[command(
    name = "aquawm-configd",
    version,
    about = "Headless AquaWM config protocol host"
)]
struct Cli {
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Config program to spawn (executable in any language).
    #[arg(long)]
    config_prog: Option<PathBuf>,
    #[arg(long, trailing_var_arg = true)]
    prog_args: Vec<String>,
    #[arg(long)]
    debounce_ms: Option<u64>,
}

struct DemoState {
    config: Config,
    revision: u64,
    fallback: bool,
    active_workspace: u8,
}

impl DemoState {
    fn new() -> Self {
        Self {
            config: Config::default(),
            revision: 0,
            fallback: true,
            active_workspace: 0,
        }
    }

    fn workspaces(&self) -> u8 {
        self.config.workspaces.clamp(1, 9) as u8
    }

    fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            outputs: vec![],
            windows: vec![],
            active_workspace: self.active_workspace,
            workspaces: self.workspaces(),
            layout: self.config.layout,
            focused_window: None,
            x11_display: None,
        }
    }
}

fn respond(handle: &ServiceHandle, client: ClientId, id: proto::Id, result: Value) {
    match proto::Response::success(id.clone(), result) {
        Ok(response) => {
            let _ = handle.respond(client, response);
        }
        Err(e) => {
            let _ = handle.respond(
                client,
                proto::Response::error(
                    id.clone(),
                    RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                ),
            );
        }
    }
}

fn respond_error(handle: &ServiceHandle, client: ClientId, id: proto::Id, error: RpcError) {
    let _ = handle.respond(client, proto::Response::error(id, error));
}

fn spawn_detached(argv: &[String], env: &BTreeMap<String, String>) -> Result<(), String> {
    if argv.is_empty() || argv[0].is_empty() {
        return Err("spawn requires a non-empty argv list".into());
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.process_group(0);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

enum ActionResult {
    Continue,
    Stop,
}

fn run_action(
    state: &mut DemoState,
    handle: &ServiceHandle,
    action: Action,
) -> Result<ActionResult, RpcError> {
    match action {
        Action::Quit => {
            let _ = handle.notify_event(Event::Shutdown);
            Ok(ActionResult::Stop)
        }
        Action::SpawnTerminal => {
            let argv = [state.config.terminal.clone()];
            spawn_detached(&argv, &BTreeMap::new())
                .map_err(|e| RpcError::new(error_codes::INTERNAL_ERROR, e))?;
            Ok(ActionResult::Continue)
        }
        Action::Spawn { argv } => {
            spawn_detached(&argv, &BTreeMap::new())
                .map_err(|e| RpcError::new(error_codes::INTERNAL_ERROR, e))?;
            Ok(ActionResult::Continue)
        }
        Action::CycleLayout => {
            state.config.layout = state.config.layout.next();
            let _ = handle.notify_event(Event::LayoutChanged {
                layout: state.config.layout,
            });
            Ok(ActionResult::Continue)
        }
        Action::Workspace(n) => {
            let idx = n.saturating_sub(1);
            if idx >= state.workspaces() {
                return Err(RpcError::new(
                    error_codes::INVALID_PARAMS,
                    format!("workspace {n} out of range 1..={}", state.workspaces()),
                ));
            }
            state.active_workspace = idx;
            let _ = handle.notify_event(Event::WorkspaceChanged { workspace: idx });
            Ok(ActionResult::Continue)
        }
        Action::MoveToWorkspace(_)
        | Action::ToggleFloating
        | Action::ToggleFullscreen
        | Action::ToggleMaximized
        | Action::ToggleSticky
        | Action::FocusNext
        | Action::FocusPrev
        | Action::FocusLast
        | Action::Layout(_)
        | Action::GrowMaster
        | Action::ShrinkMaster
        | Action::SwapNext
        | Action::SwapPrev
        | Action::WorkspaceNext
        | Action::WorkspacePrev
        | Action::Close => Ok(ActionResult::Continue),
        Action::ReloadConfig => {
            let _ = handle.request_reload(ReloadSource::Manual);
            Ok(ActionResult::Continue)
        }
        Action::Notify { name } => {
            let _ = handle.notify_event(Event::BindingPressed { name });
            Ok(ActionResult::Continue)
        }
    }
}

fn handle_request(
    state: &mut DemoState,
    handle: &ServiceHandle,
    client: ClientId,
    req: proto::Request,
) -> bool {
    let id = req.id.clone();
    let mut stop = false;
    match req.method.as_str() {
        method::APPLY_CONFIG => match validate_apply_params(req.params) {
            Ok(applied) => {
                state.config = applied.config;
                state.revision = applied.revision;
                state.fallback = false;
                let max_ws = state.workspaces().saturating_sub(1);
                if state.active_workspace > max_ws {
                    state.active_workspace = max_ws;
                }
                let result = ApplyConfigResult {
                    revision: state.revision,
                    warnings: vec![],
                };
                let _ = handle.notify_event(Event::ConfigApplied {
                    revision: state.revision,
                });
                match serde_json::to_value(result) {
                    Ok(value) => respond(handle, client, id, value),
                    Err(e) => respond_error(
                        handle,
                        client,
                        id,
                        RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                    ),
                }
            }
            Err(rpc_error) => {
                let _ = handle.notify_event(Event::ConfigError {
                    message: rpc_error.message.clone(),
                });
                respond_error(handle, client, id, rpc_error);
            }
        },
        method::GET_STATE => match serde_json::to_value(state.snapshot()) {
            Ok(value) => respond(handle, client, id, value),
            Err(e) => respond_error(
                handle,
                client,
                id,
                RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
            ),
        },
        method::RUN_ACTION => {
            let parsed: Result<ActionParams, _> =
                serde_json::from_value(req.params.unwrap_or(Value::Null));
            match parsed {
                Ok(params) => match run_action(state, handle, params.action) {
                    Ok(ActionResult::Continue) => respond(handle, client, id, Value::Null),
                    Ok(ActionResult::Stop) => {
                        respond(handle, client, id, Value::Null);
                        stop = true;
                    }
                    Err(e) => respond_error(handle, client, id, e),
                },
                Err(e) => respond_error(
                    handle,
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
                Ok(params) => match spawn_detached(&params.argv, &params.env) {
                    Ok(()) => respond(handle, client, id, Value::Null),
                    Err(e) => respond_error(
                        handle,
                        client,
                        id,
                        RpcError::new(error_codes::INTERNAL_ERROR, e),
                    ),
                },
                Err(e) => respond_error(
                    handle,
                    client,
                    id,
                    RpcError::new(error_codes::INVALID_PARAMS, format!("invalid spawn: {e}")),
                ),
            }
        }
        method::SWITCH_WORKSPACE => {
            let parsed: Result<proto::SwitchWorkspaceParams, _> =
                serde_json::from_value(req.params.unwrap_or(Value::Null));
            match parsed {
                Ok(params) => {
                    if params.workspace >= state.workspaces() {
                        respond_error(
                            handle,
                            client,
                            id,
                            RpcError::new(
                                error_codes::INVALID_PARAMS,
                                format!("workspace out of range: {}", params.workspace),
                            ),
                        );
                    } else {
                        state.active_workspace = params.workspace;
                        let _ = handle.notify_event(Event::WorkspaceChanged {
                            workspace: params.workspace,
                        });
                        respond(handle, client, id, Value::Null);
                    }
                }
                Err(e) => respond_error(
                    handle,
                    client,
                    id,
                    RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")),
                ),
            }
        }
        method::CLOSE_WINDOW
        | method::FOCUS_WINDOW
        | method::MOVE_WINDOW
        | method::SET_WINDOW_FLOATING => respond_error(
            handle,
            client,
            id,
            RpcError::new(error_codes::NOT_FOUND, "no windows in headless service"),
        ),
        method::QUIT => {
            respond(handle, client, id, Value::Null);
            let _ = handle.notify_event(Event::Shutdown);
            stop = true;
        }
        other => {
            respond_error(
                handle,
                client,
                id,
                RpcError::new(
                    error_codes::METHOD_NOT_FOUND,
                    format!("unknown method: {other}"),
                ),
            );
        }
    }
    stop
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let socket = cli.socket.unwrap_or_else(default_socket_path);
    let mut options = ServiceOptions::new(&socket);
    if let Some(program) = cli.config_prog {
        let mut cfg = ConfigProgram::new(program);
        for arg in cli.prog_args {
            cfg = cfg.with_arg(arg);
        }
        options = options.with_config_program(cfg);
    }
    if let Some(debounce_ms) = cli.debounce_ms {
        options = options.with_debounce_ms(debounce_ms);
    }
    let (ev_tx, ev_rx) = mpsc::channel();
    let handle = match options.start(move |event| {
        let _ = ev_tx.send(event);
    }) {
        Ok(handle) => handle,
        Err(e) => {
            eprintln!("aquawm-configd: {e}");
            return std::process::ExitCode::from(1);
        }
    };
    eprintln!("aquawm-configd: listening on {}", socket.display());

    let mut state = DemoState::new();
    let mut stop = false;
    while !stop {
        let Ok(event) = ev_rx.recv() else {
            break;
        };
        match event {
            ServiceEvent::Message { client, message } => {
                if let proto::Incoming::Request(req) = message {
                    stop = handle_request(&mut state, &handle, client, req);
                }
            }
            ServiceEvent::ClientConnected { client } => {
                eprintln!("aquawm-configd: client {client} connected");
            }
            ServiceEvent::ClientDisconnected { client } => {
                eprintln!("aquawm-configd: client {client} disconnected");
            }
            ServiceEvent::ConfigProgramSpawned { pid } => {
                eprintln!("aquawm-configd: config program spawned (pid {pid})");
            }
            ServiceEvent::ConfigProgramExited { code, success } => {
                eprintln!(
                    "aquawm-configd: config program exited (code={code:?}, success={success})"
                );
            }
            ServiceEvent::ConfigProgramSpawnFailed { message } => {
                eprintln!("aquawm-configd: config program spawn failed: {message}");
            }
            ServiceEvent::ReloadRequested { source } => {
                eprintln!("aquawm-configd: reload requested ({source:?})");
            }
            ServiceEvent::WatchError { message } => {
                eprintln!("aquawm-configd: watch error: {message}");
            }
        }
    }
    handle.stop();
    eprintln!("aquawm-configd: stopped");
    std::process::ExitCode::SUCCESS
}

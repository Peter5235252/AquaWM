//! `aquawm-ctl`: small CLI client for the AquaWM configuration socket.

use aquawm_config::{Client, default_socket_path};
use aquawm_core::Action;
use aquawm_core::tiling::Layout;
use aquawm_proto::{self as proto, PROTOCOL_VERSION, method};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Parser, Debug)]
#[command(
    name = "aquawm-ctl",
    version,
    about = "Control AquaWM's configuration socket"
)]
struct Cli {
    /// Override the config socket path (default: AQUAWM_CONFIG_SOCKET or runtime dir).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Fetch the compositor state snapshot.
    State,
    /// Apply a JSON configuration snapshot from a file ("-" reads stdin).
    Apply { file: String },
    /// Run a configured action, e.g. `action close` or `action workspace 2`.
    Action {
        action: String,
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Close a window by id.
    Close { id: u64 },
    /// Focus a window by id.
    Focus { id: u64 },
    /// Move a window to a zero-based workspace.
    Move { id: u64, workspace: u8 },
    /// Make a window floating by id.
    Float { id: u64 },
    /// Make a window tiled by id.
    Unfloat { id: u64 },
    /// Switch to a zero-based workspace.
    SwitchWorkspace { workspace: u8 },
    /// Print compositor events until interrupted.
    Events,
    /// Ask the compositor to quit.
    Quit,
}

fn parse_action(action: &str, args: &[String]) -> Result<Action, String> {
    let value = if args.is_empty() {
        let trimmed = action.trim();
        if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"') {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|e| format!("invalid action JSON: {e}"))?
        } else {
            Value::String(action.to_string())
        }
    } else {
        match action {
            "workspace" | "move-to-workspace" => {
                if args.len() != 1 {
                    return Err(format!("{action} takes exactly one workspace number"));
                }
                let n: u8 = args[0]
                    .parse()
                    .map_err(|_| format!("invalid workspace number: {}", args[0]))?;
                json!({ action: n })
            }
            "notify" => {
                if args.len() != 1 {
                    return Err("notify takes exactly one event name".into());
                }
                json!({ "notify": { "name": args[0] } })
            }
            "spawn" => json!({ "spawn": { "argv": args } }),
            "layout" => {
                if args.len() != 1 {
                    return Err("layout takes exactly one layout name".into());
                }
                let layout = Layout::from_name(&args[0])
                    .ok_or_else(|| format!("unknown layout: {}", args[0]))?;
                json!({ "layout": layout.name() })
            }
            _ => return Err(format!("action '{action}' does not take arguments")),
        }
    };
    serde_json::from_value::<Action>(value).map_err(|e| format!("invalid action: {e}"))
}

fn connect(socket: Option<&PathBuf>) -> Result<Client, String> {
    let path = match socket {
        Some(path) => path.clone(),
        None => default_socket_path(),
    };
    Client::connect(&path).map_err(|e| format!("cannot connect to {}: {e}", path.display()))
}

fn print_response(response: &proto::Response) -> ExitCode {
    if let Some(error) = &response.error {
        eprintln!(
            "error: {}",
            serde_json::to_string_pretty(error).unwrap_or_else(|_| error.message.clone())
        );
        return ExitCode::from(1);
    }
    match &response.result {
        Some(result) => {
            println!(
                "{}",
                serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string())
            );
            ExitCode::SUCCESS
        }
        None => ExitCode::SUCCESS,
    }
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::State => {
            let mut client = connect(cli.socket.as_ref())?;
            let resp = client
                .call(method::GET_STATE, None)
                .map_err(|e| e.to_string())?;
            Ok(print_response(&resp))
        }
        Command::Apply { file } => {
            let text = if file == "-" {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("cannot read stdin: {e}"))?;
                buf
            } else {
                std::fs::read_to_string(&file).map_err(|e| format!("cannot read {file}: {e}"))?
            };
            let value: Value =
                serde_json::from_str(&text).map_err(|e| format!("invalid JSON in {file}: {e}"))?;
            let params = if value.get("config").is_some() {
                value
            } else {
                let revision = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                json!({
                    "schema_version": PROTOCOL_VERSION,
                    "revision": revision,
                    "config": value,
                })
            };
            let mut client = connect(cli.socket.as_ref())?;
            let resp = client
                .call(method::APPLY_CONFIG, Some(params))
                .map_err(|e| e.to_string())?;
            Ok(print_response(&resp))
        }
        Command::Action { action, args } => {
            let action = parse_action(&action, &args)?;
            let mut client = connect(cli.socket.as_ref())?;
            let params =
                serde_json::to_value(proto::ActionParams { action }).map_err(|e| e.to_string())?;
            let resp = client
                .call(method::RUN_ACTION, Some(params))
                .map_err(|e| e.to_string())?;
            Ok(print_response(&resp))
        }
        Command::Close { id } => window_call(
            cli.socket.as_ref(),
            method::CLOSE_WINDOW,
            proto::WindowParams { id },
        ),
        Command::Focus { id } => window_call(
            cli.socket.as_ref(),
            method::FOCUS_WINDOW,
            proto::WindowParams { id },
        ),
        Command::Move { id, workspace } => window_call(
            cli.socket.as_ref(),
            method::MOVE_WINDOW,
            proto::MoveWindowParams { id, workspace },
        ),
        Command::Float { id } => window_call(
            cli.socket.as_ref(),
            method::SET_WINDOW_FLOATING,
            proto::SetWindowFloatingParams { id, floating: true },
        ),
        Command::Unfloat { id } => window_call(
            cli.socket.as_ref(),
            method::SET_WINDOW_FLOATING,
            proto::SetWindowFloatingParams {
                id,
                floating: false,
            },
        ),
        Command::SwitchWorkspace { workspace } => {
            let mut client = connect(cli.socket.as_ref())?;
            let params = serde_json::to_value(proto::SwitchWorkspaceParams { workspace })
                .map_err(|e| e.to_string())?;
            let resp = client
                .call(method::SWITCH_WORKSPACE, Some(params))
                .map_err(|e| e.to_string())?;
            Ok(print_response(&resp))
        }
        Command::Events => {
            let mut client = connect(cli.socket.as_ref())?;
            while let Some(value) = client.read_raw().map_err(|e| e.to_string())? {
                println!(
                    "{}",
                    serde_json::to_string(&value).unwrap_or_else(|_| value.to_string())
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Quit => {
            let mut client = connect(cli.socket.as_ref())?;
            let params = serde_json::to_value(proto::ActionParams {
                action: Action::Quit,
            })
            .map_err(|e| e.to_string())?;
            let resp = client
                .call(method::RUN_ACTION, Some(params))
                .map_err(|e| e.to_string())?;
            Ok(print_response(&resp))
        }
    }
}

fn window_call<T: serde::Serialize>(
    socket: Option<&PathBuf>,
    method_name: &str,
    params: T,
) -> Result<ExitCode, String> {
    let mut client = connect(socket)?;
    let params = serde_json::to_value(params).map_err(|e| e.to_string())?;
    let resp = client
        .call(method_name, Some(params))
        .map_err(|e| e.to_string())?;
    Ok(print_response(&resp))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("aquawm-ctl: {message}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_builtin_and_structured_actions() {
        assert_eq!(parse_action("close", &[]).unwrap(), Action::Close);
        assert_eq!(
            parse_action("workspace", &["2".into()]).unwrap(),
            Action::Workspace(2)
        );
        assert_eq!(
            parse_action("move-to-workspace", &["3".into()]).unwrap(),
            Action::MoveToWorkspace(3)
        );
        assert_eq!(
            parse_action("notify", &["toggle-bar".into()]).unwrap(),
            Action::Notify {
                name: "toggle-bar".into()
            }
        );
        assert_eq!(
            parse_action("spawn", &["firefox".into(), "--new-window".into()]).unwrap(),
            Action::Spawn {
                argv: vec!["firefox".into(), "--new-window".into()]
            }
        );
        assert_eq!(
            parse_action(r#"{"workspace": 4}"#, &[]).unwrap(),
            Action::Workspace(4)
        );
        assert_eq!(
            parse_action("layout", &["grid".into()]).unwrap(),
            Action::Layout(Layout::Grid)
        );
        assert_eq!(
            parse_action("toggle-fullscreen", &[]).unwrap(),
            Action::ToggleFullscreen
        );
        assert!(parse_action("layout", &["nope".into()]).is_err());
        assert!(parse_action("close", &["extra".into()]).is_err());
        assert!(parse_action("workspace", &["nope".into()]).is_err());
    }
}

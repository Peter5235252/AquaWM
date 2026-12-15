//! Language-agnostic configuration protocol for AquaWM.
//!
//! The compositor embeds no scripting language. A user-supplied config
//! program in any language connects to the compositor's Unix socket and
//! speaks JSON-RPC 2.0 over newline-delimited JSON (one JSON object per
//! line). This crate defines the protocol version, typed method payloads,
//! events, and the NDJSON framing helpers.

pub use aquawm_core::Action;
use aquawm_core::Config;
use aquawm_core::effects::Animations;
use aquawm_core::tiling::Layout;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

/// Protocol/schema version understood by this crate.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum size of a single NDJSON message in bytes.
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Environment variable telling a config program where to connect.
pub const ENV_CONFIG_SOCKET: &str = "AQUAWM_CONFIG_SOCKET";
/// Environment variable exposing [`PROTOCOL_VERSION`] to config programs.
pub const ENV_PROTOCOL_VERSION: &str = "AQUAWM_PROTOCOL_VERSION";

pub mod method {
    pub const APPLY_CONFIG: &str = "apply_config";
    pub const GET_STATE: &str = "get_state";
    pub const SPAWN: &str = "spawn";
    pub const RUN_ACTION: &str = "run_action";
    pub const CLOSE_WINDOW: &str = "close_window";
    pub const FOCUS_WINDOW: &str = "focus_window";
    pub const MOVE_WINDOW: &str = "move_window";
    pub const SET_WINDOW_FLOATING: &str = "set_window_floating";
    pub const SWITCH_WORKSPACE: &str = "switch_workspace";
    pub const QUIT: &str = "quit";
    pub const EVENT: &str = "event";
}

pub mod error_codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    /// The configuration snapshot failed validation; `data` holds messages.
    pub const CONFIG_INVALID: i32 = -32000;
    /// The requested window/workspace/resource does not exist.
    pub const NOT_FOUND: i32 = -32001;
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("message exceeds {0} bytes")]
    TooLarge(usize),
    #[error("invalid message: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, ProtoError>;

/// JSON-RPC request/response identifier (number or string).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Number(i64),
    String(String),
}

impl From<i64> for Id {
    fn from(value: i64) -> Self {
        Id::Number(value)
    }
}

impl From<String> for Id {
    fn from(value: String) -> Self {
        Id::String(value)
    }
}

impl From<&str> for Id {
    fn from(value: &str) -> Self {
        Id::String(value.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: Id,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Request {
    pub fn new(id: Id, method: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params: None,
        }
    }

    pub fn with_params(mut self, params: impl Serialize) -> Result<Self> {
        self.params = Some(serde_json::to_value(params)?);
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Notification {
    pub fn new(method: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            method: method.into(),
            params: None,
        }
    }

    pub fn with_params(mut self, params: impl Serialize) -> Result<Self> {
        self.params = Some(serde_json::to_value(params)?);
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: impl Serialize) -> Result<Self> {
        self.data = Some(serde_json::to_value(data)?);
        Ok(self)
    }
}

fn deserialize_present<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Id,
    /// `Some(Value::Null)` is a valid JSON-RPC success result; `None` means
    /// the field was absent (an error response).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present"
    )]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn success(id: Id, result: impl Serialize) -> Result<Self> {
        Ok(Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    pub fn error(id: Id, error: RpcError) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// Any JSON-RPC message received on a connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Request(Request),
    Notification(Notification),
    Response(Response),
}

pub fn parse_incoming(value: Value) -> Result<Incoming> {
    let obj = value
        .as_object()
        .ok_or_else(|| ProtoError::Invalid("message must be a JSON object".into()))?;
    match obj.get("jsonrpc").and_then(Value::as_str) {
        Some("2.0") => {}
        _ => return Err(ProtoError::Invalid("jsonrpc must be \"2.0\"".into())),
    }
    if obj.contains_key("method") {
        if obj.contains_key("id") {
            let req: Request = serde_json::from_value(value)?;
            if req.method.is_empty() {
                return Err(ProtoError::Invalid("method must not be empty".into()));
            }
            Ok(Incoming::Request(req))
        } else {
            let note: Notification = serde_json::from_value(value)?;
            if note.method.is_empty() {
                return Err(ProtoError::Invalid("method must not be empty".into()));
            }
            Ok(Incoming::Notification(note))
        }
    } else if obj.contains_key("id") {
        let resp: Response = serde_json::from_value(value)?;
        if resp.result.is_some() == resp.error.is_some() {
            return Err(ProtoError::Invalid(
                "response must contain exactly one of result/error".into(),
            ));
        }
        Ok(Incoming::Response(resp))
    } else {
        Err(ProtoError::Invalid(
            "message has neither method nor id".into(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Typed method payloads
// ---------------------------------------------------------------------------

fn default_schema_version() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyConfigParams {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub revision: u64,
    pub config: Config,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ApplyConfigResult {
    pub revision: u64,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpawnParams {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionParams {
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowParams {
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveWindowParams {
    pub id: u64,
    /// Zero-based workspace index (protocol convention).
    pub workspace: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWindowFloatingParams {
    pub id: u64,
    pub floating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchWorkspaceParams {
    /// Zero-based workspace index (protocol convention). The legacy
    /// keybinding action `Action::Workspace` stays 1-based.
    pub workspace: u8,
}

// ---------------------------------------------------------------------------
// State snapshot and events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputState {
    pub name: String,
    pub width: i32,
    pub height: i32,
    /// Refresh rate in milli-Hz.
    pub refresh_mhz: i32,
    pub vrr: bool,
    /// Zero-based active workspace on this output.
    #[serde(default)]
    pub active_workspace: u8,
    /// True for the output that currently owns keyboard/pointer focus.
    #[serde(default)]
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub id: u64,
    /// Name of the output this window belongs to (empty in older snapshots).
    #[serde(default)]
    pub output: String,
    pub app_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    pub xwayland: bool,
    /// Zero-based workspace index (protocol convention).
    pub workspace: u8,
    pub floating: bool,
    pub fullscreen: bool,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub sticky: bool,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSnapshot {
    #[serde(default)]
    pub outputs: Vec<OutputState>,
    #[serde(default)]
    pub windows: Vec<WindowState>,
    /// Zero-based workspace index (protocol convention).
    pub active_workspace: u8,
    pub workspaces: u8,
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_window: Option<u64>,
    /// X11 display number once XWayland is ready (`DISPLAY=:N`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x11_display: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    WindowOpened {
        window: WindowState,
    },
    WindowClosed {
        id: u64,
    },
    WindowTitleChanged {
        id: u64,
        title: String,
    },
    FocusChanged {
        id: Option<u64>,
    },
    WorkspaceChanged {
        workspace: u8,
    },
    LayoutChanged {
        layout: Layout,
    },
    #[serde(rename = "xwayland_ready")]
    XWaylandReady {
        display: u32,
    },
    OutputAdded {
        output: OutputState,
    },
    OutputRemoved {
        name: String,
    },
    ConfigApplied {
        revision: u64,
    },
    ConfigError {
        message: String,
    },
    ReloadRequested,
    BindingPressed {
        name: String,
    },
    Shutdown,
}

impl Event {
    /// Wrap the event as a JSON-RPC notification on the `event` method.
    pub fn into_notification(self) -> Result<Notification> {
        Notification::new(method::EVENT).with_params(self)
    }
}

/// Optional helper for state snapshots carrying animation settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimationState {
    pub animations: Animations,
}

// ---------------------------------------------------------------------------
// NDJSON framing
// ---------------------------------------------------------------------------

/// Read one JSON message from a newline-delimited stream.
///
/// Returns `Ok(None)` at end of stream. Blank lines are skipped. A line
/// longer than [`MAX_MESSAGE_BYTES`] is drained and reported as
/// [`ProtoError::TooLarge`] so the connection can be closed cleanly.
pub fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>> {
    loop {
        let mut line = Vec::new();
        let mut too_large = false;
        let mut saw_any = false;
        let mut eof = false;

        loop {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                eof = true;
                break;
            }
            saw_any = true;
            match buf.iter().position(|&b| b == b'\n') {
                Some(pos) => {
                    if line.len() + pos > MAX_MESSAGE_BYTES {
                        too_large = true;
                    } else {
                        line.extend_from_slice(&buf[..pos]);
                    }
                    reader.consume(pos + 1);
                    break;
                }
                None => {
                    let len = buf.len();
                    if line.len() + len > MAX_MESSAGE_BYTES {
                        too_large = true;
                    } else {
                        line.extend_from_slice(buf);
                    }
                    reader.consume(len);
                }
            }
        }
        let _ = eof;

        if !saw_any && line.is_empty() {
            return Ok(None);
        }
        if too_large {
            return Err(ProtoError::TooLarge(MAX_MESSAGE_BYTES));
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let value = serde_json::from_slice(&line)?;
        return Ok(Some(value));
    }
}

/// Write one JSON message followed by a newline and flush.
pub fn write_message<W: Write, T: Serialize>(writer: &mut W, message: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn framing_roundtrip() {
        let req = Request::new(Id::from(1), method::GET_STATE);

        let mut buf = Vec::new();
        write_message(&mut buf, &req).unwrap();
        write_message(
            &mut buf,
            &Notification::new(method::EVENT)
                .with_params(Event::ReloadRequested)
                .unwrap(),
        )
        .unwrap();
        buf.extend_from_slice(b"\n\r\n");
        let mut cursor = Cursor::new(buf);
        let first = read_message(&mut cursor).unwrap().unwrap();
        let second = read_message(&mut cursor).unwrap().unwrap();
        assert_eq!(first["method"], method::GET_STATE);
        assert_eq!(second["params"]["type"], "reload_requested");
        assert!(read_message(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn oversize_message_rejected() {
        let big = vec![b'a'; MAX_MESSAGE_BYTES + 10];
        let mut data = big;
        data.push(b'\n');
        let mut cursor = Cursor::new(data);
        let err = read_message(&mut cursor).unwrap_err();
        assert!(matches!(err, ProtoError::TooLarge(_)));
    }

    #[test]
    fn eof_without_newline() {
        let mut cursor =
            Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"quit\"}".to_vec());
        let v = read_message(&mut cursor).unwrap().unwrap();
        assert_eq!(v["method"], "quit");
        assert!(read_message(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn incoming_classification() {
        let val = serde_json::to_value(Request::new(Id::from("a"), "get_state")).unwrap();
        assert!(matches!(parse_incoming(val).unwrap(), Incoming::Request(_)));

        let val = serde_json::to_value(Notification::new("event")).unwrap();
        assert!(matches!(
            parse_incoming(val).unwrap(),
            Incoming::Notification(_)
        ));

        let val = serde_json::to_value(Response::success(Id::from(7), "ok").unwrap()).unwrap();
        assert!(matches!(
            parse_incoming(val).unwrap(),
            Incoming::Response(_)
        ));

        let bad = serde_json::json!({"jsonrpc": "1.0", "id": 1, "method": "x"});
        assert!(parse_incoming(bad).is_err());

        let bad = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": 1, "error": {"code": 1, "message": "x"}});
        assert!(parse_incoming(bad).is_err());
    }

    #[test]
    fn null_result_response_roundtrip() {
        let resp = Response::success(Id::from(9), ()).unwrap();
        let text = serde_json::to_string(&resp).unwrap();
        assert!(text.contains("\"result\":null"));
        let back: Response = serde_json::from_str(&text).unwrap();
        assert_eq!(back.result, Some(Value::Null));
        assert!(back.error.is_none());
        assert!(matches!(
            parse_incoming(serde_json::from_str(&text).unwrap()).unwrap(),
            Incoming::Response(_)
        ));
    }

    #[test]
    fn error_response_roundtrip() {
        let err = RpcError::new(error_codes::CONFIG_INVALID, "invalid config")
            .with_data(vec!["bad key"])
            .unwrap();
        let resp = Response::error(Id::from(3), err.clone());
        let text = serde_json::to_string(&resp).unwrap();
        let back: Response = serde_json::from_str(&text).unwrap();
        assert_eq!(back, resp);
        assert_eq!(back.error.unwrap().code, error_codes::CONFIG_INVALID);
    }

    #[test]
    fn apply_config_params_parse() {
        let json = r#"{
            "schema_version": 1,
            "revision": 42,
            "config": {
                "gaps": 8,
                "layout": "dwindle",
                "bindings": [
                    {"mods": "Super", "key": "Return", "action": "spawn-terminal"}
                ]
            }
        }"#;
        let params: ApplyConfigParams = serde_json::from_str(json).unwrap();
        assert_eq!(params.schema_version, PROTOCOL_VERSION);
        assert_eq!(params.revision, 42);
        assert_eq!(params.config.gaps, 8);
        assert_eq!(params.config.layout, Layout::Dwindle);
        assert_eq!(params.config.bindings.len(), 1);
        let validated = params.config.validate().unwrap();
        assert_eq!(validated.layout, Layout::Dwindle);

        // schema_version defaults when omitted.
        let json = r#"{"config": {"gaps": 4}}"#;
        let params: ApplyConfigParams = serde_json::from_str(json).unwrap();
        assert_eq!(params.schema_version, PROTOCOL_VERSION);
        assert_eq!(params.config.gaps, 4);
        assert_eq!(
            params.config.bindings.len(),
            aquawm_core::default_config().bindings.len()
        );
    }

    #[test]
    fn event_tagging_and_state_shapes() {
        let ev = Event::WindowOpened {
            window: WindowState {
                id: 1,
                output: "DP-1".into(),
                app_id: "kitty".into(),
                title: "term".into(),
                class: None,
                xwayland: false,
                workspace: 0,
                floating: false,
                fullscreen: false,
                maximized: false,
                sticky: false,
                focused: true,
                x: 0,
                y: 0,
                width: 800,
                height: 600,
            },
        };
        let val = serde_json::to_value(&ev).unwrap();
        assert_eq!(val["type"], "window_opened");
        assert_eq!(val["window"]["app_id"], "kitty");
        let back: Event = serde_json::from_value(val).unwrap();
        assert_eq!(back, ev);

        let snap = StateSnapshot {
            outputs: vec![],
            windows: vec![],
            active_workspace: 0,
            workspaces: 4,
            layout: Layout::Master,
            focused_window: None,
            x11_display: None,
        };
        let text = serde_json::to_string(&snap).unwrap();
        let back: StateSnapshot = serde_json::from_str(&text).unwrap();
        assert_eq!(back, snap);
        // Older snapshots without x11_display still deserialize.
        let old =
            r#"{"outputs":[],"windows":[],"active_workspace":0,"workspaces":4,"layout":"master"}"#;
        let back: StateSnapshot = serde_json::from_str(old).unwrap();
        assert_eq!(back.x11_display, None);
        let ready = Event::XWaylandReady { display: 1 };
        let val = serde_json::to_value(&ready).unwrap();
        assert_eq!(val["type"], "xwayland_ready");
    }
}

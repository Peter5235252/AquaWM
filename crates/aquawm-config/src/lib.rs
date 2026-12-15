//! AquaWM configuration service.
//!
//! A background broker owns the Unix socket, connected clients, and the
//! user-supplied config program. It never touches compositor state directly:
//! parsed JSON-RPC messages are delivered to the caller through a callback
//! (which a compositor bridges into its `calloop` channel), and the caller
//! sends responses/events back through [`ServiceHandle`].
//!
//! Because every callback runs on the broker thread, compositor code should
//! only push events into its own event loop from there and process requests
//! on its main thread.

mod broker;

use aquawm_proto::{Event, Id, Incoming, Notification, PROTOCOL_VERSION, Response};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub use broker::{ClientId, ReloadSource, ServiceEvent, ServiceHandle, ServiceOptions};

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("socket path exists and is not a socket: {0}")]
    NotSocket(PathBuf),
    #[error("background thread failed to start: {0}")]
    ThreadStart(String),
}

/// The user's config program (executable in any language), plus optional
/// arguments and extra environment variables.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigProgram {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: BTreeMap<String, String>,
}

impl ConfigProgram {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    pub fn with_arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
}

/// Current user id via `/proc/self` metadata (no privileges needed).
pub fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Resolve the default config socket path from environment values.
pub fn socket_path_from(
    override_path: Option<&OsStr>,
    runtime_dir: Option<&OsStr>,
    uid: Option<u32>,
    temp_dir: &Path,
) -> PathBuf {
    if let Some(path) = override_path
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    if let Some(dir) = runtime_dir
        && !dir.is_empty()
    {
        return Path::new(dir).join("aquawm").join("config.sock");
    }
    let user = uid
        .map(|u| u.to_string())
        .unwrap_or_else(|| "user".to_string());
    temp_dir.join(format!("aquawm-{user}")).join("config.sock")
}

/// `$AQUAWM_CONFIG_SOCKET`, else `$XDG_RUNTIME_DIR/aquawm/config.sock`, else
/// a per-uid directory under the system temp dir.
pub fn default_socket_path() -> PathBuf {
    socket_path_from(
        std::env::var_os(aquawm_proto::ENV_CONFIG_SOCKET).as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        current_uid(),
        &std::env::temp_dir(),
    )
}

/// Prepare the socket path for binding: create the parent directory (0700),
/// remove a stale socket, and refuse to delete a non-socket file.
pub(crate) fn prepare_socket_path(path: &Path) -> Result<(), ServiceError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
        // Ignore errors on filesystems that do not support Unix modes; the
        // socket file itself is also restricted to 0600.
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            fs::remove_file(path)?;
        } else {
            return Err(ServiceError::NotSocket(path.to_path_buf()));
        }
    }
    Ok(())
}

/// Blocking request/response helper for clients (`aquawm-ctl`, tests,
/// examples).
pub struct Client {
    stream: std::os::unix::net::UnixStream,
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    next_id: i64,
}

impl Client {
    pub fn connect(socket_path: &Path) -> Result<Client, ServiceError> {
        let stream = std::os::unix::net::UnixStream::connect(socket_path)?;
        let reader_stream = stream.try_clone()?;
        Ok(Client {
            stream,
            reader: std::io::BufReader::new(reader_stream),
            next_id: 0,
        })
    }

    pub fn send_raw(&mut self, message: &Value) -> Result<(), ServiceError> {
        aquawm_proto::write_message(&mut self.stream, message)
            .map_err(|e| ServiceError::Io(std::io::Error::other(e.to_string())))
    }

    pub fn read_raw(&mut self) -> Result<Option<Value>, ServiceError> {
        aquawm_proto::read_message(&mut self.reader)
            .map_err(|e| ServiceError::Io(std::io::Error::other(e.to_string())))
    }

    /// Send a request and wait for its response, skipping notifications.
    pub fn call(&mut self, method: &str, params: Option<Value>) -> Result<Response, ServiceError> {
        let id = Id::Number(self.next_id);
        self.next_id += 1;
        let mut req = aquawm_proto::Request::new(id.clone(), method);
        req.params = params;
        aquawm_proto::write_message(&mut self.stream, &req)
            .map_err(|e| ServiceError::Io(std::io::Error::other(e.to_string())))?;
        loop {
            let value = aquawm_proto::read_message(&mut self.reader)
                .map_err(|e| ServiceError::Io(std::io::Error::other(e.to_string())))?
                .ok_or_else(|| ServiceError::Io(std::io::Error::other("connection closed")))?;
            let incoming = aquawm_proto::parse_incoming(value)
                .map_err(|e| ServiceError::Io(std::io::Error::other(e.to_string())))?;
            if let Incoming::Response(resp) = incoming
                && resp.id == id
            {
                return Ok(resp);
            }
        }
    }
}

/// Validate one `apply_config` request payload without touching state.
pub fn validate_apply_params(
    params: Option<Value>,
) -> Result<ValidatedApply, aquawm_proto::RpcError> {
    use aquawm_proto::{RpcError, error_codes};
    let params =
        params.ok_or_else(|| RpcError::new(error_codes::INVALID_PARAMS, "missing params"))?;
    let parsed: aquawm_proto::ApplyConfigParams = serde_json::from_value(params)
        .map_err(|e| RpcError::new(error_codes::INVALID_PARAMS, format!("invalid params: {e}")))?;
    if parsed.schema_version != PROTOCOL_VERSION {
        return Err(RpcError::new(
            error_codes::INVALID_PARAMS,
            format!(
                "unsupported schema_version {}, expected {}",
                parsed.schema_version, PROTOCOL_VERSION
            ),
        ));
    }
    match parsed.config.validate() {
        Ok(config) => Ok(ValidatedApply {
            revision: parsed.revision,
            config,
        }),
        Err(errors) => {
            let mut err = RpcError::new(
                error_codes::CONFIG_INVALID,
                format!("configuration invalid ({} error(s))", errors.len()),
            );
            err.data = serde_json::to_value(errors).ok();
            Err(err)
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedApply {
    pub revision: u64,
    pub config: aquawm_core::Config,
}

/// Wrap an [`Event`] into a JSON-RPC notification.
pub fn event_notification(event: Event) -> Result<Notification, aquawm_proto::ProtoError> {
    event.into_notification()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn default_socket_resolution_order() {
        assert_eq!(
            socket_path_from(
                Some(OsStr::new("/custom/a.sock")),
                Some(OsStr::new("/run/user/1000")),
                Some(1000),
                Path::new("/tmp")
            ),
            PathBuf::from("/custom/a.sock")
        );
        assert_eq!(
            socket_path_from(
                None,
                Some(OsStr::new("/run/user/1000")),
                Some(1000),
                Path::new("/tmp")
            ),
            PathBuf::from("/run/user/1000/aquawm/config.sock")
        );
        assert_eq!(
            socket_path_from(None, None, Some(1000), Path::new("/tmp")),
            PathBuf::from("/tmp/aquawm-1000/config.sock")
        );
        assert_eq!(
            socket_path_from(None, Some(OsStr::new("")), None, Path::new("/tmp")),
            PathBuf::from("/tmp/aquawm-user/config.sock")
        );
    }

    #[test]
    fn prepare_refuses_non_socket_file() {
        let dir = std::env::temp_dir().join(format!("aquawm-rs-socktest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.sock");
        fs::write(&file, b"keep me").unwrap();
        let err = prepare_socket_path(&file).unwrap_err();
        assert!(matches!(err, ServiceError::NotSocket(_)));
        assert_eq!(fs::read(&file).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(&dir);
    }
}

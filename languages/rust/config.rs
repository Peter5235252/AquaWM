//! AquaWM config program in Rust (std only, direct JSON-RPC Unix socket).
//! Build/run via ./languages/rust/config (it rebuilds when this file changes);
//! edit and save this file for an immediate hot reload.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

const CONFIG: &str = concat!(
    r##"{"gaps":8,"mfact":0.6,"nmaster":1,"workspaces":4,"##,
    r##""layout":"dwindle","split_ratio":0.5,"terminal":"kitty","##,
    r##""decorations":{"corner_radius":10,"border_width":2,"##,
    r##""active_border":"#4ea1ff","inactive_border":"#3a3a44","##,
    r##""shadow":{"enabled":true,"size":18,"opacity":0.35,"all_windows":false}},"##,
    r##""animations":{"enabled":true,"duration_ms":180,"curve":"ease-out","##,
    r##""window_close":true,"border_transition":true},"##,
    r##""effects":{"window_opacity":1.0,"inactive_opacity":1.0}}"##
);

fn socket_path() -> String {
    if let Ok(path) = env::var("AQUAWM_CONFIG_SOCKET") {
        if !path.is_empty() {
            return path;
        }
    }
    if let Ok(runtime) = env::var("XDG_RUNTIME_DIR") {
        if !runtime.is_empty() {
            return format!("{runtime}/aquawm/config.sock");
        }
    }
    let uid = std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(0);
    format!("/tmp/aquawm-{uid}/config.sock")
}

fn main() -> ExitCode {
    let path = socket_path();
    let mut stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("config: cannot connect to {path}: {error}");
            return ExitCode::from(1);
        }
    };

    let request = format!(
        concat!(
            r##"{{"jsonrpc":"2.0","id":1,"method":"apply_config","##,
            r##""params":{{"schema_version":1,"revision":1,"config":{}}}}}"##
        ),
        CONFIG
    );
    if let Err(error) = writeln!(stream, "{request}") {
        eprintln!("config: write failed: {error}");
        return ExitCode::from(1);
    }

    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        if !line.contains("\"id\":1") {
            continue;
        }
        if line.contains("\"error\":{") {
            eprintln!("config rejected: {line}");
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }
    eprintln!("config: connection closed without response");
    ExitCode::from(1)
}

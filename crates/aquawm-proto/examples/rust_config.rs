//! Minimal Rust config program using only `std` + `aquawm-proto`.
//!
//! Run against a running service:
//!   cargo run -p aquawm-proto --example rust_config -- /path/to/config.sock

use aquawm_proto::{
    ApplyConfigParams, ApplyConfigResult, Id, Incoming, PROTOCOL_VERSION, Request, method,
    parse_incoming, read_message, write_message,
};
use serde_json::json;
use std::io::BufReader;
use std::os::unix::net::UnixStream;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let socket = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("AQUAWM_CONFIG_SOCKET").ok())
        .expect("usage: rust_config <socket-path> (or set AQUAWM_CONFIG_SOCKET)");
    let stream = UnixStream::connect(&socket)?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);

    let config = serde_json::from_value(json!({
        "gaps": 8,
        "mfact": 0.6,
        "layout": "dwindle",
        "workspaces": 4,
        "decorations": {"corner_radius": 10, "border_width": 2},
        "animations": {"enabled": true, "duration_ms": 180, "curve": "ease-out"},
    }))?;
    let params = ApplyConfigParams {
        schema_version: PROTOCOL_VERSION,
        revision: 1,
        config,
    };
    let request = Request::new(Id::from(1), method::APPLY_CONFIG).with_params(params)?;
    write_message(&mut writer, &request)?;

    while let Some(value) = read_message(&mut reader)? {
        if let Incoming::Response(resp) = parse_incoming(value)? {
            if let Some(error) = resp.error {
                return Err(
                    format!("apply_config failed: {} ({:?})", error.message, error.data).into(),
                );
            }
            if let Some(result) = resp.result {
                let result: ApplyConfigResult = serde_json::from_value(result)?;
                println!("applied revision {}", result.revision);
            }
            break;
        }
    }
    Ok(())
}

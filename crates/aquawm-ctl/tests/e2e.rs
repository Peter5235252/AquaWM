//! End-to-end CLI test: headless `aquawm-configd` + `aquawm-ctl`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn wait_for(mut cond: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    cond()
}

fn run_ctl(socket: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_aquawm-ctl"))
        .arg("--socket")
        .arg(socket)
        .args(args)
        .output()
        .expect("run aquawm-ctl")
}

#[test]
fn ctl_can_state_apply_action_and_quit_configd() {
    let dir = std::env::temp_dir().join(format!(
        "aquawm-rs-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let socket: PathBuf = dir.join("config.sock");

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_aquawm-configd"))
        .arg("--socket")
        .arg(&socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aquawm-configd");

    assert!(
        wait_for(|| socket.exists(), Duration::from_secs(3)),
        "daemon did not create the socket"
    );

    // Initial state uses built-in defaults.
    let out = run_ctl(&socket, &["state"]);
    assert!(out.status.success(), "state failed: {out:?}");
    let state: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(state["workspaces"], 4);
    assert_eq!(state["layout"], "master");

    // Apply a config file (raw config object form).
    let cfg_path = dir.join("config.json");
    std::fs::write(
        &cfg_path,
        r#"{
            "gaps": 8,
            "layout": "grid",
            "workspaces": 3,
            "bindings": []
        }"#,
    )
    .unwrap();
    let out = run_ctl(&socket, &["apply", cfg_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "apply failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let applied: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(applied["revision"].as_u64().is_some());

    let out = run_ctl(&socket, &["state"]);
    assert!(out.status.success());
    let state: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(state["workspaces"], 3);
    assert_eq!(state["layout"], "grid");

    // Invalid config is rejected and leaves state untouched.
    let bad_path = dir.join("bad.json");
    std::fs::write(
        &bad_path,
        r#"{"bindings":[{"mods":"Alt","key":"not-a-real-key-xyz","action":"close"}]}"#,
    )
    .unwrap();
    let out = run_ctl(&socket, &["apply", bad_path.to_str().unwrap()]);
    assert!(!out.status.success(), "invalid config should fail");

    // Actions run through run_action and emit state changes.
    let out = run_ctl(&socket, &["action", "cycle-layout"]);
    assert!(out.status.success());
    let out = run_ctl(&socket, &["state"]);
    assert!(out.status.success());
    let state: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(state["layout"], "monocle");

    let out = run_ctl(&socket, &["action", "workspace", "2"]);
    assert!(out.status.success());
    let out = run_ctl(&socket, &["state"]);
    assert!(out.status.success());
    let state: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(state["active_workspace"], 1);

    // Quit terminates the daemon.
    let out = run_ctl(&socket, &["quit"]);
    assert!(out.status.success());
    assert!(wait_for(
        || matches!(daemon.try_wait(), Ok(Some(_))),
        Duration::from_secs(3)
    ));
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_program_in_python_can_apply_config() {
    if Command::new("python3")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
    {
        eprintln!("python3 not available; skipping Python config client test");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "aquawm-rs-e2e-py-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("config.sock");
    let script = dir.join("config.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, os, socket, sys
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ["AQUAWM_CONFIG_SOCKET"])
f = s.makefile("rwb", buffering=0)
msg = {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "apply_config",
    "params": {
        "schema_version": 1,
        "revision": 7,
        "config": {"gaps": 13, "layout": "dwindle", "workspaces": 5},
    },
}
f.write((json.dumps(msg) + "\n").encode())
resp = json.loads(f.readline())
if "result" not in resp:
    print(json.dumps(resp), file=sys.stderr)
    sys.exit(1)
sys.exit(0)
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_aquawm-configd"))
        .arg("--socket")
        .arg(&socket)
        .arg("--config-prog")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aquawm-configd");

    assert!(wait_for(|| socket.exists(), Duration::from_secs(3)));
    // Wait until the config program's snapshot has been applied.
    let mut applied = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !applied {
        let out = run_ctl(&socket, &["state"]);
        if out.status.success()
            && let Ok(state) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            && state["workspaces"] == 5
            && state["layout"] == "dwindle"
        {
            applied = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(applied, "python config program did not apply its config");

    let _ = run_ctl(&socket, &["quit"]);
    assert!(wait_for(
        || matches!(daemon.try_wait(), Ok(Some(_))),
        Duration::from_secs(3)
    ));
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

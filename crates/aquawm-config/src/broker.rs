//! Background broker: Unix socket server, client threads, config program
//! lifecycle, watched-file debounce, and reload/restart logic.

use crate::{ConfigProgram, ServiceError, prepare_socket_path};
use aquawm_proto::{
    ENV_CONFIG_SOCKET, ENV_PROTOCOL_VERSION, Event, Id, Incoming, Notification, PROTOCOL_VERSION,
    Response, RpcError, error_codes,
};
use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Identifier assigned to each connected client.
pub type ClientId = u64;

/// Why a reload was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadSource {
    Manual,
    FileChanged,
}

/// Events delivered from the broker thread to the main loop.
#[derive(Debug, Clone)]
pub enum ServiceEvent {
    /// A complete JSON-RPC message arrived from a client.
    Message {
        client: ClientId,
        message: Incoming,
    },
    ClientConnected {
        client: ClientId,
    },
    ClientDisconnected {
        client: ClientId,
    },
    ConfigProgramSpawned {
        pid: u32,
    },
    ConfigProgramExited {
        code: Option<i32>,
        success: bool,
    },
    ConfigProgramSpawnFailed {
        message: String,
    },
    ReloadRequested {
        source: ReloadSource,
    },
    WatchError {
        message: String,
    },
}

/// Options for starting the configuration service.
#[derive(Debug, Clone)]
pub struct ServiceOptions {
    pub socket_path: PathBuf,
    pub config_program: Option<ConfigProgram>,
    pub debounce_ms: u64,
    /// Serve the socket immediately but wait to spawn the config program
    /// until [`ServiceHandle::start_config_program`] is called (used to pass
    /// XWayland's `DISPLAY` once it is known).
    pub defer_config_program: bool,
}

/// Cloneable handle used by the compositor main loop to talk to the broker.
#[derive(Debug, Clone)]
pub struct ServiceHandle {
    tx: Sender<HandleCommand>,
    socket_path: PathBuf,
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl ServiceHandle {
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send a JSON-RPC response to one client.
    pub fn respond(&self, client: ClientId, response: Response) -> bool {
        self.tx
            .send(HandleCommand::Respond { client, response })
            .is_ok()
    }

    /// Broadcast a JSON-RPC notification to every connected client.
    pub fn notify(&self, notification: Notification) -> bool {
        self.tx.send(HandleCommand::Notify(notification)).is_ok()
    }

    /// Broadcast a typed compositor event as an `event` notification.
    pub fn notify_event(&self, event: Event) -> bool {
        match event.into_notification() {
            Ok(notification) => self.notify(notification),
            Err(_) => false,
        }
    }

    /// Ask for a config reload: broadcasts `reload_requested`, notifies the
    /// main loop, and respawns an exited one-shot config program.
    pub fn request_reload(&self, source: ReloadSource) -> bool {
        self.tx.send(HandleCommand::RequestReload(source)).is_ok()
    }

    /// Kill the current config program (if any) and spawn a fresh one.
    pub fn restart_config_program(&self) -> bool {
        self.tx.send(HandleCommand::RestartProgram).is_ok()
    }

    /// Spawn the config program if it was deferred, adding the given
    /// environment variables (e.g. XWayland's `DISPLAY`) first. No-op when
    /// the program was not deferred or has already been started.
    pub fn start_config_program(&self, env: &[(String, String)]) -> bool {
        self.tx
            .send(HandleCommand::StartConfigProgram { env: env.to_vec() })
            .is_ok()
    }

    /// Stop the broker, flush/close clients, kill the child, remove the
    /// socket. Blocks briefly until the broker thread has finished cleanup.
    pub fn stop(&self) -> bool {
        let sent = self.tx.send(HandleCommand::Stop).is_ok();
        let (lock, cv) = &*self.done;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = cv.wait_timeout_while(guard, Duration::from_secs(5), |done| !*done);
        sent
    }
}

pub(crate) fn start_service(
    options: ServiceOptions,
    on_event: impl Fn(ServiceEvent) + Send + 'static,
) -> Result<ServiceHandle, ServiceError> {
    prepare_socket_path(&options.socket_path)?;
    let listener = UnixListener::bind(&options.socket_path)?;
    fs::set_permissions(&options.socket_path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let (input_tx, input_rx) = mpsc::channel::<BrokerInput>();
    let (handle_tx, handle_rx) = mpsc::channel::<HandleCommand>();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let done = Arc::new((Mutex::new(false), Condvar::new()));

    let broker = Broker {
        options: options.clone(),
        socket_path: options.socket_path.clone(),
        callback: Box::new(on_event),
        clients: HashMap::new(),
        next_client_id: 1,
        child: None,
        _watcher: None,
        basename: None,
        watch_root: PathBuf::new(),
        reload_deadline: None,
        deferred_spawn: None,
        backoff_until: None,
        quick_exits: 0,
        last_spawn: None,
        program_started: false,
        stop_flag: stop_flag.clone(),
        input_tx: input_tx.clone(),
        done: done.clone(),
    };

    let broker_thread = thread::Builder::new()
        .name("aquawm-config-broker".into())
        .spawn(move || broker.run(input_rx, handle_rx))
        .map_err(|e| ServiceError::ThreadStart(e.to_string()))?;
    let _ = broker_thread;

    let accept_tx = input_tx;
    let accept_stop = stop_flag.clone();
    let socket_path = options.socket_path.clone();
    if let Err(e) = thread::Builder::new()
        .name("aquawm-config-accept".into())
        .spawn(move || {
            while !accept_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if accept_tx.send(BrokerInput::NewClient(stream)).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
        })
    {
        stop_flag.store(true, Ordering::Relaxed);
        let _ = handle_tx.send(HandleCommand::Stop);
        let _ = fs::remove_file(&socket_path);
        return Err(ServiceError::ThreadStart(e.to_string()));
    }

    Ok(ServiceHandle {
        tx: handle_tx,
        socket_path: options.socket_path,
        done,
    })
}

impl ServiceOptions {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            config_program: None,
            debounce_ms: aquawm_core::configwatch::CONFIG_RELOAD_DEBOUNCE_MS,
            defer_config_program: false,
        }
    }

    pub fn with_config_program(mut self, program: ConfigProgram) -> Self {
        self.config_program = Some(program);
        self
    }

    pub fn with_debounce_ms(mut self, debounce_ms: u64) -> Self {
        self.debounce_ms = debounce_ms;
        self
    }

    pub fn with_deferred_config_program(mut self, defer: bool) -> Self {
        self.defer_config_program = defer;
        self
    }

    /// Start the configuration service with this options set.
    pub fn start(
        self,
        on_event: impl Fn(ServiceEvent) + Send + 'static,
    ) -> Result<ServiceHandle, ServiceError> {
        start_service(self, on_event)
    }
}

enum Outbound {
    Text(String),
    Close,
}

enum HandleCommand {
    Respond {
        client: ClientId,
        response: Response,
    },
    Notify(Notification),
    RequestReload(ReloadSource),
    RestartProgram,
    StartConfigProgram {
        env: Vec<(String, String)>,
    },
    Stop,
}

enum BrokerInput {
    NewClient(UnixStream),
    ClientMessage { client: ClientId, value: Value },
    ClientClosed(ClientId),
    Watch(notify::Event),
}

struct Broker {
    options: ServiceOptions,
    socket_path: PathBuf,
    callback: Box<dyn Fn(ServiceEvent) + Send>,
    clients: HashMap<ClientId, ClientEntry>,
    next_client_id: ClientId,
    child: Option<Child>,
    _watcher: Option<RecommendedWatcher>,
    basename: Option<OsString>,
    watch_root: PathBuf,
    reload_deadline: Option<Instant>,
    deferred_spawn: Option<Instant>,
    backoff_until: Option<Instant>,
    quick_exits: u32,
    last_spawn: Option<Instant>,
    program_started: bool,
    stop_flag: Arc<AtomicBool>,
    input_tx: Sender<BrokerInput>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

struct ClientEntry {
    tx: Sender<Outbound>,
    writer: Option<thread::JoinHandle<()>>,
}

impl Broker {
    fn emit(&self, event: ServiceEvent) {
        (self.callback)(event);
    }

    fn run(mut self, rx: Receiver<BrokerInput>, handle_rx: Receiver<HandleCommand>) {
        if self.options.config_program.is_some() {
            self.setup_watcher();
            if !self.options.defer_config_program {
                self.start_program(&[]);
            }
        }

        loop {
            let timeout = self.next_timeout();
            let input = match rx.recv_timeout(timeout) {
                Ok(input) => Some(input),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            // Handle queued commands before/after broker inputs; the handle
            // channel is drained non-blockingly on every wake-up.
            let mut stop = false;
            while let Ok(cmd) = handle_rx.try_recv() {
                if self.on_handle(cmd) {
                    stop = true;
                }
            }
            if let Some(input) = input {
                match input {
                    BrokerInput::NewClient(stream) => self.add_client(stream),
                    BrokerInput::ClientMessage { client, value } => {
                        self.on_client_message(client, value)
                    }
                    BrokerInput::ClientClosed(client) => self.remove_client(client),
                    BrokerInput::Watch(event) => self.on_watch(event),
                }
            }
            if stop {
                break;
            }
            self.check_child();
            self.check_deadlines();
        }
        self.cleanup();
    }

    fn next_timeout(&self) -> Duration {
        let now = Instant::now();
        let mut wait = Duration::from_millis(100);
        for deadline in [self.reload_deadline, self.deferred_spawn]
            .into_iter()
            .flatten()
        {
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        wait.max(Duration::from_millis(1))
    }

    fn setup_watcher(&mut self) {
        let Some(program) = self.options.config_program.as_ref() else {
            return;
        };
        let path = program.program.clone();
        // Follow a symlinked config program so its real source directory is
        // watched (e.g. ~/.config/aquawm/config -> repo/languages/.../config).
        let watched_path = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        self.basename = watched_path.file_name().map(|s| s.to_os_string());
        let watch_dir = match watched_path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        self.watch_root = watch_dir.clone();
        let tx = self.input_tx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                let _ = tx.send(BrokerInput::Watch(event));
            }
        });
        match watcher {
            Ok(mut watcher) => match watcher.watch(&watch_dir, RecursiveMode::Recursive) {
                Ok(()) => self._watcher = Some(watcher),
                Err(e) => self.emit(ServiceEvent::WatchError {
                    message: format!(
                        "cannot watch {} for reload-on-save: {e}",
                        watch_dir.display()
                    ),
                }),
            },
            Err(e) => self.emit(ServiceEvent::WatchError {
                message: format!("inotify watcher unavailable: {e}"),
            }),
        }
    }

    fn spawn_program(&mut self) {
        if self.options.config_program.is_none() || self.child.is_some() {
            return;
        }
        let now = Instant::now();
        if let Some(until) = self.backoff_until
            && now < until
        {
            self.deferred_spawn = Some(until);
            return;
        }
        self.deferred_spawn = None;
        let Some(program) = self.options.config_program.clone() else {
            return;
        };
        let mut cmd = Command::new(&program.program);
        cmd.args(&program.args)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env(ENV_CONFIG_SOCKET, &self.socket_path)
            .env(ENV_PROTOCOL_VERSION, PROTOCOL_VERSION.to_string())
            .envs(&program.env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        cmd.process_group(0);
        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                self.child = Some(child);
                self.last_spawn = Some(now);
                self.backoff_until = None;
                self.emit(ServiceEvent::ConfigProgramSpawned { pid });
            }
            Err(e) => {
                self.emit(ServiceEvent::ConfigProgramSpawnFailed {
                    message: format!("cannot spawn {}: {e}", program.program.display()),
                });
            }
        }
    }

    fn check_child(&mut self) {
        let status = match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => Some(Ok(status)),
                Ok(None) => None,
                Err(e) => Some(Err(e)),
            },
            None => None,
        };
        let Some(status) = status else {
            return;
        };
        self.child = None;
        let quick = self
            .last_spawn
            .map(|t| t.elapsed() < Duration::from_secs(2))
            .unwrap_or(false);
        match status {
            Ok(status) => {
                // A successful one-shot config program exits quickly by
                // design; that must not throttle the next hot reload. Only
                // failing crash loops get exponential backoff.
                if !status.success() && quick {
                    self.quick_exits = (self.quick_exits + 1).min(6);
                    let delay_ms = (500u64 << (self.quick_exits - 1)).min(8000);
                    self.backoff_until = Some(Instant::now() + Duration::from_millis(delay_ms));
                } else {
                    self.quick_exits = 0;
                    self.backoff_until = None;
                }
                self.emit(ServiceEvent::ConfigProgramExited {
                    code: status.code(),
                    success: status.success(),
                });
            }
            Err(_) => {
                self.emit(ServiceEvent::ConfigProgramExited {
                    code: None,
                    success: false,
                });
            }
        }
    }

    fn check_deadlines(&mut self) {
        let now = Instant::now();
        if let Some(deadline) = self.reload_deadline
            && now >= deadline
        {
            self.reload_deadline = None;
            self.trigger_reload(ReloadSource::FileChanged);
        }
        if let Some(deadline) = self.deferred_spawn
            && now >= deadline
        {
            self.deferred_spawn = None;
            self.spawn_program();
        }
    }

    fn trigger_reload(&mut self, source: ReloadSource) {
        let notification = Event::ReloadRequested.into_notification();
        if let Ok(notification) = notification
            && let Ok(text) = serde_json::to_string(&notification)
        {
            self.broadcast(&text);
        }
        self.emit(ServiceEvent::ReloadRequested { source });
        if source == ReloadSource::FileChanged {
            // Re-spawn on source/executable changes even for long-running
            // programs so edits in any language take effect immediately.
            if self.options.config_program.is_some() && self.program_started {
                if self.child.is_some() {
                    self.restart_program();
                } else {
                    // A fresh source edit is an explicit retry: clear any
                    // compile/script failure backoff so the fix applies now.
                    self.backoff_until = None;
                    self.deferred_spawn = None;
                    self.quick_exits = 0;
                    self.spawn_program();
                }
            }
        } else if self.options.config_program.is_some()
            && self.child.is_none()
            && self.program_started
        {
            self.spawn_program();
        }
    }

    fn start_program(&mut self, env: &[(String, String)]) {
        if self.program_started || self.options.config_program.is_none() {
            return;
        }
        self.program_started = true;
        if let Some(program) = self.options.config_program.as_mut() {
            for (key, value) in env {
                program.env.insert(key.clone(), value.clone());
            }
        }
        self.spawn_program();
    }

    fn restart_program(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.reload_deadline = None;
        self.deferred_spawn = None;
        self.backoff_until = None;
        self.quick_exits = 0;
        self.last_spawn = None;
        if self.options.config_program.is_some() {
            self.program_started = true;
            self.spawn_program();
        }
    }

    fn on_watch(&mut self, event: notify::Event) {
        let is_save = matches!(
            event.kind,
            EventKind::Create(CreateKind::File)
                | EventKind::Modify(ModifyKind::Name(_))
                | EventKind::Access(AccessKind::Close(AccessMode::Write))
        );
        if !is_save {
            return;
        }
        let relevant = event.paths.iter().any(|path| {
            if path.is_dir() {
                return false;
            }
            aquawm_core::configwatch::path_is_relevant(
                path,
                &self.watch_root,
                self.basename.as_deref(),
            )
        });
        if relevant {
            self.reload_deadline =
                Some(Instant::now() + Duration::from_millis(self.options.debounce_ms.max(1)));
        }
    }

    fn on_handle(&mut self, cmd: HandleCommand) -> bool {
        match cmd {
            HandleCommand::Respond { client, response } => {
                if let Ok(text) = serde_json::to_string(&response) {
                    self.send_to_client(client, &text);
                }
            }
            HandleCommand::Notify(notification) => {
                if let Ok(text) = serde_json::to_string(&notification) {
                    self.broadcast(&text);
                }
            }
            HandleCommand::RequestReload(source) => self.trigger_reload(source),
            HandleCommand::RestartProgram => self.restart_program(),
            HandleCommand::StartConfigProgram { env } => self.start_program(&env),
            HandleCommand::Stop => return true,
        }
        false
    }

    fn add_client(&mut self, mut stream: UnixStream) {
        let client = self.next_client_id;
        self.next_client_id += 1;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let reader_stream = match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        };
        let (out_tx, out_rx) = mpsc::channel::<Outbound>();

        let writer = thread::Builder::new()
            .name(format!("aquawm-client-{client}-write"))
            .spawn(move || {
                for out in out_rx {
                    match out {
                        Outbound::Text(text) => {
                            let ok = stream
                                .write_all(text.as_bytes())
                                .and_then(|_| stream.write_all(b"\n"))
                                .and_then(|_| stream.flush())
                                .is_ok();
                            if !ok {
                                let _ = stream.shutdown(Shutdown::Both);
                                break;
                            }
                        }
                        Outbound::Close => {
                            let _ = stream.shutdown(Shutdown::Both);
                            break;
                        }
                    }
                }
                let _ = stream.shutdown(Shutdown::Both);
            });
        let writer = match writer {
            Ok(handle) => handle,
            Err(_) => return,
        };
        self.clients.insert(
            client,
            ClientEntry {
                tx: out_tx,
                writer: Some(writer),
            },
        );

        let tx = self.input_tx.clone();
        let reader = thread::Builder::new()
            .name(format!("aquawm-client-{client}-read"))
            .spawn(move || {
                let mut reader = BufReader::new(reader_stream);
                loop {
                    match aquawm_proto::read_message(&mut reader) {
                        Ok(Some(value)) => {
                            if tx
                                .send(BrokerInput::ClientMessage { client, value })
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
                let _ = tx.send(BrokerInput::ClientClosed(client));
            });
        if reader.is_err() {
            self.clients.remove(&client);
            return;
        }

        self.emit(ServiceEvent::ClientConnected { client });
    }

    fn remove_client(&mut self, client: ClientId) {
        if self.clients.remove(&client).is_some() {
            self.emit(ServiceEvent::ClientDisconnected { client });
        }
    }

    fn on_client_message(&mut self, client: ClientId, value: Value) {
        match aquawm_proto::parse_incoming(value.clone()) {
            Ok(message) => self.emit(ServiceEvent::Message { client, message }),
            Err(e) => {
                if let Some(id_value) = value.get("id").cloned()
                    && let Ok(id) = serde_json::from_value::<Id>(id_value)
                {
                    let response = Response::error(
                        id,
                        RpcError::new(error_codes::INVALID_REQUEST, e.to_string()),
                    );
                    if let Ok(text) = serde_json::to_string(&response) {
                        self.send_to_client(client, &text);
                    }
                }
            }
        }
    }

    fn send_to_client(&mut self, client: ClientId, text: &str) {
        let failed = match self.clients.get(&client) {
            Some(entry) => entry.tx.send(Outbound::Text(text.to_string())).is_err(),
            None => false,
        };
        if failed {
            self.remove_client(client);
        }
    }

    fn broadcast(&mut self, text: &str) {
        let mut failed = Vec::new();
        for (&client, entry) in &self.clients {
            if entry.tx.send(Outbound::Text(text.to_string())).is_err() {
                failed.push(client);
            }
        }
        for client in failed {
            self.remove_client(client);
        }
    }

    fn cleanup(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let drained: Vec<ClientEntry> = self.clients.drain().map(|(_, e)| e).collect();
        for entry in &drained {
            let _ = entry.tx.send(Outbound::Close);
        }
        // Join writer threads so queued responses/notifications are flushed
        // before the process exits or the socket disappears.
        for mut entry in drained {
            if let Some(handle) = entry.writer.take() {
                let _ = handle.join();
            }
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self._watcher = None;
        let _ = fs::remove_file(&self.socket_path);
        let (lock, cv) = &*self.done;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, ServiceOptions};
    use aquawm_core::tiling::Layout;
    use aquawm_proto::{ApplyConfigParams, ApplyConfigResult, Request, StateSnapshot, method};
    use serde_json::json;
    use std::sync::mpsc as std_mpsc;

    fn temp_socket(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aquawm-rs-service-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("config.sock")
    }

    fn wait_until(mut cond: impl FnMut() -> bool, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    #[test]
    fn request_response_and_event_broadcast() {
        let socket = temp_socket("request");
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket);
        let handle = opts
            .start(move |event| {
                if let ServiceEvent::Message { client, message } = event {
                    let _ = ev_tx.send(TestMsg::Incoming { client, message });
                }
            })
            .unwrap();

        let mut client = Client::connect(&socket).unwrap();
        // get_state request is bridged to the callback; respond from here.
        let req = Request::new(Id::from(1), method::GET_STATE);
        client
            .send_raw(&serde_json::to_value(&req).unwrap())
            .unwrap();
        let msg = ev_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        match msg {
            TestMsg::Incoming {
                client: c,
                message: Incoming::Request(req),
            } => {
                assert_eq!(req.method, method::GET_STATE);
                let snap = StateSnapshot {
                    outputs: vec![],
                    windows: vec![],
                    active_workspace: 0,
                    workspaces: 4,
                    layout: Layout::Master,
                    focused_window: None,
                    x11_display: None,
                };
                assert!(handle.respond(c, Response::success(req.id, snap).unwrap()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let resp = client.read_raw().unwrap().unwrap();
        let snap: StateSnapshot = serde_json::from_value(resp["result"].clone()).unwrap();
        assert_eq!(snap.workspaces, 4);

        // Event broadcast reaches connected clients.
        assert!(handle.notify_event(Event::LayoutChanged {
            layout: Layout::Grid,
        }));
        let raw = client.read_raw().unwrap().unwrap();
        assert_eq!(raw["method"], method::EVENT);
        assert_eq!(raw["params"]["type"], "layout_changed");

        // apply_config is bridged to the callback; validation happens in the
        // callback, then the response is sent back.
        let req = Request::new(Id::from(5), method::APPLY_CONFIG)
            .with_params(ApplyConfigParams {
                schema_version: PROTOCOL_VERSION,
                revision: 9,
                config: serde_json::from_value(json!({"gaps": 8})).unwrap(),
            })
            .unwrap();
        client
            .send_raw(&serde_json::to_value(&req).unwrap())
            .unwrap();
        let msg = ev_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        match msg {
            TestMsg::Incoming {
                client: c,
                message: Incoming::Request(req),
            } => {
                let params: ApplyConfigParams =
                    serde_json::from_value(req.params.unwrap()).unwrap();
                let cfg = params.config.validate().unwrap();
                assert_eq!(cfg.gaps, 8);
                let result = ApplyConfigResult {
                    revision: params.revision,
                    warnings: vec![],
                };
                assert!(handle.respond(c, Response::success(req.id, result).unwrap()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let resp = client.read_raw().unwrap().unwrap();
        assert_eq!(resp["result"]["revision"], 9);

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[derive(Debug)]
    enum TestMsg {
        Incoming { client: ClientId, message: Incoming },
    }

    #[test]
    fn config_program_spawns_once_and_reload_respawns() {
        let socket = temp_socket("program");
        let dir = socket.parent().unwrap().to_path_buf();
        let marker = dir.join("spawned.txt");
        let script = dir.join("config-prog.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho x >> {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket).with_config_program(ConfigProgram::new(&script));
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        // Wait until spawned + exited.
        let mut spawned = 0;
        let mut exited = 0;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && (spawned == 0 || exited == 0) {
            if let Ok(ev) = ev_rx.recv_timeout(Duration::from_millis(100)) {
                match ev {
                    ServiceEvent::ConfigProgramSpawned { .. } => spawned += 1,
                    ServiceEvent::ConfigProgramExited { .. } => exited += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(spawned, 1);
        assert_eq!(exited, 1);
        // One-shot programs exit and stay exited until explicitly reloaded.
        thread::sleep(Duration::from_millis(250));
        assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 1);

        // Manual reload respawns the exited one-shot program.
        handle.request_reload(ReloadSource::Manual);
        assert!(wait_until(
            || fs::read_to_string(&marker)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false),
            Duration::from_secs(3)
        ));

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn watching_config_file_triggers_debounced_reload() {
        let socket = temp_socket("watch");
        let dir = socket.parent().unwrap().to_path_buf();
        let marker = dir.join("spawned.txt");
        let script = dir.join("config-prog.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho x >> {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&script))
            .with_debounce_ms(80);
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        assert!(wait_until(
            || fs::read_to_string(&marker).is_ok(),
            Duration::from_secs(3)
        ));
        // Let the first program exit and settle.
        thread::sleep(Duration::from_millis(250));

        // Save the config script again; the watcher should debounce and
        // trigger a reload, respawning the one-shot program.
        let content = fs::read_to_string(&script).unwrap();
        fs::write(&script, format!("{content}# touch\n")).unwrap();

        let mut reload_seen = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !reload_seen {
            if let Ok(ev) = ev_rx.recv_timeout(Duration::from_millis(100)) {
                if matches!(
                    ev,
                    ServiceEvent::ReloadRequested {
                        source: ReloadSource::FileChanged
                    }
                ) {
                    reload_seen = true;
                }
            }
        }
        assert!(reload_seen, "expected file-change reload event");
        assert!(wait_until(
            || fs::read_to_string(&marker)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false),
            Duration::from_secs(3)
        ));

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn quick_exit_restarts_are_throttled() {
        let socket = temp_socket("throttle");
        let dir = socket.parent().unwrap().to_path_buf();
        let marker = dir.join("spawned.txt");
        let script = dir.join("config-prog.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho x >> {}\nexit 1\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&script))
            .with_debounce_ms(50);
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        // Wait for the first quick exit to arm the backoff.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while Instant::now() < deadline && !exited {
            if let Ok(ServiceEvent::ConfigProgramExited { .. }) =
                ev_rx.recv_timeout(Duration::from_millis(50))
            {
                exited = true;
            }
        }
        assert!(exited);

        // Immediate reload requests must not spin up a crash loop.
        for _ in 0..5 {
            handle.request_reload(ReloadSource::Manual);
        }
        thread::sleep(Duration::from_millis(150));
        assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 1);

        // After the backoff window the deferred spawn happens exactly once.
        assert!(wait_until(
            || fs::read_to_string(&marker)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false),
            Duration::from_secs(3)
        ));
        thread::sleep(Duration::from_millis(150));
        assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 2);

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn deferred_program_starts_with_injected_env() {
        let socket = temp_socket("deferred");
        let dir = socket.parent().unwrap().to_path_buf();
        let marker = dir.join("display.txt");
        let script = dir.join("config-prog.sh");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$DISPLAY\" > {}\nexit 0\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&script))
            .with_deferred_config_program(true);
        let handle = opts.start(|_| {}).unwrap();
        assert!(wait_until(|| socket.exists(), Duration::from_secs(2)));
        thread::sleep(Duration::from_millis(200));
        assert!(
            !marker.exists(),
            "deferred config program must not start before start_config_program"
        );

        assert!(handle.start_config_program(&[("DISPLAY".into(), ":42".into())]));
        assert!(wait_until(|| marker.exists(), Duration::from_secs(3)));
        assert_eq!(fs::read_to_string(&marker).unwrap().trim(), ":42");

        // Calling start again is a no-op and does not respawn.
        assert!(handle.start_config_program(&[("DISPLAY".into(), ":99".into())]));
        thread::sleep(Duration::from_millis(150));
        assert_eq!(fs::read_to_string(&marker).unwrap().trim(), ":42");

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn editing_sibling_source_reloads_instantly() {
        let socket = temp_socket("source-watch");
        let dir = socket.parent().unwrap().to_path_buf();
        let marker = dir.join("spawned.txt");
        let script = dir.join("config");
        let source = dir.join("config.rs");
        fs::write(
            &script,
            format!("#!/bin/sh\necho x >> {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::write(&source, "fn main() {}\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&script))
            .with_debounce_ms(aquawm_core::configwatch::CONFIG_RELOAD_DEBOUNCE_MS);
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        assert!(wait_until(
            || fs::read_to_string(&marker).is_ok(),
            Duration::from_secs(3)
        ));
        // Successful one-shot exit must not arm crash backoff.
        thread::sleep(Duration::from_millis(120));
        fs::write(&source, "fn main() { /* edited */ }\n").unwrap();

        let mut reload_seen = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !reload_seen {
            if let Ok(ev) = ev_rx.recv_timeout(Duration::from_millis(100)) {
                if matches!(
                    ev,
                    ServiceEvent::ReloadRequested {
                        source: ReloadSource::FileChanged
                    }
                ) {
                    reload_seen = true;
                }
            }
        }
        assert!(reload_seen, "expected source-file reload event");
        assert!(
            wait_until(
                || fs::read_to_string(&marker)
                    .map(|s| s.lines().count() >= 2)
                    .unwrap_or(false),
                Duration::from_millis(500)
            ),
            "successful one-shot program should respawn immediately"
        );

        // Noise files are ignored and do not trigger another reload.
        thread::sleep(Duration::from_millis(150));
        fs::write(dir.join("notes.txt"), "ignore me\n").unwrap();
        thread::sleep(Duration::from_millis(150));
        assert_eq!(fs::read_to_string(&marker).unwrap().lines().count(), 2);

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn symlinked_program_watches_target_source() {
        use std::os::unix::fs::symlink;

        let socket = temp_socket("symlinkwatch");
        let dir = socket.parent().unwrap().to_path_buf();
        let target_dir = dir.join("real-config");
        fs::create_dir_all(&target_dir).unwrap();
        let marker = dir.join("spawned.txt");
        let target = target_dir.join("config.py");
        let source = target_dir.join("helper.py");
        fs::write(
            &target,
            format!("#!/bin/sh\necho x >> {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::write(&source, "# helper\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.join("config");
        symlink(&target, &link).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&link))
            .with_debounce_ms(10);
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        assert!(wait_until(
            || fs::read_to_string(&marker).is_ok(),
            Duration::from_secs(3)
        ));
        thread::sleep(Duration::from_millis(120));
        fs::write(&source, "# helper edited\n").unwrap();

        let mut reload_seen = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !reload_seen {
            if let Ok(ServiceEvent::ReloadRequested {
                source: ReloadSource::FileChanged,
            }) = ev_rx.recv_timeout(Duration::from_millis(100))
            {
                reload_seen = true;
            }
        }
        assert!(
            reload_seen,
            "editing target source through symlink should reload"
        );
        assert!(wait_until(
            || fs::read_to_string(&marker)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false),
            Duration::from_millis(500)
        ));

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn editing_running_program_restarts_it() {
        let socket = temp_socket("longrestart");
        let dir = socket.parent().unwrap().to_path_buf();
        let script = dir.join("config");
        fs::write(&script, "#!/bin/sh\nwhile true; do sleep 1; done\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket)
            .with_config_program(ConfigProgram::new(&script))
            .with_debounce_ms(10);
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        let mut spawned = 0;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && spawned == 0 {
            if let Ok(ServiceEvent::ConfigProgramSpawned { .. }) =
                ev_rx.recv_timeout(Duration::from_millis(100))
            {
                spawned += 1;
            }
        }
        assert_eq!(spawned, 1);

        // Saving the running config program source/executable restarts it,
        // unlike a manual reload which keeps a live long-running process.
        fs::write(
            &script,
            "#!/bin/sh\nwhile true; do sleep 1; done # edited\n",
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && spawned < 2 {
            if let Ok(ServiceEvent::ConfigProgramSpawned { .. }) =
                ev_rx.recv_timeout(Duration::from_millis(100))
            {
                spawned += 1;
            }
        }
        assert_eq!(
            spawned, 2,
            "file edit should restart a running config program"
        );

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }

    #[test]
    fn long_running_program_receives_reload_notification() {
        let socket = temp_socket("longrun");
        let dir = socket.parent().unwrap().to_path_buf();
        let script = dir.join("config-prog.sh");
        // Shell sleeps, then we send reload; verify the broker does not kill
        // it (no restart) and the program is only spawned once.
        fs::write(&script, "#!/bin/sh\nsleep 5\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let opts = ServiceOptions::new(&socket).with_config_program(ConfigProgram::new(&script));
        let handle = opts
            .start(move |event| {
                let _ = ev_tx.send(event);
            })
            .unwrap();

        // Wait for spawn event.
        let mut saw_spawn = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_spawn {
            if let Ok(ServiceEvent::ConfigProgramSpawned { .. }) =
                ev_rx.recv_timeout(Duration::from_millis(100))
            {
                saw_spawn = true;
            }
        }
        assert!(saw_spawn);

        let mut client = Client::connect(&socket).unwrap();
        // Wait until the broker has accepted and registered the connection
        // before triggering a broadcast.
        let mut connected = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !connected {
            if let Ok(ServiceEvent::ClientConnected { .. }) =
                ev_rx.recv_timeout(Duration::from_millis(100))
            {
                connected = true;
            }
        }
        assert!(connected);
        handle.request_reload(ReloadSource::Manual);
        // Client should receive reload_requested broadcast.
        let val = client.read_raw().unwrap().unwrap();
        assert_eq!(val["params"]["type"], "reload_requested");

        // No second spawn while the long-running child is still alive.
        let mut spawn_events = 0;
        while let Ok(ev) = ev_rx.recv_timeout(Duration::from_millis(150)) {
            if matches!(ev, ServiceEvent::ConfigProgramSpawned { .. }) {
                spawn_events += 1;
            }
        }
        assert_eq!(spawn_events, 0);

        handle.stop();
        assert!(wait_until(|| !socket.exists(), Duration::from_secs(2)));
    }
}

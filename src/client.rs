//! Synchronous `Send + Sync` McRemote client with background reader correlation.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use crate::auth::{
    CredentialKey, CredentialStore, CredentialType, NoopCredentialStore, PairingPrompt, Secret,
};
use crate::block::{BlockSpec, BlockValue};
use crate::error::Error;
use crate::protocol::framing::{LineFramer, encode_json_line};
use crate::protocol::jsonrpc::{
    CorrelateOutcome, JsonRpcNotification, JsonRpcRequest, ResponseCorrelator, ResponsePayload,
    parse_response,
};
use crate::protocol::types::{
    AuthWireParams, BuildSpec, ClientInfo, HelloParams, HelloResult, PairBeginParams,
    PairBeginResult, PairPollParams, PairPollResult, flush_request, get_block_request,
    set_block_notification, set_block_request,
};
use crate::transport::{
    Clock, SystemClock, TcpKeepaliveConfig, TcpTransportConnector, TransportConnector,
    TransportReader, TransportWriter,
};
use crate::version::{PROTOCOL_SEMVER, ProtocolVersion};

type PairingHandler = Arc<dyn Fn(&PairingPrompt) + Send + Sync>;
type LocalFailureHandler = Arc<dyn Fn(u64, &Error) + Send + Sync>;

/// Configuration builder for [`Client::connect`].
#[derive(Clone)]
pub struct ClientConfig {
    /// Target hostname or IP address.
    pub host: String,
    /// Target TCP port.
    pub port: u16,
    /// Protocol SemVer declared in `hello.params.protocol` (defaults to `"24.0.0"`).
    pub protocol_version: ProtocolVersion,
    /// Optional client metadata sent in `hello` and `auth.pairBegin`.
    pub client_info: Option<ClientInfo>,
    /// Optional initial build context sent in `hello.params.build`.
    pub build: Option<BuildSpec>,
    /// Credential lifetime type used when pairing (`Session` by default).
    pub credential_type: CredentialType,
    /// Optional human-readable device label for `auth.pairBegin`.
    pub device: Option<String>,
    /// Pluggable credential store SPI (`NoopCredentialStore` by default).
    pub credential_store: Arc<dyn CredentialStore>,
    /// Callback invoked with the human-facing pairing prompt when `auth_required` occurs.
    pub pairing_handler: Option<PairingHandler>,
    /// Sleep interval between `auth.pairPoll` attempts (defaults to 1 second).
    pub pair_poll_interval: Duration,
    /// TCP keepalive settings for [`TcpTransportConnector`].
    pub keepalive: TcpKeepaliveConfig,
    /// Optional custom transport connector (uses [`TcpTransportConnector`] when `None`).
    pub connector: Option<Arc<dyn TransportConnector>>,
    /// Clock used for pairing TTL tracking and poll sleeps.
    pub clock: Arc<dyn Clock>,
    /// Optional diagnostic callback invoked when pending requests become `CompletionUnknown`.
    pub on_local_failure: Option<LocalFailureHandler>,
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("protocol_version", &self.protocol_version)
            .field("client_info", &self.client_info)
            .field("build", &self.build)
            .field("credential_type", &self.credential_type)
            .field("device", &self.device)
            .field("pair_poll_interval", &self.pair_poll_interval)
            .field("keepalive", &self.keepalive)
            .finish_non_exhaustive()
    }
}

impl ClientConfig {
    /// Creates a [`ClientConfig`] targeting `host:port` with protocol `24.0.0` defaults.
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            protocol_version: PROTOCOL_SEMVER,
            client_info: Some(default_client_info()),
            build: None,
            credential_type: CredentialType::Session,
            device: None,
            credential_store: Arc::new(NoopCredentialStore),
            pairing_handler: None,
            pair_poll_interval: Duration::from_secs(1),
            keepalive: TcpKeepaliveConfig::default(),
            connector: None,
            clock: Arc::new(SystemClock::new()),
            on_local_failure: None,
        }
    }

    /// Overrides the declared protocol version (primarily for conformance testing).
    #[must_use]
    pub const fn with_protocol_version(mut self, version: ProtocolVersion) -> Self {
        self.protocol_version = version;
        self
    }

    /// Sets custom `client` metadata for `hello` and `auth.pairBegin`.
    #[must_use]
    pub fn with_client_info(mut self, info: ClientInfo) -> Self {
        self.client_info = Some(info);
        self
    }

    /// Omits the optional `client` object from `hello` (minimal `hello` form).
    #[must_use]
    pub fn without_client_info(mut self) -> Self {
        self.client_info = None;
        self
    }

    /// Sets the initial build context requested in `hello`.
    #[must_use]
    pub fn with_build(mut self, build: BuildSpec) -> Self {
        self.build = Some(build);
        self
    }

    /// Sets the requested credential type (`Session` or `LongLived`).
    #[must_use]
    pub const fn with_credential_type(mut self, credential_type: CredentialType) -> Self {
        self.credential_type = credential_type;
        self
    }

    /// Sets an optional device label for `auth.pairBegin`.
    #[must_use]
    pub fn with_device(mut self, device: impl Into<String>) -> Self {
        self.device = Some(device.into());
        self
    }

    /// Sets the [`CredentialStore`] implementation.
    #[must_use]
    pub fn with_credential_store<S: CredentialStore + 'static>(mut self, store: S) -> Self {
        self.credential_store = Arc::new(store);
        self
    }

    /// Sets a shared [`CredentialStore`] instance.
    #[must_use]
    pub fn with_shared_credential_store(mut self, store: Arc<dyn CredentialStore>) -> Self {
        self.credential_store = store;
        self
    }

    /// Sets the callback invoked when pairing is required.
    #[must_use]
    pub fn with_pairing_handler<F>(mut self, handler: F) -> Self
    where
        F: Fn(&PairingPrompt) + Send + Sync + 'static,
    {
        self.pairing_handler = Some(Arc::new(handler));
        self
    }

    /// Overrides the interval between `auth.pairPoll` requests.
    #[must_use]
    pub const fn with_pair_poll_interval(mut self, interval: Duration) -> Self {
        self.pair_poll_interval = interval;
        self
    }

    /// Sets TCP keepalive parameters.
    #[must_use]
    pub const fn with_keepalive(mut self, keepalive: TcpKeepaliveConfig) -> Self {
        self.keepalive = keepalive;
        self
    }

    /// Overrides the transport connector (for scripted or in-memory testing).
    #[must_use]
    pub fn with_connector(mut self, connector: Arc<dyn TransportConnector>) -> Self {
        self.connector = Some(connector);
        self
    }

    /// Overrides the clock implementation (for virtual-time testing).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Registers a diagnostic callback invoked when pending requests fail locally with `CompletionUnknown`.
    #[must_use]
    pub fn with_local_failure_handler<F>(mut self, handler: F) -> Self
    where
        F: Fn(u64, &Error) + Send + Sync + 'static,
    {
        self.on_local_failure = Some(Arc::new(handler));
        self
    }

    fn effective_connector(&self) -> Arc<dyn TransportConnector> {
        self.connector
            .clone()
            .unwrap_or_else(|| Arc::new(TcpTransportConnector::new(self.keepalive)))
    }

    fn credential_key(&self) -> CredentialKey {
        let client_name = self
            .client_info
            .as_ref()
            .map_or("minecraft-remote-client", |c| c.name.as_str());
        CredentialKey::tcp(client_name, self.credential_type, &self.host, self.port)
    }

    fn pair_client_info(&self) -> ClientInfo {
        self.client_info.clone().unwrap_or_else(default_client_info)
    }
}

fn default_client_info() -> ClientInfo {
    ClientInfo {
        name: "minecraft-remote-client".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        locale: None,
    }
}

enum WaiterState {
    Pending,
    Resolved(ResponsePayload),
    Failed(Error),
}

struct ConnectionState {
    correlator: ResponseCorrelator,
    waiters: HashMap<u64, WaiterState>,
    is_open: bool,
    closed_by_client: bool,
    completed_ids: Vec<u64>,
}

struct Connection {
    writer: Box<dyn TransportWriter>,
    state: Arc<Mutex<ConnectionState>>,
    condvar: Arc<Condvar>,
    on_local_failure: Option<LocalFailureHandler>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
}

impl Connection {
    fn open(
        connector: &dyn TransportConnector,
        host: &str,
        port: u16,
        on_local_failure: Option<LocalFailureHandler>,
    ) -> Result<Self, Error> {
        let split = connector
            .connect(host, port)
            .map_err(|err| Error::ConnectFailed {
                cause: err.to_string(),
            })?;

        let state = Arc::new(Mutex::new(ConnectionState {
            correlator: ResponseCorrelator::new(),
            waiters: HashMap::new(),
            is_open: true,
            closed_by_client: false,
            completed_ids: Vec::new(),
        }));
        let condvar = Arc::new(Condvar::new());

        let reader_state = Arc::clone(&state);
        let reader_cv = Arc::clone(&condvar);
        let reader_cb = on_local_failure.clone();
        let handle = thread::spawn(move || {
            run_reader_loop(split.reader, reader_state, reader_cv, reader_cb);
        });

        Ok(Self {
            writer: split.writer,
            state,
            condvar,
            on_local_failure,
            reader_thread: Mutex::new(Some(handle)),
        })
    }

    fn is_open(&self) -> bool {
        self.state.lock().map(|g| g.is_open).unwrap_or(false)
    }

    fn pending_ids(&self) -> Vec<u64> {
        self.state
            .lock()
            .map(|g| g.correlator.pending_ids())
            .unwrap_or_default()
    }

    fn completed_ids(&self) -> Vec<u64> {
        self.state
            .lock()
            .map(|g| g.completed_ids.clone())
            .unwrap_or_default()
    }

    fn send_request(&self, method: &str, params: Value) -> Result<Value, Error> {
        let id = {
            let mut guard = self.state.lock().map_err(|_| Error::Closed)?;
            if !guard.is_open {
                return Err(Error::Closed);
            }
            let id = guard.correlator.allocate_id();
            guard.waiters.insert(id, WaiterState::Pending);
            id
        };

        let request = JsonRpcRequest::new(id, method, params);
        let encoded = encode_json_line(&request).map_err(|err| Error::ProtocolViolation {
            message: format!("failed to serialize request: {err}"),
        })?;

        if let Err(err) = self.writer.write_all(&encoded) {
            let cause = format!("write failed: {err}");
            self.fail_all_pending(&cause);
            let _ = self.writer.close();
            return Err(Error::CompletionUnknown {
                id: Some(id),
                cause,
            });
        }

        let mut guard = self.state.lock().map_err(|_| Error::Closed)?;
        while matches!(guard.waiters.get(&id), Some(WaiterState::Pending)) {
            guard = self.condvar.wait(guard).map_err(|_| Error::Closed)?;
        }

        let Some(outcome) = guard.waiters.remove(&id) else {
            return Err(Error::CompletionUnknown {
                id: Some(id),
                cause: "request state missing".to_owned(),
            });
        };

        match outcome {
            WaiterState::Resolved(ResponsePayload::Result(val)) => Ok(val),
            WaiterState::Resolved(ResponsePayload::Error(err)) => Err(Error::Server(err)),
            WaiterState::Failed(err) => Err(err),
            WaiterState::Pending => unreachable!(),
        }
    }

    fn send_notification(&self, method: &str, params: Value) -> Result<(), Error> {
        {
            let guard = self.state.lock().map_err(|_| Error::Closed)?;
            if !guard.is_open {
                return Err(Error::Closed);
            }
        }

        let notification = JsonRpcNotification::new(method, params);
        let encoded = encode_json_line(&notification).map_err(|err| Error::ProtocolViolation {
            message: format!("failed to serialize notification: {err}"),
        })?;

        if let Err(err) = self.writer.write_all(&encoded) {
            let cause = format!("write failed: {err}");
            self.fail_all_pending(&cause);
            let _ = self.writer.close();
            return Err(Error::NotSent { cause });
        }

        Ok(())
    }

    fn fail_all_pending(&self, cause: &str) {
        let failures = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.is_open = false;
            let pending = guard.correlator.drain_pending_as_unknown();
            let mut out = Vec::with_capacity(pending.len());
            for id in pending {
                let err = Error::CompletionUnknown {
                    id: Some(id),
                    cause: cause.to_owned(),
                };
                guard.waiters.insert(id, WaiterState::Failed(err.clone()));
                out.push((id, err));
            }
            self.condvar.notify_all();
            out
        };

        if let Some(cb) = &self.on_local_failure {
            for (id, err) in &failures {
                cb(*id, err);
            }
        }
    }

    fn close(&self) {
        let failures = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.closed_by_client = true;
            guard.is_open = false;
            let pending = guard.correlator.drain_pending_as_unknown();
            let mut out = Vec::with_capacity(pending.len());
            for id in pending {
                let err = Error::CompletionUnknown {
                    id: Some(id),
                    cause: "connection closed by client".to_owned(),
                };
                guard.waiters.insert(id, WaiterState::Failed(err.clone()));
                out.push((id, err));
            }
            self.condvar.notify_all();
            out
        };

        if let Some(cb) = &self.on_local_failure {
            for (id, err) in &failures {
                cb(*id, err);
            }
        }

        let _ = self.writer.close();
        if let Ok(mut handle_guard) = self.reader_thread.lock()
            && let Some(handle) = handle_guard.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_reader_loop(
    mut reader: Box<dyn TransportReader>,
    state: Arc<Mutex<ConnectionState>>,
    condvar: Arc<Condvar>,
    on_local_failure: Option<LocalFailureHandler>,
) {
    let mut framer = LineFramer::new();
    let mut buf = [0_u8; 4096];

    let close_cause = loop {
        match reader.read_bytes(&mut buf) {
            Ok(0) => {
                framer.on_eof();
                break "connection closed by peer (EOF)".to_owned();
            }
            Ok(n) => {
                let frames = framer.push_bytes(&buf[..n]);
                if frames.is_empty() {
                    continue;
                }
                let Ok(mut guard) = state.lock() else {
                    break "connection state mutex poisoned".to_owned();
                };
                for frame in frames {
                    let Some(parsed) = parse_response(&frame) else {
                        continue;
                    };
                    if let CorrelateOutcome::Matched(resp) =
                        guard.correlator.handle_response(parsed)
                    {
                        guard.completed_ids.push(resp.id);
                        guard
                            .waiters
                            .insert(resp.id, WaiterState::Resolved(resp.payload));
                    }
                }
                condvar.notify_all();
            }
            Err(err) => {
                break format!("socket error: {err}");
            }
        }
    };

    let failures = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        guard.is_open = false;
        let effective_cause = if guard.closed_by_client {
            "connection closed by client".to_owned()
        } else {
            close_cause
        };
        let pending = guard.correlator.drain_pending_as_unknown();
        let mut out = Vec::with_capacity(pending.len());
        for id in pending {
            let err = Error::CompletionUnknown {
                id: Some(id),
                cause: effective_cause.clone(),
            };
            guard.waiters.insert(id, WaiterState::Failed(err.clone()));
            out.push((id, err));
        }
        condvar.notify_all();
        out
    };

    if let Some(cb) = on_local_failure {
        for (id, err) in &failures {
            cb(*id, err);
        }
    }
}

struct ClientInner {
    connection: Mutex<Option<Arc<Connection>>>,
    hello: HelloResult,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.connection.lock()
            && let Some(conn) = guard.take()
        {
            conn.close();
        }
    }
}

/// Thread-safe synchronous client for the Minecraft Remote Protocol.
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("hello", &self.inner.hello)
            .field("is_open", &self.is_open())
            .finish()
    }
}

impl Client {
    /// Connects to an McRemote server, performs `hello` negotiation, and pairs if required.
    pub fn connect(config: ClientConfig) -> Result<Self, Error> {
        let connector = config.effective_connector();
        let cred_key = config.credential_key();

        let mut saved_token =
            config
                .credential_store
                .load(&cred_key)
                .map_err(|cause| Error::CredentialStore {
                    cause: cause_without_secrets(&cause),
                })?;

        let mut pairing_attempted = false;

        loop {
            let conn = Connection::open(
                connector.as_ref(),
                &config.host,
                config.port,
                config.on_local_failure.clone(),
            )?;

            let hello_params = HelloParams {
                protocol: config.protocol_version,
                client: config.client_info.clone(),
                auth: saved_token.clone().map(AuthWireParams::new),
                build: config.build.clone(),
            };
            let hello_value =
                serde_json::to_value(&hello_params).map_err(|err| Error::ProtocolViolation {
                    message: format!("failed to serialize hello params: {err}"),
                })?;

            match conn.send_request("hello", hello_value) {
                Ok(result_val) => {
                    let hello: HelloResult = serde_json::from_value(result_val).map_err(|err| {
                        conn.close();
                        Error::ProtocolViolation {
                            message: format!("invalid hello result: {err}"),
                        }
                    })?;

                    if !config
                        .protocol_version
                        .is_compatible_with_server(hello.protocol)
                    {
                        conn.close();
                        return Err(Error::IncompatibleProtocol {
                            client_requires: config.protocol_version,
                            server: hello.protocol,
                        });
                    }

                    return Ok(Self {
                        inner: Arc::new(ClientInner {
                            connection: Mutex::new(Some(Arc::new(conn))),
                            hello,
                        }),
                    });
                }
                Err(Error::Server(server_err)) => {
                    conn.close();

                    if server_err.is_token_discard_reason() {
                        if saved_token.is_some() {
                            config.credential_store.delete(&cred_key).map_err(|cause| {
                                Error::CredentialStore {
                                    cause: cause_without_secrets(&cause),
                                }
                            })?;
                            saved_token = None;
                        }
                        if pairing_attempted {
                            return Err(Error::Server(server_err));
                        }
                        continue;
                    }

                    if server_err.is_auth_required() {
                        if pairing_attempted {
                            return Err(Error::Server(server_err));
                        }
                        let Some(handler) = &config.pairing_handler else {
                            return Err(Error::Server(server_err));
                        };

                        pairing_attempted = true;
                        let token = run_pairing(&config, connector.as_ref(), handler.as_ref())?;
                        config
                            .credential_store
                            .save(&cred_key, &token)
                            .map_err(|cause| Error::CredentialStore {
                                cause: cause_without_secrets(&cause),
                            })?;
                        saved_token = Some(token);
                        continue;
                    }

                    return Err(Error::Server(server_err));
                }
                Err(other) => {
                    conn.close();
                    return Err(other);
                }
            }
        }
    }

    /// Returns the [`HelloResult`] negotiated for this connection.
    #[must_use]
    pub fn hello(&self) -> HelloResult {
        self.inner.hello.clone()
    }

    /// Returns `true` while the underlying transport connection is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.active_connection().is_some_and(|c| c.is_open())
    }

    /// Returns currently pending request IDs on the underlying connection.
    #[must_use]
    pub fn pending_ids(&self) -> Vec<u64> {
        self.active_connection()
            .map_or_else(Vec::new, |c| c.pending_ids())
    }

    /// Returns request IDs that have received complete responses on this connection.
    #[must_use]
    pub fn completed_ids(&self) -> Vec<u64> {
        self.active_connection()
            .map_or_else(Vec::new, |c| c.completed_ids())
    }

    fn active_connection(&self) -> Option<Arc<Connection>> {
        self.inner
            .connection
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(Arc::clone))
    }

    /// Sets a block at `(x, y, z)` in `DEBUG` mode (waits for `result: null` acknowledgement).
    pub fn set_block(&self, x: i64, y: i64, z: i64, spec: BlockSpec) -> Result<(), Error> {
        let req = set_block_request(0, x, y, z, &spec);
        let result = self.send_raw_request(&req.method, req.params)?;
        if !result.is_null() {
            return Err(Error::ProtocolViolation {
                message: format!("expected null result from world.setBlock, got {result}"),
            });
        }
        Ok(())
    }

    /// Sets a block at `(x, y, z)` in `FAST` mode (JSON-RPC notification without waiting).
    pub fn set_block_fast(&self, x: i64, y: i64, z: i64, spec: BlockSpec) -> Result<(), Error> {
        let notif = set_block_notification(x, y, z, &spec);
        let conn = self.active_connection().ok_or(Error::Closed)?;
        conn.send_notification(&notif.method, notif.params)
    }

    /// Reads the block at `(x, y, z)` and returns its canonical [`BlockValue`].
    pub fn get_block(&self, x: i64, y: i64, z: i64) -> Result<BlockValue, Error> {
        let req = get_block_request(0, x, y, z);
        let result = self.send_raw_request(&req.method, req.params)?;
        serde_json::from_value(result).map_err(|err| Error::ProtocolViolation {
            message: format!("invalid BlockValue from world.getBlock: {err}"),
        })
    }

    /// Sends `connection.flush` and waits for prior commands on this connection to settle.
    pub fn flush(&self) -> Result<(), Error> {
        let req = flush_request(0);
        let result = self.send_raw_request(&req.method, req.params)?;
        if !result.is_null() {
            return Err(Error::ProtocolViolation {
                message: format!("expected null result from connection.flush, got {result}"),
            });
        }
        Ok(())
    }

    /// Sends an arbitrary JSON-RPC request on the active connection.
    pub fn send_raw_request(&self, method: &str, params: Value) -> Result<Value, Error> {
        let conn = self.active_connection().ok_or(Error::Closed)?;
        conn.send_request(method, params)
    }

    /// Closes the client connection and marks any pending requests as `CompletionUnknown`.
    pub fn close(&self) -> Result<(), Error> {
        let conn = {
            let mut guard = self.inner.connection.lock().map_err(|_| Error::Closed)?;
            guard.take()
        };
        if let Some(conn) = conn {
            conn.close();
        }
        Ok(())
    }
}

fn run_pairing(
    config: &ClientConfig,
    connector: &dyn TransportConnector,
    handler: &dyn Fn(&PairingPrompt),
) -> Result<Secret, Error> {
    let mut pair_conn = Connection::open(
        connector,
        &config.host,
        config.port,
        config.on_local_failure.clone(),
    )?;

    let begin_params = PairBeginParams {
        token_type: config.credential_type,
        client: config.pair_client_info(),
        device: config.device.clone(),
    };
    let begin_val =
        serde_json::to_value(&begin_params).map_err(|err| Error::ProtocolViolation {
            message: format!("failed to serialize auth.pairBegin params: {err}"),
        })?;

    let begin_res: PairBeginResult = match pair_conn.send_request("auth.pairBegin", begin_val) {
        Ok(val) => serde_json::from_value(val).map_err(|err| {
            pair_conn.close();
            Error::ProtocolViolation {
                message: format!("invalid auth.pairBegin result: {err}"),
            }
        })?,
        Err(err) => {
            pair_conn.close();
            return Err(err);
        }
    };

    let deadline_ms = config
        .clock
        .now_millis()
        .saturating_add(begin_res.expires_in.saturating_mul(1000));

    handler(&PairingPrompt {
        pair_code: begin_res.pair_code,
        expires_in: begin_res.expires_in,
    });

    let poll_params = serde_json::to_value(&PairPollParams {
        pairing_id: begin_res.pairing_id,
    })
    .map_err(|err| Error::ProtocolViolation {
        message: format!("failed to serialize auth.pairPoll params: {err}"),
    })?;

    loop {
        if !pair_conn.is_open() {
            pair_conn.close();
            pair_conn = Connection::open(
                connector,
                &config.host,
                config.port,
                config.on_local_failure.clone(),
            )?;
        }

        match pair_conn.send_request("auth.pairPoll", poll_params.clone()) {
            Ok(val) => {
                let parsed: PairPollResult = serde_json::from_value(val).map_err(|err| {
                    pair_conn.close();
                    Error::ProtocolViolation {
                        message: format!("invalid auth.pairPoll result: {err}"),
                    }
                })?;
                match parsed {
                    PairPollResult::Pending => {
                        config.clock.sleep(config.pair_poll_interval);
                        if config.clock.now_millis() > deadline_ms {
                            pair_conn.close();
                            return Err(Error::PairingTimedOutLocally);
                        }
                    }
                    PairPollResult::Ok { token } => {
                        pair_conn.close();
                        return Ok(Secret::new(token));
                    }
                }
            }
            Err(err @ Error::CompletionUnknown { .. }) => {
                pair_conn.close();
                if config.clock.now_millis() > deadline_ms {
                    return Err(Error::PairingTimedOutLocally);
                }
                match Connection::open(
                    connector,
                    &config.host,
                    config.port,
                    config.on_local_failure.clone(),
                ) {
                    Ok(next_conn) => {
                        pair_conn = next_conn;
                    }
                    Err(_) => {
                        return Err(err);
                    }
                }
            }
            Err(err) => {
                pair_conn.close();
                return Err(err);
            }
        }
    }
}

fn cause_without_secrets(raw: &str) -> String {
    raw.to_owned()
}

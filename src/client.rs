//! Synchronous `Send + Sync` McRemote client with E2 timeout, liveness, and single-flight reconnect.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use crate::auth::{
    CredentialKey, CredentialStore, CredentialType, NoopCredentialStore, PairingPrompt, Secret,
};
use crate::block::{BlockSpec, BlockValue};
use crate::catalog::{CachedCatalog, Catalog, CatalogCache, CatalogSource};
use crate::error::{Error, NotSentCause};
use crate::protocol::framing::{LineFramer, encode_json_line};
use crate::protocol::jsonrpc::{
    CorrelateOutcome, JsonRpcNotification, JsonRpcRequest, ResponseCorrelator, ResponsePayload,
    parse_response,
};
use crate::protocol::types::{
    AuthWireParams, BuildContext, BuildSpec, ClientInfo, HelloParams, HelloResult, PairBeginParams,
    PairBeginResult, PairPollParams, PairPollResult, ServerIdentity, catalog_get_request,
    flush_request, get_block_request, get_blocks_request, post_to_chat_request,
    set_block_notification, set_block_request, set_blocks_notification, set_blocks_request,
    set_dimension_request, set_origin_request,
};
use crate::transport::{
    Clock, SystemClock, TcpKeepaliveConfig, TcpTransportConnector, TransportConnector,
    TransportReader, TransportWriter,
};
use crate::version::{PROTOCOL_SEMVER, ProtocolVersion};

type PairingHandler = Arc<dyn Fn(&PairingPrompt) + Send + Sync>;
type LocalFailureHandler = Arc<dyn Fn(u64, &Error) + Send + Sync>;
type EventHandler = Arc<dyn Fn(ClientEvent) + Send + Sync>;

/// Policy controlling automatic reconnection on the next call after disconnect (`2026-11-11-01` ⑤).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// Whether automatic reconnection is enabled (defaults to `true`).
    pub enabled: bool,
    /// Initial backoff duration before retrying a failed reconnect dial (defaults to 500ms).
    pub initial_backoff: Duration,
    /// Maximum backoff cap between reconnect retries (defaults to 30s).
    pub max_backoff: Duration,
    /// Total elapsed retry budget per reconnection attempt (defaults to 5 minutes).
    pub max_elapsed: Duration,
    /// Optional hard cap on total connect attempts per reconnection (`None` = bounded by `max_elapsed`).
    pub max_attempts: Option<usize>,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_elapsed: Duration::from_secs(300),
            max_attempts: None,
        }
    }
}

impl ReconnectPolicy {
    /// Returns a policy with automatic reconnection disabled.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

/// Summary returned by [`Client::flush_with_report`] (`2026-11-11-01` ⑤B).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushReport {
    /// Connection epoch on which `connection.flush` succeeded.
    pub epoch: u64,
    /// Earlier connection epochs that carried `FAST` notifications excluded from this flush.
    pub excluded_epochs: Vec<u64>,
    /// `true` when an automatic reconnection occurred since the previous `flush`.
    pub reconnected_since_previous_flush: bool,
}

/// Lifecycle and state-change notifications emitted by [`Client`].
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ClientEvent {
    /// Underlying connection closed due to peer EOF, socket error, liveness loss, or idle timeout.
    Disconnected {
        /// Epoch of the closed connection.
        epoch: u64,
        /// Human-readable disconnection cause.
        cause: String,
    },
    /// Automatic reconnection succeeded on a new connection epoch.
    Reconnected {
        /// New connection epoch.
        epoch: u64,
        /// Previous connection epoch.
        previous_epoch: u64,
        /// Negotiated `hello` result for the new connection.
        hello: HelloResult,
    },
    /// Retained events between the disconnect and reconnect were lost (`2026-11-11-01` ⑤).
    EventsLost {
        /// New connection epoch.
        epoch: u64,
        /// Previous connection epoch.
        previous_epoch: u64,
    },
    /// `hello.result.server` changed across reconnection (`2026-11-11-01` ⑤C).
    ServerChanged {
        /// New connection epoch.
        epoch: u64,
        /// Previous connection epoch.
        previous_epoch: u64,
        /// Previous server identity.
        previous: Option<ServerIdentity>,
        /// New server identity.
        current: Option<ServerIdentity>,
    },
    /// `hello.result.session` changed across reconnection (`2026-11-11-01` ⑤C).
    SessionChanged {
        /// New connection epoch.
        epoch: u64,
        /// Previous connection epoch.
        previous_epoch: u64,
        /// Previous session identifier.
        previous: Option<String>,
        /// New session identifier.
        current: Option<String>,
    },
    /// Cached `catalogHash` differed from the `catalogHash` reported on reconnect.
    CatalogMismatch {
        /// New connection epoch.
        epoch: u64,
        /// Previously cached hash.
        cached_hash: Option<String>,
        /// Hash reported by the reconnected server.
        hello_hash: Option<String>,
    },
    /// Epoch-scoped handles and event cursors were invalidated by reconnection.
    EpochInvalidated {
        /// New connection epoch.
        epoch: u64,
        /// Previous connection epoch.
        previous_epoch: u64,
        /// Entity handles invalidated from the previous epoch.
        invalidated_handles: Vec<String>,
        /// Event cursors invalidated from the previous epoch.
        invalidated_cursors: Vec<u64>,
    },
}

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
    /// Receive-idle timeout applied while requests are pending (defaults to 15 minutes).
    pub response_timeout: Duration,
    /// Automatic reconnection policy (enabled by default).
    pub reconnect_policy: ReconnectPolicy,
    /// TCP keepalive settings for [`TcpTransportConnector`].
    pub keepalive: TcpKeepaliveConfig,
    /// Optional custom transport connector (uses [`TcpTransportConnector`] when `None`).
    pub connector: Option<Arc<dyn TransportConnector>>,
    /// Clock used for timeouts, pairing TTL tracking, and reconnect backoffs.
    pub clock: Arc<dyn Clock>,
    /// Optional diagnostic callback invoked when pending requests become `CompletionUnknown`.
    pub on_local_failure: Option<LocalFailureHandler>,
    /// Optional lifecycle event handler.
    pub on_event: Option<EventHandler>,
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
            .field("response_timeout", &self.response_timeout)
            .field("reconnect_policy", &self.reconnect_policy)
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
            response_timeout: Duration::from_secs(900),
            reconnect_policy: ReconnectPolicy::default(),
            keepalive: TcpKeepaliveConfig::default(),
            connector: None,
            clock: Arc::new(SystemClock::new()),
            on_local_failure: None,
            on_event: None,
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

    /// Overrides the default receive-idle timeout while requests are pending.
    #[must_use]
    pub const fn with_response_timeout(mut self, timeout: Duration) -> Self {
        self.response_timeout = timeout;
        self
    }

    /// Sets the automatic reconnection policy.
    #[must_use]
    pub const fn with_reconnect_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.reconnect_policy = policy;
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

    /// Registers a lifecycle event callback.
    #[must_use]
    pub fn with_event_handler<F>(mut self, handler: F) -> Self
    where
        F: Fn(ClientEvent) + Send + Sync + 'static,
    {
        self.on_event = Some(Arc::new(handler));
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
    pending_timeouts_ms: HashMap<u64, u64>,
    last_receive_ms: u64,
    is_open: bool,
    closed_by_client: bool,
    completed_ids: Vec<u64>,
}

impl ConnectionState {
    fn has_pending(&self) -> bool {
        !self.pending_timeouts_ms.is_empty()
    }

    fn effective_timeout_ms(&self, default_timeout_ms: u64) -> u64 {
        self.pending_timeouts_ms
            .values()
            .copied()
            .max()
            .unwrap_or(default_timeout_ms)
    }
}

struct Connection {
    epoch: u64,
    writer: Box<dyn TransportWriter>,
    state: Arc<Mutex<ConnectionState>>,
    condvar: Arc<Condvar>,
    clock: Arc<dyn Clock>,
    default_timeout_ms: u64,
    on_local_failure: Option<LocalFailureHandler>,
    on_event: Option<EventHandler>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
}

impl Connection {
    #[allow(clippy::too_many_arguments)]
    fn open(
        epoch: u64,
        connector: &dyn TransportConnector,
        host: &str,
        port: u16,
        clock: Arc<dyn Clock>,
        default_timeout: Duration,
        on_local_failure: Option<LocalFailureHandler>,
        on_event: Option<EventHandler>,
    ) -> Result<Self, Error> {
        let split = connector
            .connect(host, port)
            .map_err(|err| Error::ConnectFailed {
                cause: err.to_string(),
            })?;

        let now_ms = clock.now_millis();
        let state = Arc::new(Mutex::new(ConnectionState {
            correlator: ResponseCorrelator::new(),
            waiters: HashMap::new(),
            pending_timeouts_ms: HashMap::new(),
            last_receive_ms: now_ms,
            is_open: true,
            closed_by_client: false,
            completed_ids: Vec::new(),
        }));
        let condvar = Arc::new(Condvar::new());

        let reader_state = Arc::clone(&state);
        let reader_cv = Arc::clone(&condvar);
        let reader_clock = Arc::clone(&clock);
        let reader_cb = on_local_failure.clone();
        let reader_ev = on_event.clone();
        let handle = thread::spawn(move || {
            run_reader_loop(
                epoch,
                split.reader,
                reader_state,
                reader_cv,
                reader_clock,
                reader_cb,
                reader_ev,
            );
        });

        let default_timeout_ms = duration_to_ms(default_timeout).max(1);

        Ok(Self {
            epoch,
            writer: split.writer,
            state,
            condvar,
            clock,
            default_timeout_ms,
            on_local_failure,
            on_event,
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
        self.send_request_with_timeout(method, params, None)
    }

    fn send_request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, Error> {
        let timeout_ms = duration_to_ms(
            timeout.unwrap_or_else(|| Duration::from_millis(self.default_timeout_ms)),
        )
        .max(1);

        let id = {
            let mut guard = self.state.lock().map_err(|_| Error::Closed)?;
            if !guard.is_open {
                return Err(Error::Closed);
            }
            if !guard.has_pending() {
                guard.last_receive_ms = self.clock.now_millis();
            }
            let id = guard.correlator.allocate_id();
            guard.waiters.insert(id, WaiterState::Pending);
            guard.pending_timeouts_ms.insert(id, timeout_ms);
            id
        };

        let request = JsonRpcRequest::new(id, method, params);
        let encoded = encode_json_line(&request).map_err(|err| Error::ProtocolViolation {
            message: format!("failed to serialize request: {err}"),
        })?;

        if let Err(err) = self.writer.write_all(&encoded) {
            let cause = format!("write failed: {err}");
            self.fail_all_pending(&cause, true);
            let _ = self.writer.close();
            return Err(Error::CompletionUnknown {
                id: Some(id),
                cause,
            });
        }

        let outcome = {
            let mut guard = self.state.lock().map_err(|_| Error::Closed)?;
            while matches!(guard.waiters.get(&id), Some(WaiterState::Pending)) {
                if !guard.is_open {
                    let (next_guard, _) = self
                        .condvar
                        .wait_timeout(guard, Duration::from_millis(10))
                        .map_err(|_| Error::Closed)?;
                    guard = next_guard;
                    continue;
                }
                let now_ms = self.clock.now_millis();
                let elapsed = now_ms.saturating_sub(guard.last_receive_ms);
                let eff = guard.effective_timeout_ms(self.default_timeout_ms);
                if elapsed >= eff {
                    drop(guard);
                    self.fail_all_pending("receive idle timeout", true);
                    let _ = self.writer.close();
                    guard = self.state.lock().map_err(|_| Error::Closed)?;
                    continue;
                }

                let remaining = Duration::from_millis(eff - elapsed);
                let step = self.clock.wait_step(remaining);
                let (next_guard, _) = self
                    .condvar
                    .wait_timeout(guard, step)
                    .map_err(|_| Error::Closed)?;
                guard = next_guard;
            }

            guard.pending_timeouts_ms.remove(&id);
            guard.waiters.remove(&id)
        };

        let Some(outcome) = outcome else {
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

    fn check_idle_timeout(&self) -> bool {
        let timed_out = {
            let Ok(guard) = self.state.lock() else {
                return false;
            };
            if !guard.is_open || !guard.has_pending() {
                return false;
            }
            let elapsed = self
                .clock
                .now_millis()
                .saturating_sub(guard.last_receive_ms);
            let eff = guard.effective_timeout_ms(self.default_timeout_ms);
            elapsed >= eff
        };

        if timed_out {
            self.fail_all_pending("receive idle timeout", true);
            let _ = self.writer.close();
        }
        timed_out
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
            let detail = err.to_string();
            self.fail_all_pending(&format!("write failed: {detail}"), true);
            let _ = self.writer.close();
            return Err(Error::NotSent {
                cause: NotSentCause::WriteFailed { detail },
            });
        }

        Ok(())
    }

    fn fail_all_pending(&self, cause: &str, emit_disconnect: bool) {
        let (was_open, failures) = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            let was_open = guard.is_open;
            guard.is_open = false;
            guard.pending_timeouts_ms.clear();
            let pending = guard.correlator.drain_pending_as_unknown();
            let out: Vec<(u64, Error)> = pending
                .into_iter()
                .map(|id| {
                    (
                        id,
                        Error::CompletionUnknown {
                            id: Some(id),
                            cause: cause.to_owned(),
                        },
                    )
                })
                .collect();
            (was_open, out)
        };

        publish_pending_failures(
            &self.state,
            &self.condvar,
            self.on_local_failure.as_ref(),
            if emit_disconnect && was_open {
                self.on_event.as_ref().map(|ev| {
                    (
                        ev,
                        ClientEvent::Disconnected {
                            epoch: self.epoch,
                            cause: cause.to_owned(),
                        },
                    )
                })
            } else {
                None
            },
            failures,
        );
    }

    fn close(&self) {
        let failures = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.closed_by_client = true;
            guard.is_open = false;
            guard.pending_timeouts_ms.clear();
            let pending = guard.correlator.drain_pending_as_unknown();
            pending
                .into_iter()
                .map(|id| {
                    (
                        id,
                        Error::CompletionUnknown {
                            id: Some(id),
                            cause: "connection closed by client".to_owned(),
                        },
                    )
                })
                .collect::<Vec<_>>()
        };

        publish_pending_failures(
            &self.state,
            &self.condvar,
            self.on_local_failure.as_ref(),
            None,
            failures,
        );

        let _ = self.writer.close();
        if let Ok(mut handle_guard) = self.reader_thread.lock()
            && let Some(handle) = handle_guard.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

fn publish_pending_failures(
    state: &Mutex<ConnectionState>,
    condvar: &Condvar,
    on_local_failure: Option<&LocalFailureHandler>,
    disconnect_event: Option<(&EventHandler, ClientEvent)>,
    failures: Vec<(u64, Error)>,
) {
    if let Some(cb) = on_local_failure {
        for (id, err) in &failures {
            cb(*id, err);
        }
    }
    if let Some((ev, event)) = disconnect_event {
        ev(event);
    }

    if let Ok(mut guard) = state.lock() {
        for (id, err) in failures {
            guard.waiters.insert(id, WaiterState::Failed(err));
        }
        condvar.notify_all();
    } else {
        condvar.notify_all();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

fn run_reader_loop(
    epoch: u64,
    mut reader: Box<dyn TransportReader>,
    state: Arc<Mutex<ConnectionState>>,
    condvar: Arc<Condvar>,
    clock: Arc<dyn Clock>,
    on_local_failure: Option<LocalFailureHandler>,
    on_event: Option<EventHandler>,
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
                let mut received_any = false;
                for frame in frames {
                    let Some(parsed) = parse_response(&frame) else {
                        continue;
                    };
                    if let CorrelateOutcome::Matched(resp) =
                        guard.correlator.handle_response(parsed)
                    {
                        received_any = true;
                        guard.completed_ids.push(resp.id);
                        guard.pending_timeouts_ms.remove(&resp.id);
                        guard
                            .waiters
                            .insert(resp.id, WaiterState::Resolved(resp.payload));
                    }
                }
                if received_any {
                    guard.last_receive_ms = clock.now_millis();
                }
                condvar.notify_all();
            }
            Err(err) => {
                break format!("socket error: {err}");
            }
        }
    };

    let (should_emit_disconnect, effective_cause, failures) = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        let was_open = guard.is_open;
        let closed_by_client = guard.closed_by_client;
        guard.is_open = false;
        guard.pending_timeouts_ms.clear();
        let effective_cause = if closed_by_client {
            "connection closed by client".to_owned()
        } else {
            close_cause
        };
        let pending = guard.correlator.drain_pending_as_unknown();
        let out: Vec<(u64, Error)> = pending
            .into_iter()
            .map(|id| {
                (
                    id,
                    Error::CompletionUnknown {
                        id: Some(id),
                        cause: effective_cause.clone(),
                    },
                )
            })
            .collect();
        (was_open && !closed_by_client, effective_cause, out)
    };

    publish_pending_failures(
        &state,
        &condvar,
        on_local_failure.as_ref(),
        if should_emit_disconnect {
            on_event.as_ref().map(|ev| {
                (
                    ev,
                    ClientEvent::Disconnected {
                        epoch,
                        cause: effective_cause,
                    },
                )
            })
        } else {
            None
        },
        failures,
    );
}

struct SessionState {
    connection: Option<Arc<Connection>>,
    epoch: u64,
    hello: HelloResult,
    confirmed_build: BuildSpec,
    closed_by_user: bool,
    reconnecting: bool,
    last_reconnect_error: Option<NotSentCause>,
    last_flush_epoch: Option<u64>,
    unflushed_fast_epochs: Vec<u64>,
    tracked_handles: Vec<String>,
    tracked_cursors: Vec<u64>,
    cached_catalog_hash: Option<String>,
    catalog_matches: bool,
}

struct ClientInner {
    config: ClientConfig,
    connector: Arc<dyn TransportConnector>,
    cred_key: CredentialKey,
    session: Mutex<SessionState>,
    session_cv: Condvar,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        let conn = if let Ok(mut guard) = self.session.lock() {
            guard.closed_by_user = true;
            guard.connection.take()
        } else {
            None
        };
        if let Some(conn) = conn {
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
            .field("hello", &self.hello())
            .field("epoch", &self.current_epoch())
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
                1,
                connector.as_ref(),
                &config.host,
                config.port,
                Arc::clone(&config.clock),
                config.response_timeout,
                config.on_local_failure.clone(),
                config.on_event.clone(),
            )?;

            let hello_value =
                build_hello_params(&config, saved_token.clone(), config.build.clone())?;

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

                    let confirmed_build = BuildSpec {
                        dimension: Some(hello.dimension.clone()),
                        origin: Some(hello.origin),
                    };
                    let cached_catalog_hash = hello.catalog_hash.clone();

                    return Ok(Self {
                        inner: Arc::new(ClientInner {
                            config,
                            connector,
                            cred_key,
                            session: Mutex::new(SessionState {
                                connection: Some(Arc::new(conn)),
                                epoch: 1,
                                hello,
                                confirmed_build,
                                closed_by_user: false,
                                reconnecting: false,
                                last_reconnect_error: None,
                                last_flush_epoch: None,
                                unflushed_fast_epochs: Vec::new(),
                                tracked_handles: Vec::new(),
                                tracked_cursors: Vec::new(),
                                cached_catalog_hash,
                                catalog_matches: true,
                            }),
                            session_cv: Condvar::new(),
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

    /// Returns the latest [`HelloResult`] negotiated for the active epoch.
    #[must_use]
    pub fn hello(&self) -> HelloResult {
        self.inner
            .session
            .lock()
            .expect("session mutex poisoned")
            .hello
            .clone()
    }

    /// Returns the current connection epoch (1-based, incremented on each reconnection).
    #[must_use]
    pub fn current_epoch(&self) -> u64 {
        self.inner
            .session
            .lock()
            .expect("session mutex poisoned")
            .epoch
    }

    /// Returns `true` when the active epoch's `catalogHash` matches the cached catalog hash.
    #[must_use]
    pub fn catalog_matches(&self) -> bool {
        self.inner
            .session
            .lock()
            .expect("session mutex poisoned")
            .catalog_matches
    }

    /// Seeds epoch-scoped handles/cursors and cached catalog hash for tracking across reconnects.
    pub fn seed_epoch_state(
        &self,
        handles: Vec<String>,
        cursors: Vec<u64>,
        cached_catalog_hash: Option<String>,
    ) {
        if let Ok(mut guard) = self.inner.session.lock() {
            guard.tracked_handles = handles;
            guard.tracked_cursors = cursors;
            guard.cached_catalog_hash = cached_catalog_hash;
        }
    }

    /// Evaluates idle timeouts immediately on the active connection (useful with virtual clocks).
    pub fn check_timers(&self) {
        if let Some(conn) = self.active_connection() {
            conn.check_idle_timeout();
        }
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
            .session
            .lock()
            .ok()
            .and_then(|g| g.connection.as_ref().map(Arc::clone))
    }

    fn ensure_connected(&self) -> Result<(Arc<Connection>, u64), Error> {
        let mut guard = self.inner.session.lock().map_err(|_| Error::Closed)?;

        if guard.closed_by_user {
            return Err(Error::Closed);
        }
        if let Some(conn) = &guard.connection
            && conn.is_open()
        {
            return Ok((Arc::clone(conn), guard.epoch));
        }
        if !self.inner.config.reconnect_policy.enabled {
            return Err(Error::NotSent {
                cause: NotSentCause::ReconnectDisabled,
            });
        }
        if guard.reconnecting {
            let prev_epoch = guard.epoch;
            while guard.reconnecting {
                guard = self
                    .inner
                    .session_cv
                    .wait(guard)
                    .map_err(|_| Error::Closed)?;
            }
            if guard.closed_by_user {
                return Err(Error::Closed);
            }
            if let Some(conn) = &guard.connection
                && conn.is_open()
                && guard.epoch > prev_epoch
            {
                return Ok((Arc::clone(conn), guard.epoch));
            }
            let cause =
                guard
                    .last_reconnect_error
                    .clone()
                    .unwrap_or(NotSentCause::ConnectionFailed {
                        detail: "reconnection failed".to_owned(),
                    });
            return Err(Error::NotSent { cause });
        }

        // Become the single-flight reconnection leader.
        guard.reconnecting = true;
        let next_epoch = guard.epoch + 1;
        let prev_epoch = guard.epoch;
        let prev_hello = guard.hello.clone();
        let confirmed_build = guard.confirmed_build.clone();
        drop(guard);

        let outcome = self.perform_reconnect(next_epoch, &confirmed_build);

        let mut guard = self.inner.session.lock().map_err(|_| Error::Closed)?;
        guard.reconnecting = false;

        if guard.closed_by_user {
            if let Ok((new_conn, _)) = outcome {
                new_conn.close();
            }
            self.inner.session_cv.notify_all();
            return Err(Error::Closed);
        }

        match outcome {
            Ok((new_conn, new_hello)) => {
                let new_conn = Arc::new(new_conn);
                guard.epoch = next_epoch;
                guard.hello = new_hello.clone();
                guard.confirmed_build = BuildSpec {
                    dimension: Some(new_hello.dimension.clone()),
                    origin: Some(new_hello.origin),
                };
                guard.connection = Some(Arc::clone(&new_conn));
                guard.last_reconnect_error = None;

                let invalidated_handles = std::mem::take(&mut guard.tracked_handles);
                let invalidated_cursors = std::mem::take(&mut guard.tracked_cursors);
                let cached_hash = guard.cached_catalog_hash.clone();
                let catalog_matches = cached_hash == new_hello.catalog_hash;
                guard.catalog_matches = catalog_matches;

                let mut events = vec![
                    ClientEvent::Reconnected {
                        epoch: next_epoch,
                        previous_epoch: prev_epoch,
                        hello: new_hello.clone(),
                    },
                    ClientEvent::EventsLost {
                        epoch: next_epoch,
                        previous_epoch: prev_epoch,
                    },
                ];

                if !invalidated_handles.is_empty() || !invalidated_cursors.is_empty() {
                    events.push(ClientEvent::EpochInvalidated {
                        epoch: next_epoch,
                        previous_epoch: prev_epoch,
                        invalidated_handles,
                        invalidated_cursors,
                    });
                }
                if !catalog_matches {
                    events.push(ClientEvent::CatalogMismatch {
                        epoch: next_epoch,
                        cached_hash,
                        hello_hash: new_hello.catalog_hash.clone(),
                    });
                }
                if prev_hello.server != new_hello.server {
                    events.push(ClientEvent::ServerChanged {
                        epoch: next_epoch,
                        previous_epoch: prev_epoch,
                        previous: prev_hello.server,
                        current: new_hello.server,
                    });
                }
                if prev_hello.session != new_hello.session {
                    events.push(ClientEvent::SessionChanged {
                        epoch: next_epoch,
                        previous_epoch: prev_epoch,
                        previous: prev_hello.session,
                        current: new_hello.session,
                    });
                }

                self.inner.session_cv.notify_all();
                drop(guard);

                if let Some(ev_cb) = &self.inner.config.on_event {
                    for event in events {
                        ev_cb(event);
                    }
                }

                Ok((new_conn, next_epoch))
            }
            Err(cause) => {
                guard.last_reconnect_error = Some(cause.clone());
                self.inner.session_cv.notify_all();
                Err(Error::NotSent { cause })
            }
        }
    }

    fn perform_reconnect(
        &self,
        epoch: u64,
        confirmed_build: &BuildSpec,
    ) -> Result<(Connection, HelloResult), NotSentCause> {
        let cfg = &self.inner.config;
        let policy = cfg.reconnect_policy;
        let start_ms = cfg.clock.now_millis();
        let max_elapsed_ms = duration_to_ms(policy.max_elapsed);
        let mut backoff_ms = duration_to_ms(policy.initial_backoff);
        let max_backoff_ms = duration_to_ms(policy.max_backoff);
        let mut attempts: usize = 0;

        let saved_token = cfg
            .credential_store
            .load(&self.inner.cred_key)
            .map_err(|detail| NotSentCause::ConnectionFailed { detail })?;

        loop {
            attempts += 1;
            let conn = match Connection::open(
                epoch,
                self.inner.connector.as_ref(),
                &cfg.host,
                cfg.port,
                Arc::clone(&cfg.clock),
                cfg.response_timeout,
                cfg.on_local_failure.clone(),
                cfg.on_event.clone(),
            ) {
                Ok(conn) => conn,
                Err(Error::ConnectFailed { cause }) => {
                    if let Some(limit) = policy.max_attempts
                        && attempts >= limit
                    {
                        return Err(NotSentCause::ConnectionFailed { detail: cause });
                    }
                    let elapsed = cfg.clock.now_millis().saturating_sub(start_ms);
                    if elapsed >= max_elapsed_ms || max_elapsed_ms == 0 {
                        return Err(NotSentCause::ConnectionFailed { detail: cause });
                    }
                    let sleep_ms =
                        jittered_backoff_ms(backoff_ms, cfg.clock.now_millis(), attempts)
                            .min(max_elapsed_ms - elapsed);
                    if sleep_ms > 0 {
                        cfg.clock.sleep(Duration::from_millis(sleep_ms));
                    }
                    backoff_ms = (backoff_ms.saturating_mul(2)).min(max_backoff_ms);
                    continue;
                }
                Err(other) => {
                    return Err(NotSentCause::ConnectionFailed {
                        detail: other.to_string(),
                    });
                }
            };

            let hello_value =
                build_hello_params(cfg, saved_token.clone(), Some(confirmed_build.clone()))
                    .map_err(|err| {
                        conn.close();
                        NotSentCause::ConnectionFailed {
                            detail: err.to_string(),
                        }
                    })?;

            match conn.send_request("hello", hello_value) {
                Ok(result_val) => {
                    let hello: HelloResult = serde_json::from_value(result_val).map_err(|err| {
                        conn.close();
                        NotSentCause::ConnectionFailed {
                            detail: format!("invalid hello result: {err}"),
                        }
                    })?;
                    if !cfg
                        .protocol_version
                        .is_compatible_with_server(hello.protocol)
                    {
                        conn.close();
                        return Err(NotSentCause::IncompatibleProtocol {
                            client_requires: cfg.protocol_version,
                            server: hello.protocol,
                        });
                    }
                    return Ok((conn, hello));
                }
                Err(Error::Server(server_err)) => {
                    conn.close();
                    if server_err.is_protocol_mismatch() {
                        if let Some((srv_str, req_str)) = server_err.protocol_mismatch_versions()
                            && let (Ok(server), Ok(client_requires)) =
                                (srv_str.parse(), req_str.parse())
                        {
                            return Err(NotSentCause::IncompatibleProtocol {
                                client_requires,
                                server,
                            });
                        }
                        return Err(NotSentCause::ConnectionFailed {
                            detail: server_err.to_string(),
                        });
                    }
                    if server_err.is_token_discard_reason() {
                        let _ = cfg.credential_store.delete(&self.inner.cred_key);
                        return Err(NotSentCause::PairingRequired);
                    }
                    if server_err.is_auth_required() {
                        // Automatic reconnection never initiates interactive pairing (2026-11-11-01 ⑤D).
                        return Err(NotSentCause::PairingRequired);
                    }
                    return Err(NotSentCause::ConnectionFailed {
                        detail: server_err.to_string(),
                    });
                }
                Err(err) => {
                    conn.close();
                    return Err(NotSentCause::ConnectionFailed {
                        detail: err.to_string(),
                    });
                }
            }
        }
    }

    /// Changes the stream-local build dimension and updates the confirmed build context on success.
    pub fn set_dimension(&self, dimension: &str) -> Result<BuildContext, Error> {
        let (conn, _epoch) = self.ensure_connected()?;
        let req = set_dimension_request(0, dimension);
        let result = conn.send_request(&req.method, req.params)?;
        let ctx: BuildContext =
            serde_json::from_value(result).map_err(|err| Error::ProtocolViolation {
                message: format!("invalid BuildContext from build.setDimension: {err}"),
            })?;
        if let Ok(mut guard) = self.inner.session.lock() {
            guard.confirmed_build = BuildSpec {
                dimension: Some(ctx.dimension.clone()),
                origin: Some(ctx.origin),
            };
        }
        Ok(ctx)
    }

    /// Changes the stream-local build origin and updates the confirmed build context on success.
    pub fn set_origin(&self, x: i64, y: i64, z: i64) -> Result<BuildContext, Error> {
        let (conn, _epoch) = self.ensure_connected()?;
        let req = set_origin_request(0, x, y, z);
        let result = conn.send_request(&req.method, req.params)?;
        let ctx: BuildContext =
            serde_json::from_value(result).map_err(|err| Error::ProtocolViolation {
                message: format!("invalid BuildContext from build.setOrigin: {err}"),
            })?;
        if let Ok(mut guard) = self.inner.session.lock() {
            guard.confirmed_build = BuildSpec {
                dimension: Some(ctx.dimension.clone()),
                origin: Some(ctx.origin),
            };
        }
        Ok(ctx)
    }

    fn send_null_command(&self, method: &str, params: Value) -> Result<(), Error> {
        let result = self.send_raw_request(method, params)?;
        if !result.is_null() {
            return Err(Error::ProtocolViolation {
                message: format!("expected null result from {method}, got {result}"),
            });
        }
        Ok(())
    }

    fn send_fast_notification(&self, method: &str, params: Value) -> Result<(), Error> {
        let (conn, epoch) = self.ensure_connected()?;
        conn.send_notification(method, params)?;
        if let Ok(mut guard) = self.inner.session.lock()
            && !guard.unflushed_fast_epochs.contains(&epoch)
        {
            guard.unflushed_fast_epochs.push(epoch);
        }
        Ok(())
    }

    /// Sets a block at `(x, y, z)` in `DEBUG` mode (waits for `result: null` acknowledgement).
    pub fn set_block(
        &self,
        x: i64,
        y: i64,
        z: i64,
        spec: impl Into<BlockSpec>,
    ) -> Result<(), Error> {
        let spec = spec.into();
        let req = set_block_request(0, x, y, z, &spec);
        self.send_null_command(&req.method, req.params)
    }

    /// Sets a block at `(x, y, z)` in `FAST` mode (JSON-RPC notification without waiting).
    pub fn set_block_fast(
        &self,
        x: i64,
        y: i64,
        z: i64,
        spec: impl Into<BlockSpec>,
    ) -> Result<(), Error> {
        let spec = spec.into();
        let notif = set_block_notification(x, y, z, &spec);
        self.send_fast_notification(&notif.method, notif.params)
    }

    /// Reads the block at `(x, y, z)` and returns its canonical [`BlockValue`].
    pub fn get_block(&self, x: i64, y: i64, z: i64) -> Result<BlockValue, Error> {
        let req = get_block_request(0, x, y, z);
        let result = self.send_raw_request(&req.method, req.params)?;
        serde_json::from_value(result).map_err(|err| Error::ProtocolViolation {
            message: format!("invalid BlockValue from world.getBlock: {err}"),
        })
    }

    /// Fills a cuboid region `[(x1, y1, z1)..=(x2, y2, z2)]` in `DEBUG` mode
    /// (waits for `result: null` acknowledgement).
    #[allow(clippy::too_many_arguments)]
    pub fn set_blocks(
        &self,
        x1: i64,
        y1: i64,
        z1: i64,
        x2: i64,
        y2: i64,
        z2: i64,
        spec: impl Into<BlockSpec>,
    ) -> Result<(), Error> {
        let spec = spec.into();
        let req = set_blocks_request(0, x1, y1, z1, x2, y2, z2, &spec);
        self.send_null_command(&req.method, req.params)
    }

    /// Fills a cuboid region `[(x1, y1, z1)..=(x2, y2, z2)]` in `FAST` mode
    /// (JSON-RPC notification without waiting).
    #[allow(clippy::too_many_arguments)]
    pub fn set_blocks_fast(
        &self,
        x1: i64,
        y1: i64,
        z1: i64,
        x2: i64,
        y2: i64,
        z2: i64,
        spec: impl Into<BlockSpec>,
    ) -> Result<(), Error> {
        let spec = spec.into();
        let notif = set_blocks_notification(x1, y1, z1, x2, y2, z2, &spec);
        self.send_fast_notification(&notif.method, notif.params)
    }

    /// Reads a bounded cuboid region `[(x1, y1, z1)..=(x2, y2, z2)]` in wire scan order
    /// (`x` outer, `y` middle, `z` inner ascending).
    pub fn get_blocks(
        &self,
        x1: i64,
        y1: i64,
        z1: i64,
        x2: i64,
        y2: i64,
        z2: i64,
    ) -> Result<Vec<BlockValue>, Error> {
        let req = get_blocks_request(0, x1, y1, z1, x2, y2, z2);
        let result = self.send_raw_request(&req.method, req.params)?;
        serde_json::from_value(result).map_err(|err| Error::ProtocolViolation {
            message: format!("invalid BlockValue array from world.getBlocks: {err}"),
        })
    }

    /// Posts a chat message via `chat.post` (waits for `result: null` acknowledgement).
    pub fn post_to_chat(&self, message: &str) -> Result<(), Error> {
        let req = post_to_chat_request(0, message);
        self.send_null_command(&req.method, req.params)
    }

    /// Fetches and validates the live server block/entity/particle registry via `catalog.get`.
    pub fn get_catalog(&self) -> Result<Catalog, Error> {
        let expected_hash = self.hello().catalog_hash;
        let req = catalog_get_request(0);
        let result = self.send_raw_request(&req.method, req.params)?;
        Catalog::from_wire_value(result, expected_hash.as_deref())
    }

    /// Resolves the live server catalog using `cache`, fetching over the wire on a miss
    /// (or whenever `force_refresh` is `true`) and persisting valid results to disk.
    pub fn get_catalog_cached(
        &self,
        cache: &CatalogCache,
        force_refresh: bool,
    ) -> Result<CachedCatalog, Error> {
        let advertised_hash = self.hello().catalog_hash.ok_or_else(|| Error::Catalog {
            message: "server hello did not advertise a catalogHash".to_owned(),
        })?;
        if !force_refresh && let Some(catalog) = cache.load(&advertised_hash) {
            return Ok(CachedCatalog {
                catalog,
                source: CatalogSource::Cache,
            });
        }
        let catalog = self.get_catalog()?;
        cache.save(&catalog)?;
        Ok(CachedCatalog {
            catalog,
            source: CatalogSource::Network,
        })
    }

    /// Sends `connection.flush` and returns a [`FlushReport`] describing excluded prior epochs.
    pub fn flush_with_report(&self) -> Result<FlushReport, Error> {
        let (conn, epoch) = self.ensure_connected()?;
        let req = flush_request(0);
        let result = conn.send_request(&req.method, req.params)?;
        if !result.is_null() {
            return Err(Error::ProtocolViolation {
                message: format!("expected null result from connection.flush, got {result}"),
            });
        }
        let mut guard = self.inner.session.lock().map_err(|_| Error::Closed)?;
        let excluded_epochs: Vec<u64> = guard
            .unflushed_fast_epochs
            .iter()
            .copied()
            .filter(|&e| e != epoch)
            .collect();
        guard.unflushed_fast_epochs.clear();
        let reconnected_since_previous_flush =
            guard.last_flush_epoch.is_some_and(|prev| prev != epoch);
        guard.last_flush_epoch = Some(epoch);
        Ok(FlushReport {
            epoch,
            excluded_epochs,
            reconnected_since_previous_flush,
        })
    }

    /// Sends `connection.flush` and waits for prior commands on this connection to settle.
    pub fn flush(&self) -> Result<(), Error> {
        self.flush_with_report().map(|_| ())
    }

    /// Sends an arbitrary JSON-RPC request on the active (or auto-reconnected) connection.
    pub fn send_raw_request(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.send_raw_request_with_timeout(method, params, None)
    }

    /// Sends an arbitrary JSON-RPC request with a custom receive-idle timeout override.
    pub fn send_raw_request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, Error> {
        let (conn, _epoch) = self.ensure_connected()?;
        conn.send_request_with_timeout(method, params, timeout)
    }

    /// Closes the client connection and marks any pending requests as `CompletionUnknown`.
    pub fn close(&self) -> Result<(), Error> {
        let conn = {
            let mut guard = self.inner.session.lock().map_err(|_| Error::Closed)?;
            guard.closed_by_user = true;
            self.inner.session_cv.notify_all();
            guard.connection.take()
        };
        if let Some(conn) = conn {
            conn.close();
        }
        Ok(())
    }
}

fn build_hello_params(
    config: &ClientConfig,
    token: Option<Secret>,
    build: Option<BuildSpec>,
) -> Result<Value, Error> {
    let hello_params = HelloParams {
        protocol: config.protocol_version,
        client: config.client_info.clone(),
        auth: token.map(AuthWireParams::new),
        build,
    };
    serde_json::to_value(&hello_params).map_err(|err| Error::ProtocolViolation {
        message: format!("failed to serialize hello params: {err}"),
    })
}

fn run_pairing(
    config: &ClientConfig,
    connector: &dyn TransportConnector,
    handler: &dyn Fn(&PairingPrompt),
) -> Result<Secret, Error> {
    let mut pair_conn = Connection::open(
        1,
        connector,
        &config.host,
        config.port,
        Arc::clone(&config.clock),
        config.response_timeout,
        config.on_local_failure.clone(),
        config.on_event.clone(),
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
                1,
                connector,
                &config.host,
                config.port,
                Arc::clone(&config.clock),
                config.response_timeout,
                config.on_local_failure.clone(),
                config.on_event.clone(),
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
                    1,
                    connector,
                    &config.host,
                    config.port,
                    Arc::clone(&config.clock),
                    config.response_timeout,
                    config.on_local_failure.clone(),
                    config.on_event.clone(),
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

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn jittered_backoff_ms(base_ms: u64, now_ms: u64, attempt: usize) -> u64 {
    if base_ms == 0 {
        return 0;
    }
    let mix = now_ms ^ (attempt as u64).wrapping_mul(2_654_435_761);
    let permille = 750 + (mix % 251);
    base_ms.saturating_mul(permille) / 1000
}

fn cause_without_secrets(raw: &str) -> String {
    raw.to_owned()
}

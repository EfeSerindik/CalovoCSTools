//! Steam CM (Connection Manager) WebSocket client.
//!
//! Rust port of `SteamCmClient.cs`: connects to the CM websocket list, logs on
//! with a Steam refresh token and a deterministic machine id, handles protobuf
//! envelopes, `EMsgMulti` (gzip) packets, service method calls, heartbeats,
//! and Game Coordinator (GC) messages.

use crate::i18n::{t, tf};
use crate::util::{SteamProtoReader, SteamProtoWriter};
use flate2::read::GzDecoder;
use futures_util::{SinkExt, StreamExt};
use rand::{Rng, RngCore};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, Mutex as TokioMutex};
use tokio_tungstenite::tungstenite::Message;

// ===================== Constants =====================

const PROTO_MASK: u32 = 0x8000_0000;
const JOB_ID_NONE: u64 = u64::MAX;
const PROTOCOL_VERSION: u32 = 65580;
const LOGON_ID: u32 = 0xA1A2_A3A4;
const CLIENT_OS_WINDOWS_10: u32 = 16;
const REQUEST_TIMEOUT_MS: u64 = 15_000;
const CONNECT_TIMEOUT_MS: u64 = 10_000;

pub const EMSG_MULTI: u32 = 1;
pub const EMSG_SERVICE_METHOD_CALL_FROM_CLIENT: u32 = 151;
pub const EMSG_CLIENT_HEART_BEAT: u32 = 703;
pub const EMSG_CLIENT_LOG_OFF: u32 = 706;
pub const EMSG_CLIENT_LOG_ON_RESPONSE: u32 = 751;
pub const EMSG_CLIENT_LOGGED_OFF: u32 = 757;
pub const EMSG_CLIENT_LOGON: u32 = 5514;
pub const EMSG_CLIENT_GAMES_PLAYED_WITH_DATA_BLOB: u32 = 5410;
pub const EMSG_CLIENT_TO_GC: u32 = 5452;
pub const EMSG_CLIENT_FROM_GC: u32 = 5453;

const MAX_CACHED_GC_MESSAGES_PER_KEY: usize = 8;
const MAX_CACHED_GC_MESSAGE_KEYS: usize = 64;

// ===================== EResult =====================

/// Steam `EResult`. A newtype so unknown values are preserved, matching the
/// C# `(SteamEresult)response.Result` cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SteamEresult(pub i32);

impl SteamEresult {
    pub const OK: Self = Self(1);
    pub const INVALID_PASSWORD: Self = Self(5);
    pub const LOGGED_IN_ELSEWHERE: Self = Self(6);
    pub const INVALID_PARAM: Self = Self(8);
    pub const ACCESS_DENIED: Self = Self(15);
    pub const REVOKED: Self = Self(26);
    pub const EXPIRED: Self = Self(27);
    pub const LOGON_SESSION_REPLACED: Self = Self(34);
    pub const ALREADY_LOGGED_IN_ELSEWHERE: Self = Self(50);
    pub const ACCOUNT_LOGON_DENIED: Self = Self(63);

    pub const fn as_i32(self) -> i32 {
        self.0
    }
    pub const fn is_ok(self) -> bool {
        self.0 == Self::OK.0
    }
}

impl From<i32> for SteamEresult {
    fn from(value: i32) -> Self {
        Self(value)
    }
}

impl fmt::Display for SteamEresult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// ===================== Errors =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmConflict {
    SessionReplaced,
    LoggedOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmErrorKind {
    TokenFailure,
    EResult,
    SessionConflict(CmConflict),
    Timeout,
    ConnectionClosed,
    Protocol,
    Other,
}

#[derive(Debug, Clone)]
pub struct CmError {
    pub kind: CmErrorKind,
    pub message: String,
    pub result: Option<i32>,
    pub conflict: Option<CmConflict>,
}

impl CmError {
    fn make(kind: CmErrorKind, message: String) -> Self {
        Self { kind, message, result: None, conflict: None }
    }
    pub fn other(message: impl Into<String>) -> Self {
        Self::make(CmErrorKind::Other, message.into())
    }
    pub fn timeout() -> Self {
        Self::make(CmErrorKind::Timeout, "timeout".to_string())
    }
    pub fn timeout_with(message: impl Into<String>) -> Self {
        Self::make(CmErrorKind::Timeout, message.into())
    }
    pub fn connection_closed() -> Self {
        Self::make(CmErrorKind::ConnectionClosed, t("Cm_Error_ConnectionClosed"))
    }
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::make(CmErrorKind::Protocol, message.into())
    }
    pub fn is_timeout(&self) -> bool {
        self.kind == CmErrorKind::Timeout
    }
    pub fn is_token_failure(&self) -> bool {
        matches!(self.result, Some(5 | 8 | 15 | 26 | 27 | 63))
    }
    pub fn conflict(&self) -> Option<CmConflict> {
        self.conflict
    }
}

impl fmt::Display for CmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CmError {}

pub type CmResult<T> = Result<T, CmError>;

/// Helper for callers using `anyhow::Error`: tests whether the error is a CM timeout.
pub fn is_timeout_error(err: &anyhow::Error) -> bool {
    err.downcast_ref::<CmError>().is_some_and(|e| e.is_timeout())
}

/// Helper for callers using `anyhow::Error`: extracts the CM session-conflict marker.
pub fn cm_conflict_of(err: &anyhow::Error) -> Option<CmConflict> {
    err.downcast_ref::<CmError>().and_then(|e| e.conflict)
}

fn steam_cm_error(result: i32) -> CmError {
    let message = match result {
        26 => t("Cm_Error_TokenRevoked"),
        27 => t("Cm_Error_TokenExpired"),
        5 | 8 | 15 | 63 => t("Cm_Error_TokenRejected"),
        r => tf("Cm_Error_LogOnFailed_Format", &[r.to_string()]),
    };
    let kind = if matches!(result, 5 | 8 | 15 | 26 | 27 | 63) {
        CmErrorKind::TokenFailure
    } else {
        CmErrorKind::EResult
    };
    CmError { kind, message, result: Some(result), conflict: None }
}

// ===================== Public message types =====================

#[derive(Debug, Clone)]
pub struct SteamGcClientMessage {
    pub app_id: u32,
    pub message_type: u32,
    pub payload: Vec<u8>,
}

pub type GcMessageTap = Arc<dyn Fn(&SteamGcClientMessage) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct ServiceMethodResponse {
    pub result: i32,
    pub error_message: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct LogonResponse {
    result: i32,
    heartbeat_seconds: i32,
}

// ===================== Internal state =====================

struct GcWaiterEntry {
    id: u64,
    tx: oneshot::Sender<CmResult<SteamGcClientMessage>>,
}

struct GcState {
    waiters: HashMap<String, GcWaiterEntry>,
    cache: HashMap<String, VecDeque<SteamGcClientMessage>>,
    cacheable: HashSet<String>,
    next_id: u64,
}

impl GcState {
    fn new() -> Self {
        Self {
            waiters: HashMap::new(),
            cache: HashMap::new(),
            cacheable: HashSet::new(),
            next_id: 1,
        }
    }

    fn dequeue_cached(&mut self, key: &str) -> Option<SteamGcClientMessage> {
        if let Some(queue) = self.cache.get_mut(key) {
            if let Some(msg) = queue.pop_front() {
                if queue.is_empty() {
                    self.cache.remove(key);
                }
                return Some(msg);
            }
        }
        None
    }

    fn enqueue_cached(&mut self, key: String, message: SteamGcClientMessage) {
        if !self.cache.contains_key(&key) {
            if self.cache.len() >= MAX_CACHED_GC_MESSAGE_KEYS {
                return;
            }
            self.cache.insert(key.clone(), VecDeque::new());
        }
        if let Some(queue) = self.cache.get_mut(&key) {
            while queue.len() >= MAX_CACHED_GC_MESSAGES_PER_KEY {
                queue.pop_front();
            }
            queue.push_back(message);
        }
    }
}

fn gc_waiter_key(app_id: u32, msg_type: u32) -> String {
    format!("{}:{}", app_id, msg_type)
}

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;

struct CmInner {
    http: reqwest::Client,
    writer: TokioMutex<Option<WsSink>>,
    connected: AtomicBool,
    steam_id: AtomicU64,
    session_id: AtomicI32,
    current_job_id: AtomicU64,
    jobs: StdMutex<HashMap<u64, oneshot::Sender<CmResult<ServiceMethodResponse>>>>,
    logon_response: StdMutex<Option<oneshot::Sender<CmResult<LogonResponse>>>>,
    gc_state: StdMutex<GcState>,
    gc_tap: StdMutex<Option<GcMessageTap>>,
    gc_broadcast: broadcast::Sender<SteamGcClientMessage>,
    heartbeat_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    receive_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl CmInner {
    fn new(http: reqwest::Client) -> Self {
        let initial_job_id: u64 = rand::thread_rng().gen_range(1..i32::MAX as u64);
        let (gc_broadcast, _) = broadcast::channel(256);
        Self {
            http,
            writer: TokioMutex::new(None),
            connected: AtomicBool::new(false),
            steam_id: AtomicU64::new(0),
            session_id: AtomicI32::new(0),
            current_job_id: AtomicU64::new(initial_job_id),
            jobs: StdMutex::new(HashMap::new()),
            logon_response: StdMutex::new(None),
            gc_state: StdMutex::new(GcState::new()),
            gc_tap: StdMutex::new(None),
            gc_broadcast,
            heartbeat_task: StdMutex::new(None),
            receive_task: StdMutex::new(None),
        }
    }

    fn next_job_id(&self) -> u64 {
        let mut job_id = self
            .current_job_id
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        if job_id == JOB_ID_NONE {
            job_id = self
                .current_job_id
                .fetch_add(1, Ordering::SeqCst)
                .wrapping_add(1);
        }
        job_id
    }

    async fn send_protobuf_message(
        &self,
        emsg: u32,
        body: &[u8],
        target_job_name: Option<&str>,
        job_id_source: Option<u64>,
        realm: Option<u32>,
        routing_app_id: Option<u32>,
    ) -> CmResult<()> {
        if !self.connected.load(Ordering::SeqCst) {
            return Err(CmError::other(t("Cm_Error_NotConnected")));
        }

        let steam_id = self.steam_id.load(Ordering::SeqCst);
        let session_id = self.session_id.load(Ordering::SeqCst);

        let mut header = SteamProtoWriter::new();
        header.write_fixed64(1, steam_id);
        header.write_int32(2, session_id);
        header.write_fixed64(10, job_id_source.unwrap_or(JOB_ID_NONE));
        header.write_fixed64(11, JOB_ID_NONE);
        if let Some(app_id) = routing_app_id {
            header.write_uint32(3, app_id);
        }
        if let Some(name) = target_job_name {
            if !name.trim().is_empty() {
                header.write_string(12, name);
            }
        }
        if let Some(r) = realm {
            header.write_uint32(32, r);
        }
        let header_bytes = header.into_bytes();

        let mut packet = Vec::with_capacity(8 + header_bytes.len() + body.len());
        packet.extend_from_slice(&(emsg | PROTO_MASK).to_le_bytes());
        packet.extend_from_slice(&(header_bytes.len() as u32).to_le_bytes());
        packet.extend_from_slice(&header_bytes);
        packet.extend_from_slice(body);

        let mut guard = self.writer.lock().await;
        let Some(sink) = guard.as_mut() else {
            return Err(CmError::other(t("Cm_Error_NotConnected")));
        };
        sink.send(Message::Binary(packet.into()))
            .await
            .map_err(|e| CmError::other(e.to_string()))
    }

    async fn send_service_method(
        &self,
        method: &str,
        request_body: &[u8],
        realm: Option<u32>,
    ) -> CmResult<ServiceMethodResponse> {
        let job_id = self.next_job_id();
        let (tx, rx) = oneshot::channel();
        {
            let mut jobs = self.jobs.lock().unwrap();
            if jobs.insert(job_id, tx).is_some() {
                return Err(CmError::other(t("Cm_Error_RequestQueueFailed")));
            }
        }

        if let Err(e) = self
            .send_protobuf_message(
                EMSG_SERVICE_METHOD_CALL_FROM_CLIENT,
                request_body,
                Some(method),
                Some(job_id),
                realm,
                None,
            )
            .await
        {
            self.jobs.lock().unwrap().remove(&job_id);
            return Err(e);
        }

        let result = tokio::time::timeout(Duration::from_millis(REQUEST_TIMEOUT_MS), rx).await;
        self.jobs.lock().unwrap().remove(&job_id);
        match result {
            Err(_) => Err(CmError::timeout()),
            Ok(Err(_)) => Err(CmError::connection_closed()),
            Ok(Ok(response)) => response,
        }
    }

    fn fail_pending_requests(&self, err: CmError) {
        let logon_tx = self.logon_response.lock().unwrap().take();
        if let Some(tx) = logon_tx {
            let _ = tx.send(Err(err.clone()));
        }

        let jobs: Vec<_> = {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.drain().map(|(_, tx)| tx).collect()
        };
        for tx in jobs {
            let _ = tx.send(Err(err.clone()));
        }

        let waiters: Vec<_> = {
            let mut gc = self.gc_state.lock().unwrap();
            let waiters = gc.waiters.drain().map(|(_, w)| w.tx).collect();
            gc.cache.clear();
            waiters
        };
        for tx in waiters {
            let _ = tx.send(Err(err.clone()));
        }
    }

    fn handle_net_message(&self, packet: &[u8]) -> CmResult<()> {
        if packet.len() < 8 {
            return Ok(());
        }

        let raw_msg = u32::from_le_bytes(packet[0..4].try_into().unwrap());
        let emsg = raw_msg & !PROTO_MASK;
        let is_proto = (raw_msg & PROTO_MASK) != 0;

        if !is_proto {
            if emsg == EMSG_CLIENT_LOG_ON_RESPONSE {
                if let Some(tx) = self.logon_response.lock().unwrap().take() {
                    let _ = tx.send(Err(CmError::other(t("Cm_Error_NonProtobufLogon"))));
                }
            }
            return Ok(());
        }

        let header_length = i32::from_le_bytes(packet[4..8].try_into().unwrap());
        if header_length < 0 || packet.len() < 8 + header_length as usize {
            return Ok(());
        }

        let header_bytes = &packet[8..8 + header_length as usize];
        let header = decode_proto_header(header_bytes).map_err(CmError::protocol)?;
        let body = &packet[8 + header_length as usize..];

        if let Some(session_id) = header.client_session_id {
            if session_id != 0 {
                self.session_id.store(session_id, Ordering::SeqCst);
            }
        }
        if let Some(steam_id) = header.steam_id {
            if steam_id != 0 {
                self.steam_id.store(steam_id, Ordering::SeqCst);
            }
        }

        if emsg == EMSG_MULTI {
            return self.process_multi(body);
        }

        if let Some(target) = header.job_id_target {
            if target != JOB_ID_NONE {
                let sender = self.jobs.lock().unwrap().remove(&target);
                if let Some(tx) = sender {
                    // proto defines optional int32 eresult = 13 [default = 2] (Fail)
                    let _ = tx.send(Ok(ServiceMethodResponse {
                        result: header.result.unwrap_or(2),
                        error_message: header.error_message,
                        body: body.to_vec(),
                    }));
                    return Ok(());
                }
            }
        }

        match emsg {
            EMSG_CLIENT_LOG_ON_RESPONSE => {
                let response = decode_logon_response(body).map_err(CmError::protocol)?;
                if let Some(tx) = self.logon_response.lock().unwrap().take() {
                    let _ = tx.send(Ok(response));
                }
            }
            EMSG_CLIENT_LOGGED_OFF => {
                let err = self.create_logged_off_error(body)?;
                self.fail_pending_requests(err);
            }
            EMSG_CLIENT_FROM_GC => {
                self.handle_gc_client_message(body)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn create_logged_off_error(&self, body: &[u8]) -> CmResult<CmError> {
        let reason = decode_logged_off_eresult(body)?;
        if matches!(reason, Some(6) | Some(34) | Some(50)) {
            Ok(CmError {
                kind: CmErrorKind::SessionConflict(CmConflict::SessionReplaced),
                message: t("Cm_Error_SessionReplaced"),
                result: reason,
                conflict: Some(CmConflict::SessionReplaced),
            })
        } else {
            let mut message = t("Cm_Error_AccountLoggedOff");
            if let Some(r) = reason {
                message.push_str(&tf("Cm_Error_EresultSuffix_Format", &[r.to_string()]));
            }
            Ok(CmError {
                kind: CmErrorKind::SessionConflict(CmConflict::LoggedOff),
                message,
                result: reason,
                conflict: Some(CmConflict::LoggedOff),
            })
        }
    }

    fn handle_gc_client_message(&self, body: &[u8]) -> CmResult<()> {
        let mut reader = SteamProtoReader::new(body);
        let mut app_id: Option<u32> = None;
        let mut raw_msg_type: Option<u32> = None;
        let mut payload: Option<Vec<u8>> = None;

        while let Some((field, wire_type)) =
            reader.try_read_tag().map_err(CmError::protocol)?
        {
            match field {
                1 => {
                    app_id = Some(
                        reader.read_varint(wire_type).map_err(CmError::protocol)? as u32,
                    )
                }
                2 => {
                    raw_msg_type = Some(
                        reader.read_varint(wire_type).map_err(CmError::protocol)? as u32,
                    )
                }
                3 => {
                    payload = Some(
                        reader
                            .read_length_delimited(wire_type)
                            .map_err(CmError::protocol)?,
                    )
                }
                _ => reader.skip(wire_type).map_err(CmError::protocol)?,
            }
        }

        let (Some(app_id), Some(raw_msg_type), Some(payload)) =
            (app_id, raw_msg_type, payload)
        else {
            return Ok(());
        };

        let msg_type = raw_msg_type & !PROTO_MASK;
        let (message_body, gc_client_session_id) =
            extract_gc_message_body(raw_msg_type, &payload);
        if let Some(session_id) = gc_client_session_id {
            if session_id > 0 {
                self.session_id.store(session_id, Ordering::SeqCst);
            }
        }

        let message = SteamGcClientMessage { app_id, message_type: msg_type, payload: message_body };

        let tap = self.gc_tap.lock().unwrap().clone();
        if let Some(tap) = tap {
            tap(&message);
        }
        let _ = self.gc_broadcast.send(message.clone());

        let key = gc_waiter_key(app_id, msg_type);
        let mut gc = self.gc_state.lock().unwrap();
        if let Some(waiter) = gc.waiters.remove(&key) {
            drop(gc);
            let _ = waiter.tx.send(Ok(message));
        } else if gc.cacheable.contains(&key) {
            gc.enqueue_cached(key, message);
        }
        Ok(())
    }

    fn process_multi(&self, body: &[u8]) -> CmResult<()> {
        let mut reader = SteamProtoReader::new(body);
        let mut unzipped_size: u32 = 0;
        let mut payload: Option<Vec<u8>> = None;

        while let Some((field, wire_type)) =
            reader.try_read_tag().map_err(CmError::protocol)?
        {
            match field {
                1 => {
                    unzipped_size = reader
                        .read_varint(wire_type)
                        .map_err(CmError::protocol)? as u32;
                }
                2 => {
                    payload = Some(
                        reader
                            .read_length_delimited(wire_type)
                            .map_err(CmError::protocol)?,
                    );
                }
                _ => reader.skip(wire_type).map_err(CmError::protocol)?,
            }
        }

        let Some(mut payload) = payload else {
            return Ok(());
        };

        if unzipped_size > 0 {
            let mut decoder = GzDecoder::new(&payload[..]);
            let mut output = Vec::with_capacity(unzipped_size as usize);
            decoder
                .read_to_end(&mut output)
                .map_err(|e| CmError::other(e.to_string()))?;
            payload = output;
        }

        let mut offset = 0usize;
        while offset + 4 <= payload.len() {
            let size = i32::from_le_bytes(payload[offset..offset + 4].try_into().unwrap());
            offset += 4;
            if size < 0 {
                break;
            }
            let size = size as usize;
            if offset + size > payload.len() {
                break;
            }
            self.handle_net_message(&payload[offset..offset + size])?;
            offset += size;
        }
        Ok(())
    }
}

// ===================== GC waiter handle =====================

/// A registered GC message wait. Registration happens when this value is
/// created (matching the C# `WaitForGcMessageAsync` starting synchronously),
/// and the timeout budget is measured from creation time. The waiter is removed
/// on drop, so cancellation / timeouts never leak a waiter or consume messages.
pub struct GcWaiter {
    inner: Arc<CmInner>,
    key: String,
    id: u64,
    registered: bool,
    rx: Option<oneshot::Receiver<CmResult<SteamGcClientMessage>>>,
    cached: Option<SteamGcClientMessage>,
    created: Instant,
}

impl GcWaiter {
    /// Wait for the message with `timeout` measured from registration time.
    pub async fn wait(mut self, timeout: Duration) -> CmResult<SteamGcClientMessage> {
        if let Some(msg) = self.cached.take() {
            return Ok(msg);
        }
        let Some(mut rx) = self.rx.take() else {
            return Err(CmError::connection_closed());
        };
        // A message that already arrived wins even if the time budget has passed.
        match rx.try_recv() {
            Ok(result) => return result,
            Err(oneshot::error::TryRecvError::Closed) => {
                return Err(CmError::connection_closed())
            }
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        let elapsed = self.created.elapsed();
        let Some(remaining) = timeout.checked_sub(elapsed) else {
            return Err(CmError::timeout());
        };
        match tokio::time::timeout(remaining, &mut rx).await {
            Err(_) => Err(CmError::timeout()),
            Ok(Err(_)) => Err(CmError::connection_closed()),
            Ok(Ok(result)) => result,
        }
    }
}

impl Drop for GcWaiter {
    fn drop(&mut self) {
        if self.registered {
            let mut gc = self.inner.gc_state.lock().unwrap();
            let is_current = gc
                .waiters
                .get(&self.key)
                .map(|w| w.id == self.id)
                .unwrap_or(false);
            if is_current {
                gc.waiters.remove(&self.key);
            }
        }
    }
}

// ===================== SteamCmClient =====================

pub struct SteamCmClient {
    inner: Arc<CmInner>,
}

impl SteamCmClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self::with_http_client(http)
    }

    pub fn with_http_client(http: reqwest::Client) -> Self {
        Self { inner: Arc::new(CmInner::new(http)) }
    }

    // ---------- Connection ----------

    async fn get_cm_servers(&self) -> CmResult<Vec<String>> {
        const URL: &str = "https://api.steampowered.com/ISteamDirectory/GetCMListForConnect/v0001/?format=json&cellid=0&cmtype=websockets";

        let response = self
            .inner
            .http
            .get(URL)
            .send()
            .await
            .map_err(|e| CmError::other(e.to_string()))?;
        let response = response
            .error_for_status()
            .map_err(|e| CmError::other(e.to_string()))?;
        let document: serde_json::Value = response
            .json()
            .await
            .map_err(|e| CmError::other(e.to_string()))?;

        let server_list = document
            .get("response")
            .and_then(|r| r.get("serverlist"))
            .and_then(|s| s.as_array())
            .ok_or_else(|| CmError::other(t("Cm_Error_ServerListMalformed")))?;

        let mut entries: Vec<(f64, String)> = Vec::new();
        for server in server_list {
            let ty = server.get("type").and_then(|v| v.as_str());
            let realm = server.get("realm").and_then(|v| v.as_str());
            if ty != Some("websockets") || realm != Some("steamglobal") {
                continue;
            }
            let load = server
                .get("wtd_load")
                .and_then(|v| v.as_f64())
                .unwrap_or(f64::MAX);
            let endpoint = server
                .get("endpoint")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if endpoint.trim().is_empty() {
                continue;
            }
            entries.push((load, endpoint));
        }
        entries.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let servers: Vec<String> = entries.into_iter().map(|(_, e)| e).collect();
        if servers.is_empty() {
            Err(CmError::other(t("Cm_Error_NoWebSocketServers")))
        } else {
            Ok(servers)
        }
    }

    async fn connect_endpoint(&self, endpoint: &str) -> CmResult<()> {
        let url = format!("wss://{}/cmsocket/", endpoint);
        let ws = match tokio::time::timeout(
            Duration::from_millis(CONNECT_TIMEOUT_MS),
            tokio_tungstenite::connect_async(url.as_str()),
        )
        .await
        {
            Err(_) => {
                return Err(CmError::timeout_with(tf(
                    "Cm_Error_ConnectTimeout_Format",
                    &[endpoint.to_string()],
                )))
            }
            Ok(Err(e)) => return Err(CmError::other(e.to_string())),
            Ok(Ok((ws, _response))) => ws,
        };

        let (sink, stream) = ws.split();
        {
            let mut writer = self.inner.writer.lock().await;
            *writer = Some(sink);
        }
        self.inner.connected.store(true, Ordering::SeqCst);

        let inner = self.inner.clone();
        let handle = tokio::spawn(async move {
            receive_loop(inner, stream).await;
        });
        {
            let mut slot = self.inner.receive_task.lock().unwrap();
            if let Some(old) = slot.take() {
                old.abort();
            }
            *slot = Some(handle);
        }
        Ok(())
    }

    async fn disconnect_socket(&self) {
        self.inner.connected.store(false, Ordering::SeqCst);
        if let Some(handle) = self.inner.receive_task.lock().unwrap().take() {
            handle.abort();
        }
        let sink = { self.inner.writer.lock().await.take() };
        if let Some(mut sink) = sink {
            let _ = tokio::time::timeout(Duration::from_secs(2), sink.close()).await;
        }
        self.inner.fail_pending_requests(CmError::connection_closed());
    }

    async fn logon(&self, refresh_token: &str) -> CmResult<()> {
        let (tx, rx) = oneshot::channel();
        *self.inner.logon_response.lock().unwrap() = Some(tx);

        let steam_id = self.inner.steam_id.load(Ordering::SeqCst);
        let body = encode_client_logon(refresh_token, steam_id);
        self.inner
            .send_protobuf_message(EMSG_CLIENT_LOGON, &body, None, None, None, None)
            .await?;

        let logon = match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Err(_) => return Err(CmError::timeout()),
            Ok(Err(_)) => return Err(CmError::connection_closed()),
            Ok(Ok(result)) => result?,
        };

        if logon.result != SteamEresult::OK.0 {
            return Err(steam_cm_error(logon.result));
        }

        if logon.heartbeat_seconds > 0 {
            if let Some(old) = self.inner.heartbeat_task.lock().unwrap().take() {
                old.abort();
            }
            let interval = Duration::from_secs(logon.heartbeat_seconds as u64);
            let weak: Weak<CmInner> = Arc::downgrade(&self.inner);
            let handle = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(interval).await;
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    if !inner.connected.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = inner
                        .send_protobuf_message(
                            EMSG_CLIENT_HEART_BEAT,
                            &[],
                            None,
                            None,
                            None,
                            None,
                        )
                        .await;
                }
            });
            *self.inner.heartbeat_task.lock().unwrap() = Some(handle);
        }
        Ok(())
    }

    /// Connect to a CM from the directory list and log on with the Steam refresh token.
    pub async fn connect_and_logon(&self, refresh_token: &str, steam_id: &str) -> CmResult<()> {
        let steam_id64: u64 = steam_id
            .parse()
            .map_err(|e: std::num::ParseIntError| CmError::other(e.to_string()))?;
        self.inner.steam_id.store(steam_id64, Ordering::SeqCst);

        let servers = self.get_cm_servers().await?;
        let mut last_error: Option<CmError> = None;

        for server in servers.iter().take(8) {
            let attempt: CmResult<()> = async {
                self.connect_endpoint(server).await?;
                self.logon(refresh_token).await?;
                Ok(())
            }
            .await;

            match attempt {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if e.is_token_failure() {
                        return Err(e);
                    }
                    last_error = Some(e);
                    self.disconnect_socket().await;
                }
            }
        }

        let last_message = last_error.map(|e| e.message).unwrap_or_default();
        Err(CmError::other(tf(
            "Cm_Error_CannotConnect_Format",
            &[last_message],
        )))
    }

    /// Best-effort logoff + socket shutdown (C# `DisposeAsync`).
    pub async fn dispose(&self) {
        if let Some(handle) = self.inner.heartbeat_task.lock().unwrap().take() {
            handle.abort();
        }
        if self.inner.connected.load(Ordering::SeqCst) {
            let _ = self
                .inner
                .send_protobuf_message(EMSG_CLIENT_LOG_OFF, &[], None, None, None, None)
                .await;
        }
        self.disconnect_socket().await;
    }

    /// Alias for [`dispose`](Self::dispose).
    pub async fn disconnect(&self) {
        self.dispose().await;
    }

    // ---------- Service methods ----------

    /// Send an arbitrary service method call (`EMsgServiceMethodCallFromClient` 151)
    /// and wait up to 15 seconds for the response envelope.
    pub async fn send_service_method(
        &self,
        method: &str,
        request_body: &[u8],
        realm: Option<u32>,
    ) -> CmResult<ServiceMethodResponse> {
        self.inner.send_service_method(method, request_body, realm).await
    }

    pub async fn generate_access_token_for_app(&self, refresh_token: &str) -> CmResult<String> {
        let mut writer = SteamProtoWriter::new();
        writer.write_string(1, refresh_token);
        writer.write_fixed64(2, self.inner.steam_id.load(Ordering::SeqCst));
        writer.write_int32(3, 0);
        let request_body = writer.into_bytes();

        let response = self
            .inner
            .send_service_method(
                "Authentication.GenerateAccessTokenForApp#1",
                &request_body,
                Some(1),
            )
            .await?;

        ensure_ok(&response, &t("Cm_Error_GetAccessTokenFailed"))?;

        let access_token = decode_access_token_for_app_response(&response.body)
            .map_err(CmError::protocol)?;
        match access_token {
            Some(token) if !token.trim().is_empty() => Ok(token),
            _ => Err(CmError::other(t("Cm_Error_AccessTokenEmpty"))),
        }
    }

    /// `PublishedFile.Unsubscribe#1`. Returns the raw EResult without failing on non-OK.
    pub async fn unsubscribe_published_file(
        &self,
        published_file_id: u64,
        app_id: u32,
        list_type: i32,
    ) -> CmResult<SteamEresult> {
        let mut writer = SteamProtoWriter::new();
        writer.write_uint64(1, published_file_id);
        writer.write_uint32(2, list_type as u32);
        writer.write_int32(3, app_id as i32);
        writer.write_bool(4, true);
        let request_body = writer.into_bytes();

        let response = self
            .inner
            .send_service_method("PublishedFile.Unsubscribe#1", &request_body, None)
            .await?;
        Ok(SteamEresult(response.result))
    }

    /// `PublishedFile.AreFilesInSubscriptionList#1`.
    pub async fn is_published_file_subscribed(
        &self,
        published_file_id: u64,
        app_id: u32,
        list_type: i32,
    ) -> CmResult<bool> {
        let mut writer = SteamProtoWriter::new();
        writer.write_uint32(1, app_id);
        writer.write_fixed64(2, published_file_id);
        writer.write_uint32(3, list_type as u32);
        let request_body = writer.into_bytes();

        let response = self
            .inner
            .send_service_method(
                "PublishedFile.AreFilesInSubscriptionList#1",
                &request_body,
                None,
            )
            .await?;
        ensure_ok(&response, &t("Cm_Error_CheckSubscriptionFailed"))?;
        decode_are_files_in_subscription_list_response(&response.body, published_file_id)
            .map_err(CmError::protocol)
    }

    // ---------- Games played / GC ----------

    pub async fn set_games_played(&self, app_ids: &[u32]) -> CmResult<()> {
        let mut body = SteamProtoWriter::new();
        for &app_id in app_ids {
            let mut game = SteamProtoWriter::new();
            game.write_fixed64(2, app_id as u64);
            body.write_bytes(1, game.as_bytes());
        }
        body.write_uint32(2, CLIENT_OS_WINDOWS_10);
        let body = body.into_bytes();

        self.inner
            .send_protobuf_message(
                EMSG_CLIENT_GAMES_PLAYED_WITH_DATA_BLOB,
                &body,
                None,
                None,
                None,
                None,
            )
            .await
    }

    fn build_gc_protobuf_payload(&self, app_id: u32, msg_type: u32, payload: &[u8]) -> Vec<u8> {
        // Matches C# `_currentJobId++` (post-increment: uses the current value, then advances).
        let job_id = self.inner.current_job_id.fetch_add(1, Ordering::SeqCst);
        let steam_id = self.inner.steam_id.load(Ordering::SeqCst);
        let session_id = self.inner.session_id.load(Ordering::SeqCst);

        let mut header = SteamProtoWriter::new();
        header.write_fixed64(1, steam_id);
        if session_id != 0 {
            header.write_int32(2, session_id);
        }
        header.write_uint32(3, app_id);
        header.write_fixed64(10, job_id);
        let header_bytes = header.into_bytes();

        let mut packet = Vec::with_capacity(8 + header_bytes.len() + payload.len());
        packet.extend_from_slice(&(msg_type | PROTO_MASK).to_le_bytes());
        packet.extend_from_slice(&(header_bytes.len() as i32).to_le_bytes());
        packet.extend_from_slice(&header_bytes);
        packet.extend_from_slice(payload);
        packet
    }

    pub async fn send_gc_protobuf_message(
        &self,
        app_id: u32,
        msg_type: u32,
        payload: &[u8],
    ) -> CmResult<()> {
        let gc_payload = self.build_gc_protobuf_payload(app_id, msg_type, payload);
        let mut body = SteamProtoWriter::new();
        body.write_uint32(1, app_id);
        body.write_uint32(2, msg_type | PROTO_MASK);
        body.write_bytes(3, &gc_payload);
        let body = body.into_bytes();

        self.inner
            .send_protobuf_message(EMSG_CLIENT_TO_GC, &body, None, None, None, Some(app_id))
            .await
    }

    pub fn set_gc_message_tap(&self, tap: Option<GcMessageTap>) {
        *self.inner.gc_tap.lock().unwrap() = tap;
    }

    /// Subscribe to every GC message received by this client (including messages
    /// consumed by waiters / cached). Channel capacity is 256.
    pub fn subscribe_gc_messages(&self) -> broadcast::Receiver<SteamGcClientMessage> {
        self.inner.gc_broadcast.subscribe()
    }

    /// Register a GC waiter synchronously. Await it later with [`GcWaiter::wait`].
    pub fn begin_gc_wait(
        &self,
        app_id: u32,
        msg_type: u32,
        cache_unmatched: bool,
    ) -> CmResult<GcWaiter> {
        let key = gc_waiter_key(app_id, msg_type);
        let created = Instant::now();
        let mut gc = self.inner.gc_state.lock().unwrap();

        if cache_unmatched {
            gc.cacheable.insert(key.clone());
        }
        if let Some(message) = gc.dequeue_cached(&key) {
            return Ok(GcWaiter {
                inner: self.inner.clone(),
                key,
                id: 0,
                registered: false,
                rx: None,
                cached: Some(message),
                created,
            });
        }
        if gc.waiters.contains_key(&key) {
            return Err(CmError::other(t("Cm_Error_DuplicateGcWaiter")));
        }

        let id = gc.next_id;
        gc.next_id = gc.next_id.wrapping_add(1);
        let (tx, rx) = oneshot::channel();
        gc.waiters.insert(key.clone(), GcWaiterEntry { id, tx });
        drop(gc);

        Ok(GcWaiter {
            inner: self.inner.clone(),
            key,
            id,
            registered: true,
            rx: Some(rx),
            cached: None,
            created,
        })
    }

    pub async fn wait_for_gc_message(
        &self,
        app_id: u32,
        msg_type: u32,
        timeout: Duration,
        cache_unmatched: bool,
    ) -> CmResult<SteamGcClientMessage> {
        let waiter = self.begin_gc_wait(app_id, msg_type, cache_unmatched)?;
        waiter.wait(timeout).await
    }
}

impl Default for SteamCmClient {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SteamCmClient {
    fn drop(&mut self) {
        if let Some(handle) = self.inner.heartbeat_task.lock().unwrap().take() {
            handle.abort();
        }
        if let Some(handle) = self.inner.receive_task.lock().unwrap().take() {
            handle.abort();
        }
        self.inner.connected.store(false, Ordering::SeqCst);
    }
}

async fn receive_loop(
    inner: Arc<CmInner>,
    mut stream: futures_util::stream::SplitStream<WsStream>,
) {
    loop {
        let message = match stream.next().await {
            None => {
                inner.connected.store(false, Ordering::SeqCst);
                inner.fail_pending_requests(CmError::connection_closed());
                break;
            }
            Some(Err(e)) => {
                inner.connected.store(false, Ordering::SeqCst);
                inner.fail_pending_requests(CmError::other(e.to_string()));
                break;
            }
            Some(Ok(message)) => message,
        };

        match message {
            Message::Binary(data) => {
                if let Err(err) = inner.handle_net_message(&data) {
                    inner.fail_pending_requests(err);
                    break;
                }
            }
            Message::Close(_) => {
                inner.connected.store(false, Ordering::SeqCst);
                inner.fail_pending_requests(CmError::connection_closed());
                break;
            }
            _ => {}
        }
    }
}

fn ensure_ok(response: &ServiceMethodResponse, message: &str) -> CmResult<()> {
    if response.result != SteamEresult::OK.0 {
        return Err(CmError::other(tf(
            "Cm_Error_EnsureOk_Format",
            &[
                message.to_string(),
                response.result.to_string(),
                response.error_message.clone().unwrap_or_default(),
            ],
        )));
    }
    Ok(())
}

// ===================== Encode / decode helpers =====================

struct ProtoHeader {
    steam_id: Option<u64>,
    client_session_id: Option<i32>,
    #[allow(dead_code)]
    job_id_source: Option<u64>,
    job_id_target: Option<u64>,
    #[allow(dead_code)]
    target_job_name: Option<String>,
    result: Option<i32>,
    error_message: Option<String>,
}

fn decode_proto_header(body: &[u8]) -> Result<ProtoHeader, String> {
    let mut header = ProtoHeader {
        steam_id: None,
        client_session_id: None,
        job_id_source: None,
        job_id_target: None,
        target_job_name: None,
        result: None,
        error_message: None,
    };
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => header.steam_id = Some(reader.read_fixed64(wire_type)?),
            2 => header.client_session_id = Some(reader.read_varint(wire_type)? as u32 as i32),
            10 => header.job_id_source = Some(reader.read_fixed64(wire_type)?),
            11 => header.job_id_target = Some(reader.read_fixed64(wire_type)?),
            12 => header.target_job_name = Some(reader.read_string(wire_type)?),
            13 => header.result = Some(reader.read_varint(wire_type)? as u32 as i32),
            14 => header.error_message = Some(reader.read_string(wire_type)?),
            _ => reader.skip(wire_type)?,
        }
    }
    Ok(header)
}

fn decode_logon_response(body: &[u8]) -> Result<LogonResponse, String> {
    let mut response = LogonResponse { result: 2, heartbeat_seconds: 0 };
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        match field {
            1 => response.result = reader.read_varint(wire_type)? as u32 as i32,
            3 => response.heartbeat_seconds = reader.read_varint(wire_type)? as u32 as i32,
            _ => reader.skip(wire_type)?,
        }
    }
    Ok(response)
}

fn decode_access_token_for_app_response(body: &[u8]) -> Result<Option<String>, String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field == 1 {
            return Ok(Some(reader.read_string(wire_type)?));
        }
        reader.skip(wire_type)?;
    }
    Ok(None)
}

fn decode_are_files_in_subscription_list_response(
    body: &[u8],
    published_file_id: u64,
) -> Result<bool, String> {
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) = reader.try_read_tag()? {
        if field != 1 {
            reader.skip(wire_type)?;
            continue;
        }
        let nested_bytes = reader.read_length_delimited(wire_type)?;
        let mut nested = SteamProtoReader::new(&nested_bytes);
        let mut id: Option<u64> = None;
        let mut in_list = false;
        while let Some((nested_field, nested_wire)) = nested.try_read_tag()? {
            match nested_field {
                1 => id = Some(nested.read_fixed64(nested_wire)?),
                2 => in_list = nested.read_bool(nested_wire)?,
                _ => nested.skip(nested_wire)?,
            }
        }
        if id == Some(published_file_id) {
            return Ok(in_list);
        }
    }
    Ok(false)
}

fn decode_logged_off_eresult(body: &[u8]) -> CmResult<Option<i32>> {
    if body.is_empty() {
        return Ok(None);
    }
    let mut reader = SteamProtoReader::new(body);
    while let Some((field, wire_type)) =
        reader.try_read_tag().map_err(CmError::protocol)?
    {
        if field == 1 {
            return Ok(Some(
                reader.read_varint(wire_type).map_err(CmError::protocol)? as u32 as i32,
            ));
        }
        reader.skip(wire_type).map_err(CmError::protocol)?;
    }
    Ok(None)
}

fn encode_client_logon(refresh_token: &str, steam_id: u64) -> Vec<u8> {
    let mut writer = SteamProtoWriter::new();
    writer.write_uint32(1, PROTOCOL_VERSION);
    writer.write_string(6, "english");
    writer.write_uint32(7, CLIENT_OS_WINDOWS_10);
    writer.write_bool(8, true);
    let mut ip = SteamProtoWriter::new();
    ip.write_fixed32(1, LOGON_ID);
    writer.write_bytes(11, ip.as_bytes());
    writer.write_bytes(30, &create_machine_id(&steam_id.to_string()));
    writer.write_uint32(33, 2);
    writer.write_string(96, "unsub-all");
    writer.write_bool(102, true);
    writer.write_string(108, refresh_token);
    writer.into_bytes()
}

fn sha1_hex(value: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(value.as_bytes());
    hex::encode(hasher.finalize())
}

fn write_cstring(buffer: &mut Vec<u8>, value: &str) {
    buffer.extend_from_slice(value.as_bytes());
    buffer.push(0);
}

fn create_machine_id(account_identifier: &str) -> Vec<u8> {
    let mut stream: Vec<u8> = Vec::with_capacity(155);
    stream.push(0);
    write_cstring(&mut stream, "MessageObject");
    stream.push(1);
    write_cstring(&mut stream, "BB3");
    write_cstring(
        &mut stream,
        &sha1_hex(&format!("SteamUser Hash BB3 {}", account_identifier)),
    );
    stream.push(1);
    write_cstring(&mut stream, "FF2");
    write_cstring(
        &mut stream,
        &sha1_hex(&format!("SteamUser Hash FF2 {}", account_identifier)),
    );
    stream.push(1);
    write_cstring(&mut stream, "3B3");
    write_cstring(
        &mut stream,
        &sha1_hex(&format!("SteamUser Hash 3B3 {}", account_identifier)),
    );
    stream.push(8);
    stream.push(8);
    stream
}

fn extract_gc_message_body(
    raw_msg_type: u32,
    payload: &[u8],
) -> (Vec<u8>, Option<i32>) {
    if raw_msg_type & PROTO_MASK != 0 {
        if payload.len() < 8 {
            return (Vec::new(), None);
        }
        let header_length = i32::from_le_bytes(payload[4..8].try_into().unwrap());
        if header_length < 0 || payload.len() < 8 + header_length as usize {
            return (Vec::new(), None);
        }
        let header = &payload[8..8 + header_length as usize];
        let session_id = try_read_gc_client_session_id(header);
        return (
            payload[8 + header_length as usize..].to_vec(),
            session_id,
        );
    }

    const GC_BINARY_HEADER_LENGTH: usize = 18;
    if payload.len() > GC_BINARY_HEADER_LENGTH {
        (payload[GC_BINARY_HEADER_LENGTH..].to_vec(), None)
    } else {
        (Vec::new(), None)
    }
}

fn try_read_gc_client_session_id(header_bytes: &[u8]) -> Option<i32> {
    let mut reader = SteamProtoReader::new(header_bytes);
    while let Ok(Some((field, wire_type))) = reader.try_read_tag() {
        if field == 2 {
            let session_id = reader.read_varint(wire_type).ok()? as u32 as i32;
            return if session_id == 0 { None } else { Some(session_id) };
        }
        if reader.skip(wire_type).is_err() {
            return None;
        }
    }
    None
}

// ===================== Web session =====================

/// `steamcommunity.com` authenticated web session (C# `SteamWebSession`).
#[derive(Debug, Clone)]
pub struct SteamWebSession {
    pub cookie_header: String,
    pub session_id: String,
    pub access_token: String,
}

impl SteamWebSession {
    /// Exchange the Steam refresh token for an access token over the logged-on CM
    /// session and build the cookie header / session ids.
    pub async fn build(
        cm: &SteamCmClient,
        refresh_token: &str,
        steam_id: &str,
    ) -> CmResult<Self> {
        let access_token = cm.generate_access_token_for_app(refresh_token).await?;
        let escaped = percent_encode(format!("{}||{}", steam_id, access_token).as_bytes());
        let session_id = random_hex(12);
        let client_session_id = random_hex(8);
        let cookie_header = format!(
            "steamLoginSecure={}; sessionid={}; clientsessionid={}",
            escaped, session_id, client_session_id
        );
        Ok(Self { cookie_header, session_id, access_token })
    }
}

/// RFC 3986 percent-encoding matching .NET `Uri.EscapeDataString` for UTF-8 text.
fn percent_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn random_hex(byte_count: usize) -> String {
    let mut bytes = vec![0u8; byte_count];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

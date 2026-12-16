use crate::data_point::{DataPoint, DataPointMap, DataPointValue};
use crate::log_collector::LogCollector;
use crate::log_entry::{Direction, FrameLabel, LogEntry};
use crate::types::{AsduTypeId, QualityFlags};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use tokio::sync::RwLock;

/// 取出"启用中"的 LogCollector,否则返回 None。日志面板未打开时返回 None,
/// 调用方据此整段跳过 `format!()` 等字符串构造。
#[inline]
fn active_lc(lc: &Option<Arc<LogCollector>>) -> Option<&Arc<LogCollector>> {
    lc.as_ref().filter(|l| l.is_enabled())
}

/// A control command response received from the slave.
#[derive(Debug, Clone)]
pub struct ControlResponse {
    /// 响应帧的公共地址(ASDU 地址)。必须参与匹配:同一 TCP 连接可扇出多个 CA,
    /// 同 IOA+同命令类型的确认若只看 IOA/类型/COT 会跨 CA 互相顶包(2026-12 M4 残余)。
    pub ca: u16,
    pub ioa: u32,
    pub asdu_type: u8,
    pub cot: u8,
    pub positive: bool,
}

/// Result of a control command execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlResult {
    pub steps: Vec<ControlStep>,
    pub duration_ms: u64,
}

/// A single step in a control command execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlStep {
    pub action: String,
    pub timestamp: String,
}

// ---------------------------------------------------------------------------
// TLS Configuration
// ---------------------------------------------------------------------------

/// Strategy for choosing the TLS protocol version on the client side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsVersionPolicy {
    /// Negotiate automatically (min = TLS 1.2, no max cap).
    #[default]
    Auto,
    /// Pin to TLS 1.2 (min = max = TLS 1.2).
    Tls12Only,
    /// Pin to TLS 1.3 (min = max = TLS 1.3).
    Tls13Only,
}

/// TLS configuration for a master connection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TlsConfig {
    /// Enable TLS
    pub enabled: bool,
    /// Path to CA certificate file (PEM format) for server verification
    #[serde(default)]
    pub ca_file: String,
    /// Path to client certificate file (PEM format) for mutual TLS
    #[serde(default)]
    pub cert_file: String,
    /// Path to client private key file (PEM format)
    #[serde(default)]
    pub key_file: String,
    /// Path to client PKCS#12 bundle for mutual TLS (preferred on macOS)
    #[serde(default)]
    pub pkcs12_file: String,
    /// Password for the PKCS#12 bundle
    #[serde(default)]
    pub pkcs12_password: String,
    /// Accept invalid/self-signed certificates (for testing)
    #[serde(default)]
    pub accept_invalid_certs: bool,
    /// 接受与目标主机名不匹配的证书(现场证书 CN/SAN 常为设备序列号)。
    /// 默认 false = 严格校验主机名;开启后仅验 CA 链不验主机名。
    #[serde(default)]
    pub accept_invalid_hostnames: bool,
    /// TLS version policy. Defaults to `Auto` (min=1.2, no max cap).
    #[serde(default)]
    pub version: TlsVersionPolicy,
}

// ---------------------------------------------------------------------------
// Stream Abstraction
// ---------------------------------------------------------------------------

/// A stream that can be either plain TCP or TLS-wrapped.
enum MasterStream {
    Plain(TcpStream),
    Tls(native_tls::TlsStream<TcpStream>),
}

impl MasterStream {
    #[allow(dead_code)]
    fn try_clone(&self) -> std::io::Result<Self> {
        match self {
            MasterStream::Plain(s) => Ok(MasterStream::Plain(s.try_clone()?)),
            MasterStream::Tls(_) => {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "TLS stream cannot be cloned",
                ))
            }
        }
    }

    /// Force-close the underlying TCP socket (send FIN) immediately, instead of
    /// relying on `Drop` ordering. STOPDT alone only halts data transfer at the
    /// IEC 104 layer — it does NOT tear down TCP — so a real single-connection
    /// RTU keeps the old session alive and refuses to answer a new TLS handshake,
    /// which surfaces as a handshake timeout (WSAETIMEDOUT) on the reconnect.
    /// Calling this in `disconnect()` makes the peer drop the old session at once.
    fn shutdown_tcp(&self) {
        let _ = match self {
            MasterStream::Plain(s) => s.shutdown(std::net::Shutdown::Both),
            MasterStream::Tls(s) => s.get_ref().shutdown(std::net::Shutdown::Both),
        };
    }
}

impl Read for MasterStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            MasterStream::Plain(s) => s.read(buf),
            MasterStream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for MasterStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            MasterStream::Plain(s) => s.write(buf),
            MasterStream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            MasterStream::Plain(s) => s.flush(),
            MasterStream::Tls(s) => s.flush(),
        }
    }
}

// Implement Read/Write for &MasterStream (needed for shared access via RwLock)
impl Read for &MasterStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            MasterStream::Plain(s) => (&*s).read(buf),
            MasterStream::Tls(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Cannot read from shared TLS ref; use mutable access",
            )),
        }
    }
}

impl Write for &MasterStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            MasterStream::Plain(s) => (&*s).write(buf),
            MasterStream::Tls(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Cannot write to shared TLS ref; use mutable access",
            )),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            MasterStream::Plain(s) => (&*s).flush(),
            MasterStream::Tls(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Cannot flush shared TLS ref",
            )),
        }
    }
}

// We need Send + Sync for Arc<RwLock<..>>
// native_tls::TlsStream<TcpStream> is Send but not Sync by default.
// Since we guard with RwLock and only access mutably, this is safe.
unsafe impl Sync for MasterStream {}

// ---------------------------------------------------------------------------
// Master State & Config
// ---------------------------------------------------------------------------

/// Running state of a master connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MasterState {
    Disconnected,
    Connecting,
    Connected,
    Error,
}

/// Configuration for a master connection.
///
/// Protocol parameters t0/t1/t2/t3/k/w follow IEC 60870-5-104 §5.2 defaults
/// (t0=30s, t1=15s, t2=10s, t3=20s, k=12, w=8). `default_qoi` / `default_qcc`
/// are applied when the caller doesn't override them on `send_interrogation`
/// / `send_counter_read`. `interrogate_period_s` and
/// `counter_interrogate_period_s` drive the optional auto-poll loops; 0
/// disables them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasterConfig {
    pub target_address: String,
    pub port: u16,
    pub common_address: u16,
    /// Legacy: TCP connect timeout in ms. Kept for backward compat with
    /// older persisted configs; superseded by `t0` (in seconds) when both
    /// are present.
    pub timeout_ms: u64,
    /// TLS configuration (optional)
    #[serde(default)]
    pub tls: TlsConfig,
    /// t0: connection establishment timeout (seconds).
    #[serde(default = "default_t0")]
    pub t0: u32,
    /// t1: timeout waiting for ACK of sent I-frame or TESTFR_CON (seconds).
    #[serde(default = "default_t1")]
    pub t1: u32,
    /// t2: timeout for sending an S-frame ACK after receiving I-frames (seconds).
    /// Spec requires t2 < t1.
    #[serde(default = "default_t2")]
    pub t2: u32,
    /// t3: idle timeout before sending TESTFR_ACT (seconds).
    #[serde(default = "default_t3")]
    pub t3: u32,
    /// k: max number of unacknowledged outgoing I-frames.
    #[serde(default = "default_k")]
    pub k: u16,
    /// w: max number of received I-frames before forcing an S-frame ACK.
    /// Spec recommends w ≤ 2/3 · k.
    #[serde(default = "default_w")]
    pub w: u16,
    /// Default QOI (Qualifier of Interrogation) for general interrogation.
    /// 20 = global station interrogation.
    #[serde(default = "default_qoi_value")]
    pub default_qoi: u8,
    /// Default QCC (Qualifier of Counter Interrogation). 5 = total + no freeze.
    #[serde(default = "default_qcc_value")]
    pub default_qcc: u8,
    /// Period for auto general interrogation in seconds. 0 disables.
    #[serde(default)]
    pub interrogate_period_s: u32,
    /// Period for auto counter interrogation in seconds. 0 disables.
    #[serde(default)]
    pub counter_interrogate_period_s: u32,
    /// 广播公共地址。用于广播 GI/对时/计量召唤。
    /// 默认 0xFFFF。常见替代值: 0xFF00(部分厂商方言)。
    #[serde(default = "default_broadcast_address")]
    pub broadcast_address: u16,
    /// ASDU 地址域布局(公共地址/传送原因/信息体地址长度)。
    #[serde(default)]
    pub layout: crate::layout::AsduLayout,
    /// 总召/电度召唤帧是否携带 IOA=0。
    /// **标准 = true**: IEC 60870-5-101/104 的 C_IC_NA_1/C_CI_NA_1 信息对象由
    /// IOA(必须为 0) + QOI/QCC 组成;lib60870 编码/解析均要求 sizeOfIOA+1 字节。
    /// false = 兼容省略 IOA 的非标方言(部分老 RTU)。
    /// 注意:对 lib60870 等标准从站发 false 帧会被判为损坏 ASDU 并断开连接。
    #[serde(default = "default_gi_with_ioa")]
    pub gi_with_ioa: bool,
    /// 是否要求对端先回 STARTDT CON 才允许发送 I 帧(标准行为,默认 true)。
    /// 部分老 RTU/网关忽略 STARTDT ACT 或直接开始数据/应答 I 帧;此时默认配置下
    /// GI/遥控/对时会在 t1 后报 "STARTDT CON 在 t1 内未收到"(自发数据仍可收)。
    /// 设为 false 可跳过该等待(仍会发送 STARTDT ACT),其余流控/序号语义不变。
    #[serde(default = "default_require_startdt_con")]
    pub require_startdt_con: bool,
}

fn default_t0() -> u32 { 30 }
fn default_t1() -> u32 { 15 }
fn default_t2() -> u32 { 10 }
fn default_t3() -> u32 { 20 }
fn default_k() -> u16 { 12 }
fn default_w() -> u16 { 8 }
fn default_qoi_value() -> u8 { 20 }
fn default_qcc_value() -> u8 { 5 }
fn default_broadcast_address() -> u16 { 0xFFFF }
fn default_gi_with_ioa() -> bool { true }
fn default_require_startdt_con() -> bool { true }

impl Default for MasterConfig {
    fn default() -> Self {
        Self {
            target_address: "127.0.0.1".to_string(),
            port: 2404,
            common_address: 1,
            timeout_ms: 3000,
            tls: TlsConfig::default(),
            t0: default_t0(),
            t1: default_t1(),
            t2: default_t2(),
            t3: default_t3(),
            k: default_k(),
            w: default_w(),
            default_qoi: default_qoi_value(),
            default_qcc: default_qcc_value(),
            interrogate_period_s: 0,
            counter_interrogate_period_s: 0,
            broadcast_address: default_broadcast_address(),
            layout: crate::layout::AsduLayout::default(),
            gi_with_ioa: default_gi_with_ioa(),
            require_startdt_con: default_require_startdt_con(),
        }
    }
}

impl MasterConfig {
    /// Normalize the protocol-timing parameters in place so they satisfy the
    /// IEC 104 relationship invariants (`t2 < t1 < t3`, `w ≤ ⌊2k/3⌋`).
    /// Returns the fields that were corrected (empty ⇒ already valid).
    pub fn normalize_timing(&mut self) -> Vec<crate::timing::TimingCorrection> {
        let (out, changes) = crate::timing::correct_timing(crate::timing::TimingParams {
            t0: self.t0, t1: self.t1, t2: self.t2, t3: self.t3, k: self.k, w: self.w,
        });
        self.t0 = out.t0;
        self.t1 = out.t1;
        self.t2 = out.t2;
        self.t3 = out.t3;
        self.k = out.k;
        self.w = out.w;
        changes
    }
}

/// Received data storage.
///
/// One IEC 104 master TCP connection can talk to multiple stations
/// (each identified by its Common Address). The same IOA can exist on
/// different stations with completely different meaning, so we keep a
/// separate `DataPointMap` per CA — keying everything by IOA alone would
/// silently overwrite collisions. A connection-wide monotonic
/// `seq_counter` lets the frontend ask "what changed since X?" across
/// every CA in one query.
pub type SharedReceivedData = Arc<RwLock<MasterReceivedData>>;

#[derive(Debug, Default)]
pub struct MasterReceivedData {
    by_ca: std::collections::HashMap<u16, DataPointMap>,
    seq_counter: u64,
}

impl MasterReceivedData {
    pub fn new() -> Self { Self::default() }

    /// Insert/update a data point under the given CA, stamping it with
    /// the connection-wide seq.
    pub fn insert(&mut self, ca: u16, mut point: DataPoint) {
        self.seq_counter += 1;
        point.update_seq = self.seq_counter;
        let map = self.by_ca.entry(ca).or_default();
        // Bypass DataPointMap::insert (which would overwrite update_seq with
        // its own per-map counter); we want the connection-wide stamp.
        map.points.insert((point.ioa, point.asdu_type), point);
    }

    pub fn current_seq(&self) -> u64 { self.seq_counter }

    pub fn total_len(&self) -> usize {
        self.by_ca.values().map(|m| m.len()).sum()
    }

    /// Sorted list of CAs that have at least one point.
    pub fn cas(&self) -> Vec<u16> {
        let mut v: Vec<u16> = self.by_ca.keys().copied().collect();
        v.sort();
        v
    }

    /// Read access to a single CA's map (for backwards-compat tests).
    pub fn ca_map(&self, ca: u16) -> Option<&DataPointMap> { self.by_ca.get(&ca) }

    /// All points across every CA, sorted by (CA, IOA).
    pub fn all_sorted(&self) -> Vec<(u16, &DataPoint)> {
        let mut out = Vec::with_capacity(self.total_len());
        for (&ca, map) in &self.by_ca {
            for p in map.points.values() {
                out.push((ca, p));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.ioa.cmp(&b.1.ioa)));
        out
    }

    /// Points whose seq is strictly greater than the given watermark,
    /// across every CA, sorted by (CA, IOA).
    pub fn changed_since(&self, since: u64) -> Vec<(u16, &DataPoint)> {
        let mut out = Vec::new();
        for (&ca, map) in &self.by_ca {
            for p in map.points.values() {
                if p.update_seq > since {
                    out.push((ca, p));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.ioa.cmp(&b.1.ioa)));
        out
    }
}

/// Full IEC 60870-5-104 protocol state (SSN/RSN + timers + windowing).
///
/// All fields are accessed under a single `std::sync::Mutex` so the blocking
/// receiver thread and async senders can share without crossing async/sync
/// boundaries inside the lock.
///
/// 15-bit SSN/RSN wrap at 32768; helpers `seq_lt` / `seq_inc` handle that.
#[derive(Debug)]
pub struct ProtocolState {
    pub ssn: u16,
    pub rsn: u16,
    /// SSNs of outgoing I-frames awaiting ACK. Drained as the peer's RSN
    /// advances; size is capped by `k`. (Per-frame deadlines were dropped
    /// when t1 enforcement moved to the TESTFR liveness loop.)
    pub pending_acks: std::collections::VecDeque<u16>,
    pub unacked_received: u16,
    pub last_rx: std::time::Instant,
    /// Deadline for the delayed S-frame ACK (armed on the first received
    /// I-frame after our last ACK; cleared when we send any S/I frame).
    pub pending_ack_deadline: Option<std::time::Instant>,
    /// Set when TESTFR_ACT is in flight; cleared by any received frame.
    /// Liveness watchdog drops the link when this is `Some(d)` and `now >= d`.
    pub test_pending_deadline: Option<std::time::Instant>,
    /// True once the peer has answered our STARTDT ACT with STARTDT CON.
    /// I-frames must not be transmitted before this flips (IEC 60870-5-104 §5.3).
    pub startdt_acked: bool,
    /// True once the peer has sent M_EI_NA_1 (End of Initialization, COT=4).
    /// 收到前从站过程数据可能不完整(IV),网关可据此决定首次总召时机。
    pub initialized: bool,
    /// P2-12: 收到 N(S) 前向跳号(丢帧)累计数。跳号帧仍被接受(兼容非标从站),
    /// 但计数+告警让丢失可见、可上报;每连接重置(connect 时重建 ProtocolState)。
    pub dropped_frames: u64,
    pub t1: std::time::Duration,
    pub t2: std::time::Duration,
    pub t3: std::time::Duration,
    pub k: u16,
    pub w: u16,
}

impl ProtocolState {
    pub fn new(t1: std::time::Duration, t2: std::time::Duration, t3: std::time::Duration, k: u16, w: u16) -> Self {
        Self {
            ssn: 0,
            rsn: 0,
            pending_acks: std::collections::VecDeque::new(),
            unacked_received: 0,
            last_rx: std::time::Instant::now(),
            pending_ack_deadline: None,
            test_pending_deadline: None,
            startdt_acked: false,
            initialized: false,
            dropped_frames: 0,
            t1, t2, t3, k, w,
        }
    }
}

/// Strict-less-than for 15-bit sequence numbers (0..32768) with wraparound.
/// Returns true if `a` is "before" `b` in modulo-2^15 arithmetic.
fn seq_lt(a: u16, b: u16) -> bool {
    let diff = b.wrapping_sub(a) & 0x7FFF;
    diff != 0 && diff < 0x4000
}

/// Increment a 15-bit sequence number with wraparound.
fn seq_inc(n: u16) -> u16 {
    (n + 1) & 0x7FFF
}

/// Decrement a 15-bit sequence number with wraparound (P0-3 写失败回滚用)。
fn seq_dec(n: u16) -> u16 {
    n.wrapping_sub(1) & 0x7FFF
}

/// An IEC 104 master connection.
pub struct MasterConnection {
    pub config: MasterConfig,
    pub received_data: SharedReceivedData,
    pub log_collector: Option<Arc<LogCollector>>,
    /// Current master state. `watch::Sender::borrow()` gives the latest value
    /// synchronously, and `subscribe()` yields a receiver for change notifications.
    state_tx: tokio::sync::watch::Sender<MasterState>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
    stream: Arc<RwLock<Option<MasterStream>>>,
    /// Mutex-protected TLS stream for send operations (TLS streams cannot be cloned).
    tls_stream_mutex: Option<Arc<std::sync::Mutex<MasterStream>>>,
    receiver_handle: Option<tokio::task::JoinHandle<()>>,
    /// Periodic auto-poll task (GI / counter interrogation) for this connection.
    periodic_handle: Option<tokio::task::JoinHandle<()>>,
    /// Full protocol state: SSN/RSN, timers, windowing.
    protocol: Arc<std::sync::Mutex<ProtocolState>>,
    /// Wakes senders when peer ACKs free up a k slot.
    ack_notify: Arc<tokio::sync::Notify>,
    /// Serializes the (allocate-SSN, write-frame) critical section so two
    /// concurrent senders can't reorder I-frames on the wire.
    send_lock: Arc<tokio::sync::Mutex<()>>,
    /// 明文路径写互斥: 发送任务与收包循环(S 帧/TESTFR)共用同一 socket,
    /// 无锁时帧字节可交错(TLS 路径经 tls_mutex 已串行)。
    plain_write_lock: Arc<std::sync::Mutex<()>>,
    /// Broadcast channel for control command responses (COT=7, COT=10).
    control_tx: tokio::sync::broadcast::Sender<ControlResponse>,
    /// commands 层注入:未知 CA 喂这里。
    ca_inbox: Option<crate::ca_debouncer::CaInbox>,
    /// commands 层注入并随广播 flush 更新。Arc 包裹便于克隆进 spawned 接收任务。
    configured_cas: Arc<std::sync::RwLock<Vec<u16>>>,
    /// 同一 (CA, IOA, 命令类型) 的遥控串行化锁。104 协议没有事务号,同一测点
    /// 同类型的并发命令彼此无法区分,确认会互相顶包(2026-12 审计 M4 残余)。
    control_locks: Arc<std::sync::Mutex<std::collections::HashMap<(u16, u32, u8), Arc<tokio::sync::Mutex<()>>>>>,
}

impl MasterConnection {
    pub fn new(config: MasterConfig) -> Self {
        let (control_tx, _) = tokio::sync::broadcast::channel(64);
        let control_locks = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let (state_tx, _) = tokio::sync::watch::channel(MasterState::Disconnected);
        let protocol = ProtocolState::new(
            std::time::Duration::from_secs(config.t1 as u64),
            std::time::Duration::from_secs(config.t2 as u64),
            std::time::Duration::from_secs(config.t3 as u64),
            config.k,
            config.w,
        );
        Self {
            config,
            received_data: Arc::new(RwLock::new(MasterReceivedData::new())),
            log_collector: None,
            state_tx,
            shutdown_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stream: Arc::new(RwLock::new(None)),
            tls_stream_mutex: None,
            receiver_handle: None,
            periodic_handle: None,
            protocol: Arc::new(std::sync::Mutex::new(protocol)),
            ack_notify: Arc::new(tokio::sync::Notify::new()),
            send_lock: Arc::new(tokio::sync::Mutex::new(())),
            plain_write_lock: Arc::new(std::sync::Mutex::new(())),
            control_tx,
            control_locks,
            ca_inbox: None,
            configured_cas: Arc::new(std::sync::RwLock::new(Vec::new())),
        }
    }

    /// Subscribe to state-change notifications. The receiver's initial
    /// `borrow()` yields the current state without blocking.
    pub fn subscribe_state(&self) -> tokio::sync::watch::Receiver<MasterState> {
        self.state_tx.subscribe()
    }

    pub fn with_log_collector(mut self, collector: Arc<LogCollector>) -> Self {
        self.log_collector = Some(collector);
        self
    }

    pub fn with_ca_inbox(mut self, inbox: crate::ca_debouncer::CaInbox) -> Self {
        self.ca_inbox = Some(inbox);
        self
    }

    pub fn set_configured_cas(&self, cas: Vec<u16>) {
        if let Ok(mut w) = self.configured_cas.write() { *w = cas; }
    }

    pub(crate) fn configured_cas_snapshot(&self) -> Vec<u16> {
        self.configured_cas.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// 把新发现的 CA 并入 `configured_cas`(去重)。返回新增的 CA 列表。
    pub fn extend_configured_cas(&self, new_cas: &[u16]) -> Vec<u16> {
        let mut w = match self.configured_cas.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut added = Vec::new();
        for &ca in new_cas {
            if !w.contains(&ca) {
                w.push(ca);
                added.push(ca);
            }
        }
        added
    }

    pub fn configured_cas(&self) -> Vec<u16> {
        self.configured_cas_snapshot()
    }

    pub fn state(&self) -> MasterState {
        *self.state_tx.borrow()
    }

    /// 对端是否已发送 M_EI_NA_1(初始化结束)。网关据此决定首次总召时机。
    pub fn is_initialized(&self) -> bool {
        self.protocol.lock().map(|s| s.initialized).unwrap_or(false)
    }

    pub fn config(&self) -> &MasterConfig {
        &self.config
    }

    /// Connect to the remote IEC 104 slave (with optional TLS).
    pub async fn connect(&mut self) -> Result<(), MasterError> {
        if self.state() == MasterState::Connected {
            return Err(MasterError::AlreadyConnected);
        }
        let result = self.connect_inner().await;
        if result.is_err() {
            // A failure partway through (TLS handshake, STARTDT write, stream
            // clone) otherwise leaves state stuck at Connecting. Land it on
            // Error so the UI doesn't sit on "connecting…" forever and the next
            // retry starts from a clean state.
            self.state_tx.send_replace(MasterState::Error);
        }
        result
    }

    /// Force-close and clear any residual stream left by a previous connection
    /// before dialing again. The decisive case is an *unexpected* drop (t1/t3
    /// timeout, read error, peer half-close) where `disconnect()` was never
    /// called: the receive loop exits and sets state=Disconnected but the old
    /// TCP socket stays alive inside `tls_stream_mutex`/`stream`. Without this,
    /// the stale socket is only released *after* the next handshake, so a real
    /// single-connection RTU — still holding the old session — refuses the
    /// reconnect (WSAETIMEDOUT / "handshake interrupted"), which is the user's
    /// "second connect just errors". Sending FIN here frees the peer's session
    /// before we connect. No-op on a fresh connection.
    async fn teardown_streams(&mut self) {
        let has_residual = self.tls_stream_mutex.is_some()
            || self.receiver_handle.is_some()
            || self.periodic_handle.is_some()
            || self.stream.read().await.is_some();
        if !has_residual {
            return;
        }

        // FIN the old socket first, independent of Arc-drop ordering.
        if let Some(ref mutex) = self.tls_stream_mutex {
            if let Ok(stream) = mutex.lock() {
                stream.shutdown_tcp();
            }
        }
        if let Some(stream) = self.stream.read().await.as_ref() {
            stream.shutdown_tcp();
        }

        // Stop any lingering background tasks bound to the old socket.
        self.shutdown_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.periodic_handle.take() {
            handle.abort();
        }
        if let Some(handle) = self.receiver_handle.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
        }
        self.ack_notify.notify_waiters();
        *self.stream.write().await = None;
        self.tls_stream_mutex = None;
    }

    async fn connect_inner(&mut self) -> Result<(), MasterError> {
        // Reconnecting after an unexpected drop? Release the stale socket before
        // dialing so a single-connection peer drops the old session first.
        self.teardown_streams().await;
        self.state_tx.send_replace(MasterState::Connecting);
        // Re-build from config so timer tweaks between reconnects take effect.
        *self.protocol.lock().unwrap() = ProtocolState::new(
            std::time::Duration::from_secs(self.config.t1 as u64),
            std::time::Duration::from_secs(self.config.t2 as u64),
            std::time::Duration::from_secs(self.config.t3 as u64),
            self.config.k,
            self.config.w,
        );
        self.shutdown_flag.store(false, std::sync::atomic::Ordering::SeqCst);

        let addr = format!("{}:{}", self.config.target_address, self.config.port);
        // t0 为唯一连接超时来源(秒)。旧 timeout_ms 字段仅作持久化兼容保留,
        // 不再参与运行时语义(此前显式设 t0=30 会被旧字段意外覆盖)。
        let timeout = std::time::Duration::from_secs(self.config.t0.max(1) as u64);

        // 2026-12 并发审计 C4：TCP 建连改用 tokio 异步 + timeout，不再在 async 任务里
        // 阻塞 std::net::TcpStream::connect_timeout（不可达 RTU 曾占死 tokio worker）。
        let sockaddr = addr
            .parse::<std::net::SocketAddr>()
            .map_err(|e| MasterError::ConnectionError(format!("Invalid address: {}", e)))?;
        let tokio_stream = match tokio::time::timeout(timeout, tokio::net::TcpStream::connect(sockaddr)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                self.state_tx.send_replace(MasterState::Error);
                return Err(MasterError::ConnectionError(format!("Failed to connect to {}: {}", addr, e)));
            }
            Err(_) => {
                self.state_tx.send_replace(MasterState::Error);
                return Err(MasterError::ConnectionError(format!(
                    "Failed to connect to {}: 连接超时({}s)",
                    addr, timeout.as_secs()
                )));
            }
        };
        tokio_stream.set_nodelay(true).ok();
        // 转回 std stream 以复用现有明文接收线程 / native-tls 阻塞流；恢复阻塞模式并设置读超时。
        let tcp_stream = tokio_stream
            .into_std()
            .map_err(|e| MasterError::ConnectionError(format!("Failed to convert socket: {}", e)))?;
        tcp_stream.set_nonblocking(false).ok();
        // The TLS handshake below is blocking, multi-round I/O. A 100 ms read
        // timeout would bound *every* handshake round, so a single-connection
        // RTU that answers the reconnect a hair late (still releasing its old
        // TLS session) trips a handshake-read timeout — surfacing as
        // WSAETIMEDOUT (os error 10060) on Windows / "the handshake process was
        // interrupted" on macOS. Arm the socket per path:
        //   • TLS   → a generous *handshake* timeout (`timeout`). The TLS
        //             receive loop switches the socket to set_nonblocking()
        //             afterwards, so it never relies on this read_timeout.
        //   • plain → the 100 ms receive-poll timeout the plain receive loop
        //             needs to tick t1/t2/t3 promptly when idle.
        if self.config.tls.enabled {
            tcp_stream.set_read_timeout(Some(timeout)).ok();
            tcp_stream.set_write_timeout(Some(timeout)).ok();
        } else {
            tcp_stream.set_read_timeout(Some(std::time::Duration::from_millis(100))).ok();
        }

        // Wrap with TLS if configured
        let master_stream = if self.config.tls.enabled {
            if let Some(lc) = active_lc(&self.log_collector) {
                lc.try_add(LogEntry::new(
                    Direction::Tx,
                    FrameLabel::ConnectionEvent,
                    format!("TLS 握手中... {}", addr),
                ));
            }

            // C4：native-tls 握手是阻塞多轮 I/O；放到 spawn_blocking，避免冻结 tokio worker。
            let tls_cfg = self.config.tls.clone();
            let host = self.config.target_address.clone();
            let tls_stream = tokio::task::spawn_blocking(move || {
                Self::create_tls_stream(&tls_cfg, &host, tcp_stream)
            })
            .await
            .map_err(|e| MasterError::TlsError(format!("TLS 握手任务失败: {}", e)))??;

            if let Some(lc) = active_lc(&self.log_collector) {
                lc.try_add(LogEntry::new(
                    Direction::Rx,
                    FrameLabel::ConnectionEvent,
                    "TLS 握手成功".to_string(),
                ));
            }

            MasterStream::Tls(tls_stream)
        } else {
            MasterStream::Plain(tcp_stream)
        };

        // Send STARTDT ACT
        let startdt_act = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
        // We need mutable access for TLS streams
        {
            match &master_stream {
                MasterStream::Plain(s) => {
                    (&*s).write_all(&startdt_act)
                        .map_err(|e| MasterError::ConnectionError(format!("Failed to send STARTDT: {}", e)))?;
                }
                MasterStream::Tls(_) => {
                    // For TLS, we'll write after storing the stream
                }
            }
        }

        if let Some(lc) = active_lc(&self.log_collector) {
            lc.try_add(LogEntry::with_raw_bytes(
                Direction::Tx,
                FrameLabel::UStartAct,
                format!("STARTDT ACT -> {}{}", addr, if self.config.tls.enabled { " (TLS)" } else { "" }),
                startdt_act.to_vec(),
            ));
        }

        // For TLS streams, we can't clone, so we use a different approach:
        // Store the stream in a mutex and share it between sender and receiver.
        let is_tls = self.config.tls.enabled;

        if is_tls {
            // For TLS: use Arc<Mutex> for shared mutable access
            let stream_mutex = Arc::new(std::sync::Mutex::new(master_stream));

            // Write STARTDT ACT through the mutex
            {
                let mut locked = stream_mutex.lock().unwrap();
                locked.write_all(&startdt_act)
                    .map_err(|e| MasterError::ConnectionError(format!("Failed to send STARTDT: {}", e)))?;
            }

            self.protocol.lock().unwrap().last_rx = std::time::Instant::now();
            self.state_tx.send_replace(MasterState::Connected);

            // Start receiver thread with mutex-based stream access
            let shutdown_flag = self.shutdown_flag.clone();
            let received_data = self.received_data.clone();
            let log_collector = self.log_collector.clone();
            let state_tx = self.state_tx.clone();
            let stream_for_receiver = stream_mutex.clone();
            let protocol = self.protocol.clone();
            let ack_notify = self.ack_notify.clone();
            let control_tx = self.control_tx.clone();
            let ca_inbox_clone = self.ca_inbox.clone();
            let configured_cas_clone = self.configured_cas.clone();
            let broadcast_addr = self.config.broadcast_address;
            let layout = self.config.layout;

            let handle = tokio::task::spawn_blocking(move || {
                receive_loop_mutex(stream_for_receiver, received_data, log_collector, shutdown_flag, state_tx, protocol, ack_notify, control_tx, ca_inbox_clone, configured_cas_clone, broadcast_addr, layout);
            });

            self.receiver_handle = Some(handle);

            // Store the mutex for send/disconnect operations
            *self.stream.write().await = None;
            self.tls_stream_mutex = Some(stream_mutex);
        } else {
            // For plain TCP: clone the stream for the receiver thread
            let stream_clone = match &master_stream {
                MasterStream::Plain(s) => s.try_clone()
                    .map_err(|e| MasterError::ConnectionError(format!("Failed to clone stream: {}", e)))?,
                _ => unreachable!(),
            };

            *self.stream.write().await = Some(master_stream);
            self.protocol.lock().unwrap().last_rx = std::time::Instant::now();
            self.state_tx.send_replace(MasterState::Connected);

            let shutdown_flag = self.shutdown_flag.clone();
            let received_data = self.received_data.clone();
            let log_collector = self.log_collector.clone();
            let state_tx = self.state_tx.clone();
            let protocol = self.protocol.clone();
            let ack_notify = self.ack_notify.clone();
            let control_tx = self.control_tx.clone();
            let ca_inbox_clone = self.ca_inbox.clone();
            let configured_cas_clone = self.configured_cas.clone();
            let broadcast_addr = self.config.broadcast_address;
            let layout = self.config.layout;
            let plain_write_lock = self.plain_write_lock.clone();

            let handle = tokio::task::spawn_blocking(move || {
                receive_loop(stream_clone, received_data, log_collector, shutdown_flag, state_tx, protocol, ack_notify, control_tx, ca_inbox_clone, configured_cas_clone, broadcast_addr, layout, plain_write_lock);
            });

            self.receiver_handle = Some(handle);
        }

        if let Some(lc) = active_lc(&self.log_collector) {
            lc.try_add(LogEntry::new(
                Direction::Rx,
                FrameLabel::ConnectionEvent,
                format!("已连接到 {}{}", addr, if is_tls { " (TLS)" } else { "" }),
            ));
        }

        self.spawn_periodic_poller();

        Ok(())
    }

    /// Background task: emits GI and/or counter interrogation at the
    /// configured periods. No-op if both periods are 0. Terminates when the
    /// connection state leaves Connected.
    fn spawn_periodic_poller(&mut self) {
        let gi_period = self.config.interrogate_period_s;
        let cn_period = self.config.counter_interrogate_period_s;
        if gi_period == 0 && cn_period == 0 {
            return;
        }

        let ca = self.config.common_address;
        let qoi = self.config.default_qoi;
        let qcc = self.config.default_qcc;
        let layout = self.config.layout;
        let gi_with_ioa = self.config.gi_with_ioa;
        let require_startdt_con = self.config.require_startdt_con;
        let send_lock = self.send_lock.clone();
        let plain_write_lock_p = self.plain_write_lock.clone();
        let protocol = self.protocol.clone();
        let ack_notify = self.ack_notify.clone();
        let stream = self.stream.clone();
        let tls_mutex = self.tls_stream_mutex.clone();
        let log_collector = self.log_collector.clone();
        let state_tx = self.state_tx.clone();
        let mut state_rx = self.state_tx.subscribe();
        let shutdown_flag = self.shutdown_flag.clone();

        let handle = tokio::spawn(async move {
            let mut gi_interval = if gi_period > 0 {
                Some(tokio::time::interval(std::time::Duration::from_secs(gi_period as u64)))
            } else {
                None
            };
            let mut cn_interval = if cn_period > 0 {
                Some(tokio::time::interval(std::time::Duration::from_secs(cn_period as u64)))
            } else {
                None
            };
            // tokio::time::interval fires the first tick immediately; consume it
            // so the initial poll waits one full period after connect.
            if let Some(ref mut iv) = gi_interval { iv.tick().await; }
            if let Some(ref mut iv) = cn_interval { iv.tick().await; }

            loop {
                if shutdown_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                if !matches!(*state_rx.borrow(), MasterState::Connected) {
                    if state_rx.changed().await.is_err() { break; }
                    continue;
                }
                tokio::select! {
                    _ = async {
                        if let Some(ref mut iv) = gi_interval { iv.tick().await; }
                        else { std::future::pending::<()>().await; }
                    } => {
                        let frame = build_gi_command(&layout, ca, qoi, 6, gi_with_ioa);
                        let _ = send_async_frame(
                            &send_lock, &plain_write_lock_p, &protocol, &ack_notify, &stream, &tls_mutex,
                            &log_collector, &state_tx, frame, "周期性 GI",
                            FrameLabel::GeneralInterrogation, ca, require_startdt_con, None,
                        ).await;
                    }
                    _ = async {
                        if let Some(ref mut iv) = cn_interval { iv.tick().await; }
                        else { std::future::pending::<()>().await; }
                    } => {
                        let frame = build_counter_read_command(&layout, ca, qcc, 6, gi_with_ioa);
                        let _ = send_async_frame(
                            &send_lock, &plain_write_lock_p, &protocol, &ack_notify, &stream, &tls_mutex,
                            &log_collector, &state_tx, frame, "周期性计数量召唤",
                            FrameLabel::CounterRead, ca, require_startdt_con, None,
                        ).await;
                    }
                    res = state_rx.changed() => {
                        if res.is_err() { break; }
                    }
                }
            }
        });
        self.periodic_handle = Some(handle);
    }

    /// Create a TLS stream from a TCP stream using the configured certificates.
    fn create_tls_stream(tls: &TlsConfig, host: &str, tcp_stream: TcpStream) -> Result<native_tls::TlsStream<TcpStream>, MasterError> {
        let mut builder = native_tls::TlsConnector::builder();

        // Apply configured TLS version policy. For `Tls13Only` we pin both ends
        // explicitly — macOS Security Framework silently downgrades `max=Tlsv13`
        // to 1.2 if `min != Tlsv13` (see native-tls 0.2.18 imp/security_framework.rs).
        match tls.version {
            TlsVersionPolicy::Auto => {
                builder.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
            }
            TlsVersionPolicy::Tls12Only => {
                builder.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
                builder.max_protocol_version(Some(native_tls::Protocol::Tlsv12));
            }
            TlsVersionPolicy::Tls13Only => {
                builder.min_protocol_version(Some(native_tls::Protocol::Tlsv13));
                builder.max_protocol_version(Some(native_tls::Protocol::Tlsv13));
            }
        }

        // Load CA certificate if provided
        if !tls.ca_file.is_empty() {
            // 剥掉 Windows「复制为路径」带来的包裹引号/空白(否则 os error 123)。
            let ca_path = crate::tls_key::sanitize_fs_path(&tls.ca_file);
            let ca_pem = std::fs::read(ca_path)
                .map_err(|e| MasterError::TlsError(format!("读取 CA 证书失败 {}: {}", ca_path, e)))?;
            let ca_cert = native_tls::Certificate::from_pem(&ca_pem)
                .map_err(|e| MasterError::TlsError(format!("解析 CA 证书失败: {}", e)))?;
            builder.add_root_certificate(ca_cert);
        }

        // Load client identity for mutual TLS.
        // Prefer PKCS#12 (works on macOS Security framework with ECDSA keys);
        // fall back to PEM cert+key if no PKCS#12 is configured.
        if !tls.pkcs12_file.is_empty() {
            let p12_path = crate::tls_key::sanitize_fs_path(&tls.pkcs12_file);
            let p12_bytes = std::fs::read(p12_path)
                .map_err(|e| MasterError::TlsError(format!("读取客户端 PKCS#12 失败 {}: {}", p12_path, e)))?;
            let identity = native_tls::Identity::from_pkcs12(&p12_bytes, &tls.pkcs12_password)
                .map_err(|e| MasterError::TlsError(format!("加载客户端身份 (PKCS#12) 失败: {}", e)))?;
            builder.identity(identity);
        } else if !tls.cert_file.is_empty() && !tls.key_file.is_empty() {
            let cert_path = crate::tls_key::sanitize_fs_path(&tls.cert_file);
            let cert_pem = std::fs::read(cert_path)
                .map_err(|e| MasterError::TlsError(format!("读取客户端证书失败 {}: {}", cert_path, e)))?;
            // native-tls 的 from_pkcs8 严格只吃 PKCS#8 PEM,而很多证书包给的是
            // PKCS#1 (BEGIN RSA PRIVATE KEY)。helper 会按需做 PKCS#1 → PKCS#8 转换。
            let key_pem = crate::tls_key::load_key_as_pkcs8_pem(&tls.key_file)
                .map_err(MasterError::TlsError)?;

            let identity = native_tls::Identity::from_pkcs8(&cert_pem, &key_pem)
                .map_err(|e| MasterError::TlsError(format!("加载客户端身份失败: {}", e)))?;
            builder.identity(identity);
        }

        // 主机名校验默认开启(审计 H5);现场证书 CN/SAN 为设备序列号时,
        // 由配置 accept_invalid_hostnames 显式关闭(保留 CA 链校验)。
        builder.danger_accept_invalid_hostnames(tls.accept_invalid_hostnames);
        if tls.accept_invalid_certs {
            builder.danger_accept_invalid_certs(true);
        }

        let connector = builder.build()
            .map_err(|e| MasterError::TlsError(format!("创建 TLS 连接器失败: {}", e)))?;

        let domain = host;
        let tls_stream = connector.connect(domain, tcp_stream)
            .map_err(|e| MasterError::TlsError(format!("TLS 握手失败: {}", e)))?;

        Ok(tls_stream)
    }

    /// Disconnect from the remote slave.
    pub async fn disconnect(&mut self) -> Result<(), MasterError> {
        if self.state() == MasterState::Disconnected {
            return Err(MasterError::NotConnected);
        }

        // Send STOPDT ACT (best effort), then force-close the TCP socket.
        // STOPDT only stops data transfer at the IEC 104 layer — it does NOT
        // tear down TCP — so a real single-connection RTU keeps the old session
        // alive and refuses the next TLS handshake, which the reconnect sees as
        // a handshake timeout (WSAETIMEDOUT on Windows/SChannel). An explicit
        // shutdown sends FIN immediately so the peer drops the old session
        // before we reconnect, instead of relying on Drop ordering.
        let stopdt = [0x68, 0x04, 0x13, 0x00, 0x00, 0x00];
        if let Some(ref mutex) = self.tls_stream_mutex {
            // TLS path
            if let Ok(mut stream) = mutex.lock() {
                let _ = stream.write_all(&stopdt);
                let _ = stream.flush();
                stream.shutdown_tcp();
            }
        } else {
            // Plain TCP path
            let stream_guard = self.stream.read().await;
            if let Some(ref stream) = *stream_guard {
                match stream {
                    MasterStream::Plain(s) => {
                        // 与接收线程 t2/t3 控制帧、发送任务 I 帧互斥,避免 STOPDT 被
                        // 插进一条写了一半的 I 帧中间。
                        if let Ok(_g) = self.plain_write_lock.lock() {
                            let _ = (&*s).write_all(&stopdt);
                        }
                        let _ = s.shutdown(std::net::Shutdown::Both);
                    }
                    MasterStream::Tls(_) => {}
                }
            }
        }

        self.shutdown_flag.store(true, std::sync::atomic::Ordering::SeqCst);

        // Abort the periodic poller before joining the receiver — it shares
        // the stream lock and would otherwise hold up disconnect.
        if let Some(handle) = self.periodic_handle.take() {
            handle.abort();
        }

        if let Some(handle) = self.receiver_handle.take() {
            // Cap the wait so disconnect() can never hang the Tauri command
            // thread. The receiver loop polls shutdown_flag after each
            // (potentially blocking) read; if the read happens to be stuck
            // (rare TLS edge case where the read timeout doesn't propagate),
            // we abandon the join — the task will exit on the next read
            // timeout and drop its Arc, freeing the underlying socket.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
        }

        // Wake any sender that's still parked on the k-window so it can
        // notice the connection went down and bail out.
        self.ack_notify.notify_waiters();

        *self.stream.write().await = None;
        self.tls_stream_mutex = None;
        // 让 debouncer 把未 flush 的 CA 抛出来(随 Drop 路径自然走;
        // 显式置 None 让 sender 立即关闭,无需等结构整体析构)。
        self.ca_inbox = None;
        self.state_tx.send_replace(MasterState::Disconnected);

        if let Some(lc) = active_lc(&self.log_collector) {
            lc.try_add(LogEntry::new(
                Direction::Tx,
                FrameLabel::ConnectionEvent,
                "已断开连接".to_string(),
            ));
        }

        Ok(())
    }

    /// 测试用:同步释放 ca_inbox,触发 debouncer flush。
    #[cfg(test)]
    pub fn shutdown_for_test(&mut self) {
        self.ca_inbox = None;
    }

    /// Send General Interrogation command. `qoi=None` falls back to the
    /// connection's `default_qoi` (typically 20 = global station).
    pub async fn send_interrogation(&self, ca: u16) -> Result<(), MasterError> {
        self.send_interrogation_with_qoi(ca, None, None).await
    }

    /// 分组召唤(IEC 60870-5-101 §7.2.6.1:QOI 21..36 = 第 1..16 组)。
    /// `group` 取值 1..=16,越界返回错误。
    pub async fn send_group_interrogation(&self, ca: u16, group: u8) -> Result<(), MasterError> {
        if !(1..=16).contains(&group) {
            return Err(MasterError::SendError(format!("分组召唤组号非法: {group}(应为 1..=16)")));
        }
        let qoi = 20 + group; // 21..36
        let frame = build_gi_command(&self.config.layout, ca, qoi, 6, self.config.gi_with_ioa);
        self.send_frame(
            &frame,
            &format!("分组召唤 QOI={qoi}(第 {group} 组) COT=6"),
            FrameLabel::GeneralInterrogation,
            ca,
        )
        .await
    }

    /// Same as `send_interrogation` but with an explicit QOI override.
    /// `cot=None` defaults to 6 (activation); pass `Some(8)` to send a
    /// deactivation (stop) GI per IEC 60870-5-101 §7.2.6.1.
    pub async fn send_interrogation_with_qoi(
        &self,
        ca: u16,
        qoi: Option<u8>,
        cot: Option<u8>,
    ) -> Result<(), MasterError> {
        let qoi = qoi.unwrap_or(self.config.default_qoi);
        let cot = cot.unwrap_or(6);
        let frame = build_gi_command(&self.config.layout, ca, qoi, cot, self.config.gi_with_ioa);
        self.send_frame(
            &frame,
            &format!("GI QOI={} COT={}", qoi, cot),
            FrameLabel::GeneralInterrogation,
            ca,
        )
        .await
    }

    /// Send a deactivation (COT=8) General Interrogation to cancel an
    /// in-progress GI cycle. Slave replies COT=9 and stops the scan.
    pub async fn send_interrogation_deactivation(&self, ca: u16) -> Result<(), MasterError> {
        self.send_interrogation_with_qoi(ca, None, Some(8)).await
    }

    /// Send Clock Synchronization command.
    pub async fn send_clock_sync(&self, ca: u16) -> Result<(), MasterError> {
        let frame = build_clock_sync_command(&self.config.layout, ca);
        self.send_frame(&frame, "时钟同步", FrameLabel::ClockSync, ca).await
    }

    /// Send Counter Interrogation command. `qcc=None` falls back to the
    /// connection's `default_qcc` (typically 5 = total + no freeze).
    pub async fn send_counter_read(&self, ca: u16) -> Result<(), MasterError> {
        self.send_counter_read_with_qcc(ca, None, None).await
    }

    /// Same as `send_counter_read` but with an explicit QCC override.
    /// `cot=None` defaults to 6 (activation); pass `Some(8)` to send a
    /// deactivation (stop) counter interrogation per IEC 60870-5-101 §7.2.6.3.
    pub async fn send_counter_read_with_qcc(
        &self,
        ca: u16,
        qcc: Option<u8>,
        cot: Option<u8>,
    ) -> Result<(), MasterError> {
        let qcc = qcc.unwrap_or(self.config.default_qcc);
        let cot = cot.unwrap_or(6);
        let frame = build_counter_read_command(&self.config.layout, ca, qcc, cot, self.config.gi_with_ioa);
        self.send_frame(
            &frame,
            &format!("累计量召唤 QCC={} COT={}", qcc, cot),
            FrameLabel::CounterRead,
            ca,
        )
        .await
    }

    /// Send a deactivation (COT=8) Counter Interrogation to cancel an
    /// in-progress counter sweep. Slave replies COT=9 and stops.
    pub async fn send_counter_read_deactivation(&self, ca: u16) -> Result<(), MasterError> {
        self.send_counter_read_with_qcc(ca, None, Some(8)).await
    }

    /// IOA 必须能放进当前布局的 ioa_len 字节(1/2/3 → 255/65535/16777215)。
    /// 超界会在 write_ioa 里被截断成**另一个**测点 —— 遥控发错点比报错危险得多。
    fn check_ioa(&self, ioa: u32) -> Result<(), MasterError> {
        let max = match self.config.layout.ioa_len {
            1 => 0xFFu32,
            2 => 0xFFFFu32,
            _ => 0xFF_FFFFu32,
        };
        if ioa > max {
            return Err(MasterError::SendError(format!(
                "IOA {ioa} 超出地址布局 ioa_len={} 字节(最大 {max})",
                self.config.layout.ioa_len
            )));
        }
        Ok(())
    }

    /// Send Single Command.
    pub async fn send_single_command(&self, ioa: u32, value: bool, select: bool, ca: u16, qu: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_single_command(&self.config.layout, ca, ioa, value, select, qu, cot);
        let detail = format!("单点命令 IOA={} val={} sel={} QU={} COT={}", ioa, value, select, qu, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "single_command".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "select": select, "qu": qu, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::SingleCommand, ca, Some(event)).await
    }

    /// Send Double Command.
    pub async fn send_double_command(&self, ioa: u32, value: u8, select: bool, ca: u16, qu: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_double_command(&self.config.layout, ca, ioa, value, select, qu, cot);
        let detail = format!("双点命令 IOA={} val={} sel={} QU={} COT={}", ioa, value, select, qu, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "double_command".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "select": select, "qu": qu, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::DoubleCommand, ca, Some(event)).await
    }

    /// Send Step Command.
    pub async fn send_step_command(&self, ioa: u32, value: u8, select: bool, ca: u16, qu: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_step_command(&self.config.layout, ca, ioa, value, select, qu, cot);
        let detail = format!("步调节命令 IOA={} val={} sel={} QU={} COT={}", ioa, value, select, qu, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "step_command".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "select": select, "qu": qu, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::StepCommand, ca, Some(event)).await
    }

    /// Send Set-point (normalized) command.
    pub async fn send_setpoint_normalized(&self, ioa: u32, nva: i16, select: bool, ca: u16, ql: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_setpoint_normalized(&self.config.layout, ca, ioa, nva, select, ql, cot);
        let detail = format!("归一化设定值 IOA={} val={} sel={} QL={} COT={}", ioa, nva, select, ql, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "setpoint_normalized".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": nva, "select": select, "ql": ql, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::SetpointNormalized, ca, Some(event)).await
    }

    /// Send Set-point (scaled) command.
    pub async fn send_setpoint_scaled(&self, ioa: u32, value: i16, select: bool, ca: u16, ql: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_setpoint_scaled(&self.config.layout, ca, ioa, value, select, ql, cot);
        let detail = format!("标度化设定值 IOA={} val={} sel={} QL={} COT={}", ioa, value, select, ql, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "setpoint_scaled".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "select": select, "ql": ql, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::SetpointScaled, ca, Some(event)).await
    }

    /// Send Set-point (short float) command.
    pub async fn send_setpoint_float(&self, ioa: u32, value: f32, select: bool, ca: u16, ql: u8, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_setpoint_float_command(&self.config.layout, ca, ioa, value, select, ql, cot);
        let detail = format!("浮点设定值 IOA={} val={:.3} sel={} QL={} COT={}", ioa, value, select, ql, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "setpoint_float".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "select": select, "ql": ql, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::SetpointFloat, ca, Some(event)).await
    }

    /// Send Bitstring 32-bit Command (C_BO_NA_1, type 51).
    pub async fn send_bitstring_command(&self, ioa: u32, value: u32, ca: u16, cot: u8) -> Result<(), MasterError> {
        self.check_ioa(ioa)?;
        let frame = build_bitstring_command(&self.config.layout, ca, ioa, value, cot);
        let detail = format!("位串命令 IOA={} val=0x{:08X} COT={}", ioa, value, cot);
        let event = crate::log_entry::DetailEvent {
            kind: "bitstring_command".to_string(),
            payload: serde_json::json!({ "ioa": ioa, "val": value, "cot": cot }),
        };
        self.send_frame_with_event(&frame, &detail, FrameLabel::Bitstring, ca, Some(event)).await
    }

    /// Send a user-supplied APDU as-is. Reuses the I-frame SSN/RSN patching when applicable;
    /// U-frames pass through untouched, S-frames receive only RSN patching.
    pub async fn send_raw_apdu(&self, frame: Vec<u8>) -> Result<(), MasterError> {
        self.send_frame(&frame, "原始报文(用户注入)", FrameLabel::RawApdu, 0).await
    }

    /// Subscribe to control responses (for SbO flow).
    pub fn subscribe_control_responses(&self) -> tokio::sync::broadcast::Receiver<ControlResponse> {
        self.control_tx.subscribe()
    }

    /// Execute a control command with automatic Select-before-Execute.
    /// Sends Select, waits for confirmation, then sends Execute.
    pub async fn send_control_with_sbo(
        &self,
        select_frame: Vec<u8>,
        execute_frame: Vec<u8>,
        ioa: u32,
        detail_prefix: &str,
        label: FrameLabel,
        ca: u16,
    ) -> Result<ControlResult, MasterError> {
        self.send_control_with_sbo_event(select_frame, execute_frame, ioa, detail_prefix, label, ca, None).await
    }

    /// Same as `send_control_with_sbo` but attaches a structured detail event
    /// to the resulting log entries (frontend uses it for i18n rendering).
    /// `select` and `phase` ("select"/"execute") are added to the payload so
    /// the frontend can display the SbO step distinctly.
    pub async fn send_control_with_sbo_event(
        &self,
        select_frame: Vec<u8>,
        execute_frame: Vec<u8>,
        ioa: u32,
        detail_prefix: &str,
        label: FrameLabel,
        ca: u16,
        event: Option<crate::log_entry::DetailEvent>,
    ) -> Result<ControlResult, MasterError> {
        use std::time::Instant;
        // 同一 (CA, IOA, 命令类型) 串行执行: 否则并发命令的 select/execute 确认
        // 会互相顶包(协议无事务号,只能按同键串行化;2026-12 审计 M4 残余)。
        let cmd_type_key = select_frame.get(6).copied().unwrap_or(0);
        let key_lock = self.control_key_lock(ca, ioa, cmd_type_key);
        let _serial = key_lock.lock().await;
        // 广播订阅必须在拿到锁之后: 否则等待期间别人命令的确认会积压在本 rx 里。
        let mut rx = self.control_tx.subscribe();
        let start = Instant::now();
        let mut steps = Vec::new();

        let phase_event = |phase: &str| -> Option<crate::log_entry::DetailEvent> {
            event.as_ref().map(|e| {
                let mut payload = e.payload.clone();
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("phase".to_string(), serde_json::Value::String(phase.to_string()));
                }
                crate::log_entry::DetailEvent { kind: e.kind.clone(), payload }
            })
        };

        // Step 1: Send Select frame
        self.send_frame_with_event(&select_frame, &format!("{} (Select)", detail_prefix), label.clone(), ca, phase_event("select")).await?;
        steps.push(ControlStep {
            action: "select_sent".to_string(),
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
        });

        // Step 2: Wait for Select confirmation (COT=7)
        let cmd_type = select_frame.get(6).copied().unwrap_or(0);
        let select_confirmed = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Self::wait_for_response(&mut rx, ca, ioa, 7, cmd_type),
        ).await;

        match select_confirmed {
            Ok(Ok(resp)) => {
                if !resp.positive {
                    return Err(MasterError::SendError("选择被拒绝 (否定确认)".to_string()));
                }
                steps.push(ControlStep {
                    action: "select_confirmed".to_string(),
                    timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
                });
            }
            Ok(Err(e)) => return Err(MasterError::SendError(format!("等待选择确认失败: {}", e))),
            Err(_) => return Err(MasterError::SendError("选择确认超时 (5s)".to_string())),
        }

        // Step 3: Send Execute frame
        self.send_frame_with_event(&execute_frame, &format!("{} (Execute)", detail_prefix), label, ca, phase_event("execute")).await?;
        steps.push(ControlStep {
            action: "execute_sent".to_string(),
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
        });

        // Step 4: Wait for Execute confirmation (COT=7)
        let exec_type = execute_frame.get(6).copied().unwrap_or(0);
        let exec_confirmed = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            Self::wait_for_response(&mut rx, ca, ioa, 7, exec_type),
        ).await;

        match exec_confirmed {
            Ok(Ok(resp)) => {
                if !resp.positive {
                    return Err(MasterError::SendError("执行被拒绝 (否定确认)".to_string()));
                }
                steps.push(ControlStep {
                    action: "execute_confirmed".to_string(),
                    timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
                });
            }
            Ok(Err(e)) => return Err(MasterError::SendError(format!("等待执行确认失败: {}", e))),
            Err(_) => return Err(MasterError::SendError("执行确认超时 (5s)".to_string())),
        }

        let duration_ms = start.elapsed().as_millis() as u64;
        Ok(ControlResult { steps, duration_ms })
    }

    /// 取(或建)同一 (CA, IOA, 命令类型) 的串行化锁。
    fn control_key_lock(&self, ca: u16, ioa: u32, cmd_type: u8) -> Arc<tokio::sync::Mutex<()>> {
        let mut m = self.control_locks.lock().unwrap();
        if m.len() > 256 {
            // 清理已无人持有的旧键, 防止长时间运行无限增长。
            m.retain(|_, v| Arc::strong_count(v) > 1);
        }
        m.entry((ca, ioa, cmd_type))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Wait for a ControlResponse matching the given CA, IOA, type and COT.
    /// 等同一条控制命令的应答:按 (CA, IOA, 类型标识, COT) 四元组匹配。
    /// - 类型标识: 否则同一 IOA 的不同命令族(单点/双点/带时标变体)确认互相顶包;
    /// - CA: 一条 TCP 连接可挂多个公共地址,同 IOA 同类型的确认若只看 IOA/类型/COT
    ///   会跨 CA 顶包(修 2026-12 M4 残余:此前 ControlResponse 无 CA 字段)。
    /// IEC 104 本身没有事务序号,同 CA 同 IOA 同类型的并发命令仍由 control_key_lock 串行化。
    async fn wait_for_response(
        rx: &mut tokio::sync::broadcast::Receiver<ControlResponse>,
        expected_ca: u16,
        ioa: u32,
        expected_cot: u8,
        expected_type: u8,
    ) -> Result<ControlResponse, String> {
        loop {
            match rx.recv().await {
                Ok(resp)
                    if resp.ca == expected_ca
                        && resp.ioa == ioa
                        && resp.cot == expected_cot
                        && resp.asdu_type == expected_type =>
                {
                    return Ok(resp)
                }
                Ok(_) => continue, // Not our response, keep waiting
                Err(e) => return Err(format!("broadcast recv error: {}", e)),
            }
        }
    }

    async fn send_frame(&self, frame: &[u8], detail: &str, label: FrameLabel, ca: u16) -> Result<(), MasterError> {
        self.send_frame_with_event(frame, detail, label, ca, None).await
    }

    async fn send_frame_with_event(
        &self,
        frame: &[u8],
        detail: &str,
        label: FrameLabel,
        ca: u16,
        event: Option<crate::log_entry::DetailEvent>,
    ) -> Result<(), MasterError> {
        send_async_frame(
            &self.send_lock,
            &self.plain_write_lock,
            &self.protocol,
            &self.ack_notify,
            &self.stream,
            &self.tls_stream_mutex,
            &self.log_collector,
            &self.state_tx,
            frame.to_vec(),
            detail,
            label,
            ca,
            self.config.require_startdt_con,
            event,
        ).await
    }
}

/// Free-function sender shared by `MasterConnection::send_frame_with_event`
/// and the periodic auto-poller. Handles k-window blocking, SSN allocation,
/// pending-ACK tracking for t1, and stream serialization.
#[allow(clippy::too_many_arguments)]
async fn send_async_frame(
    send_lock: &Arc<tokio::sync::Mutex<()>>,
    plain_write_lock: &Arc<std::sync::Mutex<()>>,
    protocol: &Arc<std::sync::Mutex<ProtocolState>>,
    ack_notify: &Arc<tokio::sync::Notify>,
    stream: &Arc<RwLock<Option<MasterStream>>>,
    tls_mutex: &Option<Arc<std::sync::Mutex<MasterStream>>>,
    log_collector: &Option<Arc<LogCollector>>,
    state_tx: &tokio::sync::watch::Sender<MasterState>,
    mut frame: Vec<u8>,
    detail: &str,
    label: FrameLabel,
    ca: u16,
    require_startdt_con: bool,
    event: Option<crate::log_entry::DetailEvent>,
) -> Result<(), MasterError> {
    if frame.len() < 6 {
        return Err(MasterError::SendError(format!("{}: 帧长度过短", detail)));
    }

    // Take the send-lock for the entire allocate-and-write so two concurrent
    // I-frame senders can't interleave SSN allocation with stream writes.
    let _send_guard = send_lock.lock().await;

    let ctrl1 = frame[2];
    let is_iframe = ctrl1 & 0x01 == 0;
    let is_sframe = ctrl1 & 0x03 == 0x01;
    let mut prev_unacked: Option<(u16, Option<std::time::Instant>)> = None;

    if is_iframe {
        // Wait for STARTDT CON before allowing any I-frame on the wire.
        // Cap the wait at t1 — if the peer never confirms STARTDT the link
        // is dead, and the caller should see the failure promptly.
        // require_startdt_con=false 时跳过(兼容忽略 STARTDT ACT 的非标 RTU;仍已发 ACT)。
        if require_startdt_con {
        let startdt_deadline = {
            let s = protocol.lock().unwrap();
            std::time::Instant::now() + s.t1
        };
        loop {
            if !matches!(*state_tx.borrow(), MasterState::Connected) {
                return Err(MasterError::NotConnected);
            }
            let acked = protocol.lock().unwrap().startdt_acked;
            if acked { break; }
            if std::time::Instant::now() >= startdt_deadline {
                return Err(MasterError::SendError(format!("{}: STARTDT CON 在 t1 内未收到", detail)));
            }
            let notif = ack_notify.notified();
            tokio::pin!(notif);
            let _ = tokio::time::timeout(std::time::Duration::from_millis(200), notif).await;
        }
        }

        // Block until pending_acks.len() < k. Re-check on each Notify or
        // every ~100ms; bail out if the connection drops.
        // P0-4: 加 t1 总 deadline——对端停 ACK 但 TESTFR 存活时,窗口可能永不释放,
        // 无总超时则本调用(及 send_lock)永久阻塞。超时按发送失败处理。
        let k_deadline = {
            let s = protocol.lock().unwrap();
            std::time::Instant::now() + s.t1
        };
        loop {
            if !matches!(*state_tx.borrow(), MasterState::Connected) {
                return Err(MasterError::NotConnected);
            }
            let need_wait = {
                let s = protocol.lock().unwrap();
                // k=0 与从站 wait_window 语义一致: 视为关闭 k 窗口流控(兼容配置)。
                s.k > 0 && s.pending_acks.len() >= s.k as usize
            };
            if !need_wait { break; }
            if std::time::Instant::now() >= k_deadline {
                return Err(MasterError::SendError(format!("{}: k 窗口等待 ACK 超时", detail)));
            }
            let notif = ack_notify.notified();
            tokio::pin!(notif);
            let _ = tokio::time::timeout(std::time::Duration::from_millis(200), notif).await;
        }

        let mut s = protocol.lock().unwrap();
        prev_unacked = Some((s.unacked_received, s.pending_ack_deadline));
        let ssn = s.ssn;
        let rsn = s.rsn;
        s.pending_acks.push_back(ssn);
        s.ssn = seq_inc(s.ssn);
        // I-frame piggybacks our RSN — clears any pending S-frame ACK.
        s.unacked_received = 0;
        s.pending_ack_deadline = None;
        let ssn_bytes = (ssn << 1).to_le_bytes();
        let rsn_bytes = (rsn << 1).to_le_bytes();
        frame[2] = ssn_bytes[0];
        frame[3] = ssn_bytes[1];
        frame[4] = rsn_bytes[0];
        frame[5] = rsn_bytes[1];
    } else if is_sframe {
        let mut s = protocol.lock().unwrap();
        let rsn_bytes = (s.rsn << 1).to_le_bytes();
        frame[4] = rsn_bytes[0];
        frame[5] = rsn_bytes[1];
        prev_unacked = Some((s.unacked_received, s.pending_ack_deadline));
        s.unacked_received = 0;
        s.pending_ack_deadline = None;
    }
    // U-frame: leave control field untouched.

    // P0-3: I-frame 序号在写前已提交(ssn 推进 + pending_acks 入队);
    // 任一写失败路径若不回滚会留下 N(S) 空洞与 k 窗口槽位泄漏。
    // 回滚只在写成功前执行;写成功后序号不可回收(对端可能已收到该帧)。
    // 写失败回滚:序号/待确认队列回滚,并恢复被本条帧清掉的对端确认记号
    // (否则"已置 pending_ack_deadline=None 但帧没发出去"会让对端 I 帧再没人确认)。
    let rollback_ssn = || {
        if is_iframe || is_sframe {
            if let Ok(mut s) = protocol.lock() {
                if is_iframe {
                    s.ssn = seq_dec(s.ssn);
                    s.pending_acks.pop_back();
                }
                if let Some((u, d)) = prev_unacked {
                    s.unacked_received = u;
                    s.pending_ack_deadline = d;
                }
            }
        }
    };

    if let Some(mutex) = tls_mutex {
        let mut stream_guard = mutex.lock()
            .map_err(|e| {
                rollback_ssn();
                MasterError::SendError(format!("mutex lock failed: {}", e))
            })?;
        let write_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut written = 0;
        while written < frame.len() {
            match stream_guard.write(&frame[written..]) {
                Ok(0) => {
                    rollback_ssn();
                    return Err(MasterError::SendError(format!("{}: write returned 0", detail)));
                }
                Ok(n) => written += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= write_deadline {
                        rollback_ssn();
                        return Err(MasterError::SendError(format!("{}: write timed out", detail)));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(e) => {
                    rollback_ssn();
                    return Err(MasterError::SendError(format!("{}: {}", detail, e)));
                }
            }
        }
    } else {
        let stream_guard = stream.read().await;
        let s = stream_guard.as_ref()
            .ok_or(MasterError::NotConnected)?;
        match s {
            MasterStream::Plain(s) => {
                let _g = plain_write_lock.lock().unwrap();
                (&*s).write_all(&frame)
                    .map_err(|e| {
                        rollback_ssn();
                        MasterError::SendError(format!("{}: {}", detail, e))
                    })?;
            }
            MasterStream::Tls(_) => {
                rollback_ssn();
                return Err(MasterError::SendError(format!("{}: TLS stream missing mutex", detail)));
            }
        }
    }

    if let Some(lc) = active_lc(log_collector) {
        let mut entry = LogEntry::with_raw_bytes(
            Direction::Tx,
            label,
            format!("{} CA={}", detail, ca),
            frame.to_vec(),
        );
        if let Some(ev) = event {
            entry = entry.with_detail_event(ev.kind, ev.payload);
        }
        lc.try_add(entry);
    }

    Ok(())
}

/// Trait abstraction over "raw write to the wire" so the receive loop can
/// be shared between plain-TCP (cloned `TcpStream`) and TLS (shared
/// `Arc<Mutex<MasterStream>>`) without duplicating the protocol logic.
trait RawWrite {
    fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()>;
}

impl RawWrite for TcpStream {
    fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
        self.write_all(frame)
    }
}

/// 明文路径的“带锁 writer”: 接收线程的 t2/t3 控制帧(t2 S 帧 / t3 TESTFR ACT)与
/// 发送任务的 I/S 帧共享同一 TCP socket,必须与 `send_async_frame`/`disconnect` 用
/// 同一把 `plain_write_lock` 串行化。否则 6 字节控制帧可能插入一条被部分写出的
/// I 帧中间(TCP 无消息边界),对端看到损坏 APDU。TLS 路径由 stream mutex 保证。
struct PlainWriter<'a> {
    stream: &'a TcpStream,
    lock: &'a std::sync::Mutex<()>,
}

impl RawWrite for PlainWriter<'_> {
    fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let _g = self.lock.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::Other, "plain_write_lock poisoned")
        })?;
        self.stream.write_all(frame)
    }
}

struct TlsWriter<'a>(&'a Arc<std::sync::Mutex<MasterStream>>);

impl<'a> RawWrite for TlsWriter<'a> {
    fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
        let mut locked = self
            .0
            .lock()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "stream mutex poisoned"))?;
        locked.write_all(frame)
    }
}

/// Background receive loop for plain TCP connections.
fn receive_loop(
    mut stream: TcpStream,
    received_data: SharedReceivedData,
    log_collector: Option<Arc<LogCollector>>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
    state_tx: tokio::sync::watch::Sender<MasterState>,
    protocol: Arc<std::sync::Mutex<ProtocolState>>,
    ack_notify: Arc<tokio::sync::Notify>,
    control_tx: tokio::sync::broadcast::Sender<ControlResponse>,
    ca_inbox: Option<crate::ca_debouncer::CaInbox>,
    configured_cas: Arc<std::sync::RwLock<Vec<u16>>>,
    broadcast_address: u16,
    layout: crate::layout::AsduLayout,
    plain_write_lock: Arc<std::sync::Mutex<()>>,
) {
    let mut reassembly_buf = Vec::with_capacity(65536);
    let mut read_buf = [0u8; 8192];

    loop {
        if shutdown_flag.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }

        // Tick timers every iteration regardless of read result so t1/t2/t3
        // fire even on a totally idle link. 明文路径的 t2/t3 控制帧经 PlainWriter
        // 持 plain_write_lock 写出,与发送任务串行(避免与部分写出的 I 帧交错)。
        if !tick_timers(
            &protocol,
            &log_collector,
            &mut PlainWriter { stream: &stream, lock: &plain_write_lock },
            &state_tx,
            &shutdown_flag,
        ) {
            break;
        }

        match stream.read(&mut read_buf) {
            Ok(0) => {
                state_tx.send_replace(MasterState::Disconnected);
                if let Some(lc) = active_lc(&log_collector) {
                    lc.try_add(LogEntry::new(Direction::Rx, FrameLabel::ConnectionEvent, "连接已关闭"));
                }
                break;
            }
            Ok(n) => {
                reassembly_buf.extend_from_slice(&read_buf[..n]);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut
                || e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => {
                state_tx.send_replace(MasterState::Disconnected);
                if let Some(lc) = active_lc(&log_collector) {
                    lc.try_add(LogEntry::new(Direction::Rx, FrameLabel::ConnectionEvent, format!("读取错误,连接断开: {}", e)));
                }
                break;
            }
        }

        for frame_data in crate::frame::extract_apdu_frames(&mut reassembly_buf) {
            let pending_points = {
                let _g = plain_write_lock.lock().unwrap();
                process_received_frame(&frame_data, &log_collector, &mut stream, &protocol, &ack_notify, &control_tx, &ca_inbox, &configured_cas, broadcast_address, layout)
            };
            // 入库放在 plain_write_lock 之外:持有写锁去等 received_data 写锁会与
            // 发送路径构成潜在死锁(2026-12 审计 M3)。
            store_received_points(&received_data, pending_points);
        }
    }
}

/// Background receive loop for TLS connections using a shared Mutex.
///
/// TLS streams can't be split for concurrent read+write the way `TcpStream`
/// can, so we serialize access via `Arc<Mutex<MasterStream>>`. Holding the
/// lock across a blocking `read()` would block every send for as long as the
/// peer stays silent — and `native_tls` does not reliably propagate the
/// underlying TCP `set_read_timeout` (especially on macOS Security
/// Framework), so the lock could end up held for many seconds.
///
/// The fix: switch the underlying TCP socket to non-blocking after the TLS
/// handshake completes. `read()` then returns `WouldBlock` immediately when
/// no data is available, we release the lock, sleep briefly, and retry. This
/// caps the worst-case `send_frame` latency at roughly the sleep interval
/// (~5 ms) instead of seconds.
fn receive_loop_mutex(
    stream: Arc<std::sync::Mutex<MasterStream>>,
    received_data: SharedReceivedData,
    log_collector: Option<Arc<LogCollector>>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
    state_tx: tokio::sync::watch::Sender<MasterState>,
    protocol: Arc<std::sync::Mutex<ProtocolState>>,
    ack_notify: Arc<tokio::sync::Notify>,
    control_tx: tokio::sync::broadcast::Sender<ControlResponse>,
    ca_inbox: Option<crate::ca_debouncer::CaInbox>,
    configured_cas: Arc<std::sync::RwLock<Vec<u16>>>,
    broadcast_address: u16,
    layout: crate::layout::AsduLayout,
) {
    if let Ok(locked) = stream.lock() {
        if let MasterStream::Tls(tls) = &*locked {
            let _ = tls.get_ref().set_nonblocking(true);
        }
    }

    let mut reassembly_buf = Vec::with_capacity(65536);
    let mut read_buf = [0u8; 8192];

    loop {
        if shutdown_flag.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }

        // Tick timers; uses TlsWriter so any t2/t3-driven send goes via
        // the same mutex as user sends.
        {
            let mut writer = TlsWriter(&stream);
            if !tick_timers(&protocol, &log_collector, &mut writer, &state_tx, &shutdown_flag) {
                break;
            }
        }

        let read_result = {
            let mut locked = match stream.lock() {
                Ok(s) => s,
                Err(_) => {
                    state_tx.send_replace(MasterState::Disconnected);
                    break;
                }
            };
            locked.read(&mut read_buf)
        };

        match read_result {
            Ok(0) => {
                state_tx.send_replace(MasterState::Disconnected);
                if let Some(lc) = active_lc(&log_collector) {
                    lc.try_add(LogEntry::new(Direction::Rx, FrameLabel::ConnectionEvent, "连接已关闭"));
                }
                break;
            }
            Ok(n) => {
                reassembly_buf.extend_from_slice(&read_buf[..n]);
                for frame_data in crate::frame::extract_apdu_frames(&mut reassembly_buf) {
                    let mut writer = TlsWriter(&stream);
                    let pending_points = process_received_frame(&frame_data, &log_collector, &mut writer, &protocol, &ack_notify, &control_tx, &ca_inbox, &configured_cas, broadcast_address, layout);
                    store_received_points(&received_data, pending_points);
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut => {
                // Release the mutex briefly so a waiting sender can run.
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => {
                state_tx.send_replace(MasterState::Disconnected);
                if let Some(lc) = active_lc(&log_collector) {
                    lc.try_add(LogEntry::new(Direction::Rx, FrameLabel::ConnectionEvent, format!("读取错误,连接断开: {}", e)));
                }
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TickAction {
    SendSFrame(u16),
    SendTestFr,
    DropT1,
    Idle,
}

/// Run one tick of the t1/t2/t3 timer machinery. Returns false if the
/// connection must die.
///
/// **Liveness semantics (TESTFR-driven):** `pending_acks` is *not* used as a
/// drop trigger — many real-world IEC 104 slaves leave their N(R) stuck for
/// long periods after a GI cycle yet are still perfectly responsive. The
/// spec's strict per-I-frame t1 would tear those links down for no good
/// reason. Liveness is instead handled by the t3 + t1 + TESTFR loop:
///
/// 1. Peer silent for ≥ t3 → master sends TESTFR ACT and arms
///    `test_pending_deadline = now + t1`.
/// 2. Any frame received (TESTFR_CON or anything else) clears the deadline
///    via `process_received_frame` — link is alive.
/// 3. Deadline elapses with no peer activity at all → drop.
///
/// `pending_acks` is still tracked for k-window blocking on the send side,
/// but it does not by itself cause a disconnect.
fn tick_timers<W: RawWrite>(
    protocol: &Arc<std::sync::Mutex<ProtocolState>>,
    log_collector: &Option<Arc<LogCollector>>,
    writer: &mut W,
    state_tx: &tokio::sync::watch::Sender<MasterState>,
    shutdown_flag: &Arc<std::sync::atomic::AtomicBool>,
) -> bool {
    let now = std::time::Instant::now();
    let action = {
        let mut s = protocol.lock().unwrap();
        // Drop only when TESTFR ACT was sent and the peer didn't respond
        // with anything within t1.
        let testfr_dead = s
            .test_pending_deadline
            .map(|d| now >= d)
            .unwrap_or(false);
        if testfr_dead {
            TickAction::DropT1
        } else {
            decide_tick(&mut s, now)
        }
    };

    match action {
        TickAction::DropT1 => {
            shutdown_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            state_tx.send_replace(MasterState::Error);
            if let Some(lc) = active_lc(log_collector) {
                lc.try_add(LogEntry::new(
                    Direction::Rx,
                    FrameLabel::ConnectionEvent,
                    "t1 超时: TESTFR ACT 后对端在 t1 内仍无任何响应,链路视为已死,连接关闭",
                ));
            }
            false
        }
        TickAction::SendSFrame(rsn) => {
            let s_frame = build_s_frame(rsn);
            let _ = writer.write_raw(&s_frame);
            log_tx_control_frame(log_collector, FrameLabel::SFrame, &s_frame, || format!("S 帧 (t2 触发的 ACK) RSN={}", rsn));
            true
        }
        TickAction::SendTestFr => {
            let f = TESTFR_ACT;
            let _ = writer.write_raw(&f);
            log_tx_control_frame(log_collector, FrameLabel::UTestAct, &f, || "TESTFR ACT (t3 触发心跳)".to_string());
            true
        }
        TickAction::Idle => true,
    }
}

const TESTFR_ACT: [u8; 6] = [0x68, 0x04, 0x43, 0x00, 0x00, 0x00];
const TESTFR_CON: [u8; 6] = [0x68, 0x04, 0x83, 0x00, 0x00, 0x00];

fn build_s_frame(rsn: u16) -> [u8; 6] {
    let rsn_bytes = (rsn << 1).to_le_bytes();
    [0x68, 0x04, 0x01, 0x00, rsn_bytes[0], rsn_bytes[1]]
}

/// `detail` 是闭包,只在日志开启时才求值,避免在禁用态白白 `format!()`。
fn log_tx_control_frame(
    log_collector: &Option<Arc<LogCollector>>,
    label: FrameLabel,
    frame: &[u8],
    detail: impl FnOnce() -> String,
) {
    if let Some(lc) = active_lc(log_collector) {
        lc.try_add(LogEntry::with_raw_bytes(Direction::Tx, label, detail(), frame.to_vec()));
    }
}

/// Decide which timer fires next, with the protocol lock already held.
///
/// Drop on TESTFR timeout is handled in `tick_timers`; here we only emit
/// new outgoing frames (S-frame for delayed ACK, TESTFR ACT for idle).
fn decide_tick(s: &mut ProtocolState, now: std::time::Instant) -> TickAction {
    if let Some(deadline) = s.pending_ack_deadline {
        if now >= deadline {
            let rsn = s.rsn;
            s.unacked_received = 0;
            s.pending_ack_deadline = None;
            return TickAction::SendSFrame(rsn);
        }
    }
    if s.test_pending_deadline.is_none() && now.saturating_duration_since(s.last_rx) >= s.t3 {
        s.test_pending_deadline = Some(now + s.t1);
        return TickAction::SendTestFr;
    }
    TickAction::Idle
}

/// Process a single received IEC 104 frame, updating protocol state,
/// emitting S-frame ACKs when w is reached, and handling U-frames.
fn process_received_frame<W: RawWrite>(
    data: &[u8],
    log_collector: &Option<Arc<LogCollector>>,
    writer: &mut W,
    protocol: &Arc<std::sync::Mutex<ProtocolState>>,
    ack_notify: &Arc<tokio::sync::Notify>,
    control_tx: &tokio::sync::broadcast::Sender<ControlResponse>,
    ca_inbox: &Option<crate::ca_debouncer::CaInbox>,
    configured_cas: &Arc<std::sync::RwLock<Vec<u16>>>,
    broadcast_address: u16,
    layout: crate::layout::AsduLayout,
) -> Vec<(u16, DataPoint)> {
    if data.len() < 6 { return Vec::new(); }
    let ctrl1 = data[2];
    let now = std::time::Instant::now();

    // Hold the lock once for the whole frame so we don't re-acquire 3-4
    // times back-to-back on the I-frame hot path. All decisions about
    // protocol-state mutation are made here; I/O happens after the drop.
    let mut freed_acks = 0usize;
    let mut force_ack: Option<u16> = None;
    let mut startdt_just_acked = false;
    let mut is_new_iframe = false;
    {
        let mut s = protocol.lock().unwrap();
        s.last_rx = now;
        s.test_pending_deadline = None;

        if ctrl1 & 0x03 == 0x03 {
            // U-frame. STARTDT CON (0x0B) unlocks I-frame transmission.
            if ctrl1 == 0x0B && !s.startdt_acked {
                s.startdt_acked = true;
                startdt_just_acked = true;
            }
        } else if ctrl1 & 0x01 == 0x01 {
            // S-frame piggybacks an RSN.
            let peer_rsn = u16::from_le_bytes([data[4], data[5]]) >> 1;
            let cur_ssn = s.ssn;
            freed_acks = drain_acked(&mut s.pending_acks, peer_rsn, cur_ssn);
        } else if data.len() >= layout.min_frame_len() {
            // I-frame.
            let peer_ssn = u16::from_le_bytes([data[2], data[3]]) >> 1;
            let peer_rsn = u16::from_le_bytes([data[4], data[5]]) >> 1;
            let cur_ssn = s.ssn;
            freed_acks = drain_acked(&mut s.pending_acks, peer_rsn, cur_ssn);
            // V(R) 只能前进:
            // - N(S) == V(R)  → 正常帧,V(R)<-N(S)+1;
            // - N(S) 前于 V(R) → 前向跳号(丢帧),容忍接受 + 计数告警(兼容跳号从站);
            // - N(S) 早于 V(R) → 重复/重传帧:**不得回退 V(R)**,也不重复入库。
            //   旧实现无条件 seq_inc(peer_ssn):对端重传一次就让我方 N(R) 倒退,
            //   对端 k 窗口记账随之回退(2026-12 审计 M1,探针实证)。
            let is_new_frame = if peer_ssn == s.rsn {
                s.rsn = seq_inc(peer_ssn);
                true
            } else if seq_lt(s.rsn, peer_ssn) {
                let gap = peer_ssn.wrapping_sub(s.rsn) & 0x7FFF;
                s.dropped_frames = s.dropped_frames.saturating_add(gap as u64);
                log::warn!(
                    "IEC104 N(S) 不连续: 期望 {} 收到 {} (跳过 {} 帧),累计 dropped_frames={}",
                    s.rsn, peer_ssn, gap, s.dropped_frames
                );
                s.rsn = seq_inc(peer_ssn);
                true
            } else {
                log::warn!(
                    "IEC104 收到重复/回退 I 帧 N(S)={}(期望 {}): 保留 V(R),不重复入库",
                    peer_ssn, s.rsn
                );
                false
            };
            // M_EI_NA_1(类型70,COT=4):从站初始化结束。记录后网关据此发起首次总召。
            if data[6] == 70 {
                s.initialized = true;
            }
            if is_new_frame {
                s.unacked_received = s.unacked_received.saturating_add(1);
                if s.unacked_received >= s.w {
                    force_ack = Some(s.rsn);
                    s.unacked_received = 0;
                    s.pending_ack_deadline = None;
                } else if s.pending_ack_deadline.is_none() {
                    s.pending_ack_deadline = Some(now + s.t2);
                }
            } else if s.pending_ack_deadline.is_none() {
                // 对端重传 = 它没收到我们的确认:让 t2 兜底尽快补一帧 S。
                s.pending_ack_deadline = Some(now + s.t2);
            }
            is_new_iframe = is_new_frame;
        }
    }
    if freed_acks > 0 || startdt_just_acked {
        ack_notify.notify_waiters();
    }

    if ctrl1 & 0x03 == 0x03 {
        log_frame(data, log_collector);
        if ctrl1 == 0x43 {
            let _ = writer.write_raw(&TESTFR_CON);
            log_tx_control_frame(log_collector, FrameLabel::UTestCon, &TESTFR_CON, || "TESTFR CON".to_string());
        }
    } else if ctrl1 & 0x01 == 0x01 {
        log_frame(data, log_collector);
    } else if data.len() >= layout.min_frame_len() {
        // 重复帧不重复入库(上面的 V(R) 判定已过滤),但控制响应仍需回给调用方,
        // 因此 is_control 类型的帧照常解析;监视数据只在新帧时入库。
        let points = if is_new_iframe
            || AsduTypeId::from_u8(data[6]).is_some_and(|t| t.is_control())
        {
            parse_and_store_asdu(data, log_collector, control_tx, ca_inbox, configured_cas, broadcast_address, layout)
        } else {
            Vec::new()
        };
        // 注意:必须放在上面的解析之后、且不得提前 return ——
        // w 阈值触发的 S 帧(ACK)就靠这里发出去,提前返回会让对端 k 窗口永久卡死。
        if let Some(rsn) = force_ack {
            let s_frame = build_s_frame(rsn);
            let _ = writer.write_raw(&s_frame);
            log_tx_control_frame(log_collector, FrameLabel::SFrame, &s_frame, || format!("S 帧 (w 阈值触发) RSN={}", rsn));
        }
        return points;
    }
    Vec::new()
}

/// Pop entries with SSN < peer_rsn (mod 2^15). Returns the count freed.
///
/// `ssn` = 我方下一个待发 N(S)。对端 N(R) 必须落在 `[V(A), V(S)]` 内:
/// 确认了尚未发出的帧(peer_rsn 超前于 ssn)一律忽略 —— 否则 k 窗口槽位被虚假释放,
/// 后续发送会超过对端缓冲区。
fn drain_acked(pending_acks: &mut std::collections::VecDeque<u16>, peer_rsn: u16, ssn: u16) -> usize {
    if seq_lt(ssn, peer_rsn) {
        log::debug!("忽略超前的 N(R)={} (已发 N(S)={})", peer_rsn, ssn);
        return 0;
    }
    let mut count = 0;
    while let Some(&ssn) = pending_acks.front() {
        if seq_lt(ssn, peer_rsn) {
            pending_acks.pop_front();
            count += 1;
        } else {
            break;
        }
    }
    count
}

/// Log a received U-frame.
fn log_frame(data: &[u8], log_collector: &Option<Arc<LogCollector>>) {
    if let Some(lc) = active_lc(log_collector) {
        if let Ok(frame) = crate::frame::parse_apci(data) {
            let summary = crate::frame::format_frame_summary(&frame);
            lc.try_add(LogEntry::with_raw_bytes(
                Direction::Rx,
                FrameLabel::IFrame(summary.clone()),
                summary,
                data.to_vec(),
            ));
        }
    }
}

/// Get the data element size (excluding IOA) for a given ASDU type.
/// Returns (value_bytes, timestamp_len) — timestamp_len is 0, 3 (CP24Time2a)
/// or 7 (CP56Time2a).
fn asdu_element_size(asdu_type: u8) -> Option<(usize, usize)> {
    match asdu_type {
        1  => Some((1, 0)),  // M_SP_NA_1: SIQ
        2  => Some((1, 3)),  // M_SP_TA_1: SIQ + CP24Time2a
        30 => Some((1, 7)),  // M_SP_TB_1: SIQ + CP56Time2a
        3  => Some((1, 0)),  // M_DP_NA_1: DIQ
        4  => Some((1, 3)),  // M_DP_TA_1: DIQ + CP24Time2a
        31 => Some((1, 7)),  // M_DP_TB_1: DIQ + CP56Time2a
        5  => Some((2, 0)),  // M_ST_NA_1: VTI(1) + QDS(1)
        6  => Some((2, 3)),  // M_ST_TA_1: VTI(1) + QDS(1) + CP24Time2a
        32 => Some((2, 7)),  // M_ST_TB_1: VTI(1) + QDS(1) + CP56Time2a
        7  => Some((5, 0)),  // M_BO_NA_1: BSI(4) + QDS(1)
        8  => Some((5, 3)),  // M_BO_TA_1: BSI(4) + QDS(1) + CP24Time2a
        33 => Some((5, 7)),  // M_BO_TB_1: BSI(4) + QDS(1) + CP56Time2a
        9  => Some((3, 0)),  // M_ME_NA_1: NVA(2) + QDS(1)
        10 => Some((3, 3)), // M_ME_TA_1: NVA(2) + QDS(1) + CP24Time2a
        34 => Some((3, 7)),  // M_ME_TD_1: NVA(2) + QDS(1) + CP56Time2a
        21 => Some((2, 0)),  // M_ME_ND_1: NVA(2) only, no QDS, no timestamp
        11 => Some((3, 0)),  // M_ME_NB_1: SVA(2) + QDS(1)
        12 => Some((3, 3)), // M_ME_TB_1: SVA(2) + QDS(1) + CP24Time2a
        35 => Some((3, 7)),  // M_ME_TE_1: SVA(2) + QDS(1) + CP56Time2a
        13 => Some((5, 0)),  // M_ME_NC_1: float(4) + QDS(1)
        14 => Some((5, 3)), // M_ME_TC_1: float(4) + QDS(1) + CP24Time2a
        36 => Some((5, 7)),  // M_ME_TF_1: float(4) + QDS(1) + CP56Time2a
        15 => Some((5, 0)),  // M_IT_NA_1: BCR(4+1)
        37 => Some((5, 7)),  // M_IT_TB_1: BCR(4+1) + CP56Time2a
        // M_PS_NA_1(20): SCD(4) + QDS(1) —— 每个对象展开为 16 个单点(见专用分支)。
        20 => Some((5, 0)),
        // M_EP_TD/TE/TF_1(38/39/40): SE/SEP/OCI + (QDP) + CP16(2) + CP56(7),
        // 时标内嵌于元素尾部,由专用解码路径处理。
        38 => Some((10, 0)),
        39 => Some((11, 0)),
        40 => Some((11, 0)),
        100 => Some((1, 0)), // C_IC_NA_1: QOI
        101 => Some((1, 0)), // C_CI_NA_1: QCC
        103 => Some((7, 0)), // C_CS_NA_1: CP56Time2a
        _ => None,
    }
}

/// 提取 + 判定 ASDU 帧的 CA 是否为"未知 CA"(广播召唤自动学习用)。
/// 满足以下两个条件就调用 `on_unknown`:
///   - `ca != broadcast_address`(从站协议错误地把广播地址回灌时丢弃)
///   - `ca ∉ configured_cas`
///
/// `data` 必须至少 12 字节(I 帧含 CA 的最小长度)。
fn filter_unknown_ca(
    data: &[u8],
    configured_cas: &[u16],
    broadcast_address: u16,
    layout: crate::layout::AsduLayout,
    mut on_unknown: impl FnMut(u16),
) {
    if data.len() < layout.min_frame_len() { return; }
    let typeid = data[6];
    // 命令类响应(C_IC=100 / C_CI=101 / C_CS=103)的 CA 仅 echo 广播地址,不代表
    // "有数据点的从站"。部分工业从站(如 Goldwind)协议异常时会用自己 CA 回 ActCon,
    // 学进 debouncer 会污染连接树。命令响应一律不学。
    if AsduTypeId::from_u8(typeid).is_some_and(|t| t.is_control()) || matches!(typeid, 100 | 101 | 103) { return; }
    // 注:v1.10.2 曾在此跳过 VSQ 低 7 位为 0 的帧,但实际现场反馈:
    // 用户希望"收到了的 CA"都能在树里看到,即使从站对该 CA 回的是 N=0 空数据帧
    // (Goldwind `M_DP_NA_1 CA=3 N=0`)—— 空节点本身就是从站协议异常的可视化信号。
    // v1.10.3 起恢复学 N=0 帧的 CA,只保留命令响应类型黑名单。
    let ca = layout.read_ca(data, 8 + layout.cot_len as usize).unwrap_or(0);
    if ca != broadcast_address && !configured_cas.contains(&ca) {
        on_unknown(ca);
    }
}

/// Parse ASDU from an I-frame and store data points.
fn parse_and_store_asdu(
    data: &[u8],
    log_collector: &Option<Arc<LogCollector>>,
    control_tx: &tokio::sync::broadcast::Sender<ControlResponse>,
    ca_inbox: &Option<crate::ca_debouncer::CaInbox>,
    configured_cas: &Arc<std::sync::RwLock<Vec<u16>>>,
    broadcast_address: u16,
    layout: crate::layout::AsduLayout,
) -> Vec<(u16, DataPoint)> {
    if data.len() < layout.min_frame_len() { return Vec::new(); }

    let asdu_type = data[6];
    let vsq = data[7];
    let sq = vsq & 0x80 != 0;
    let num_objects = (vsq & 0x7F) as usize;
    let cause = data[8];
    // 对象区起点: ASDU 头 = 类型(1) + VSQ(1) + COT(cot_len) + CA(ca_len)
    let obj_base = 8 + layout.cot_len as usize + layout.ca_len as usize;

    // Handle all control command responses (45-51 / 58-64), including bitstring
    // and CP56Time2a variants: COT=7 (confirm) or COT=10 (terminate).
    if AsduTypeId::from_u8(asdu_type).is_some_and(|t| t.is_control()) {
        let cot = cause & 0x3F;
        let positive = cause & 0x40 == 0; // bit 6 = 0 means positive
        if let Some((ioa, _)) = layout.read_ioa(data, obj_base) {
            let type_name = AsduTypeId::from_u8(asdu_type)
                .map(|t| t.name().to_string())
                .unwrap_or_else(|| format!("Type{}", asdu_type));
            let ca = layout.read_ca(data, 8 + layout.cot_len as usize).unwrap_or(0);

            if let Some(lc) = active_lc(log_collector) {
                let pn_str = if positive { "肯定" } else { "否定" };
                let cot_str = match cot {
                    7 => "激活确认",
                    10 => "激活终止",
                    _ => "未知",
                };
                lc.try_add(LogEntry::with_raw_bytes(
                    Direction::Rx,
                    FrameLabel::IFrame(type_name),
                    format!("控制响应 IOA={} COT={}({}) P/N={} CA={}", ioa, cot, cot_str, pn_str, ca),
                    data.to_vec(),
                ));
            }

            let _ = control_tx.send(ControlResponse {
                ca,
                ioa,
                asdu_type,
                cot,
                positive,
            });
        }
        return Vec::new();
    }
    let ca = layout.read_ca(data, 8 + layout.cot_len as usize).unwrap_or(0);

    // 未知 CA 喂给 debouncer(仅当 inbox 注入时)。
    // 短时 read guard,直接 contains 不 clone Vec —— 广播 GI 高峰每秒 N 帧涌入时
    // 每帧省一次 Vec::clone + alloc。filter_unknown_ca 内部仅做几次比较,持锁时间极短。
    if let Some(inbox) = ca_inbox.as_ref() {
        if let Ok(g) = configured_cas.read() {
            filter_unknown_ca(data, &g, broadcast_address, layout, |c| inbox.push(c));
        }
    }

    if let Some(lc) = active_lc(log_collector) {
        let type_name = AsduTypeId::from_u8(asdu_type)
            .map(|t| t.name().to_string())
            .unwrap_or_else(|| format!("Type{}", asdu_type));
        lc.try_add(LogEntry::with_raw_bytes(
            Direction::Rx,
            FrameLabel::IFrame(type_name.clone()),
            format!("{} CA={} n={} COT={} SQ={}", type_name, ca, num_objects, cause, sq as u8),
            data.to_vec(),
        ));
    }

    // 未知类型直接跳过并告警,不兜成 M_SP_NA_1:否则未知类型点会以单点遥信入库,
    // 与真实点位互相覆盖(P1-3)。
    let Some(asdu_id) = AsduTypeId::from_u8(asdu_type) else {
        log::warn!("收到未知 ASDU 类型 {} 的 I 帧(CA={}, COT={}),跳过(不落点表)", asdu_type, ca, cause);
        return Vec::new();
    };
    let test_mode = cause & 0x80 != 0;
    let mut points = Vec::with_capacity(num_objects * 2);

    // M_EI_NA_1 (70): 从站初始化结束(COT=4, IOA=0, COI 1 字节)。
    // initialized 状态已在帧处理路径记录;此处不落点表,仅输出结构化日志。
    if asdu_type == 70 {
        let coi = data.get(obj_base).copied().unwrap_or(0);
        if let Some(lc) = active_lc(log_collector) {
            lc.try_add(LogEntry::new(
                Direction::Rx,
                FrameLabel::EndOfInitialization,
                format!("M_EI_NA_1 从站初始化结束 COI={} CA={}", coi & 0x7F, ca),
            ));
        }
        return Vec::new();
    }

    // M_PS_NA_1 (20): 每对象 SCD(4 字节:低 16 位=16 个单点状态,
    // 高 16 位=变位检测位)+ QDS(1)。一个对象展开为 16 个单点;
    // SQ=1 时对象间 IOA 递增 16(IEC 60870-5-101)。
    if asdu_type == 20 {
        const SCD_ELEM: usize = 5;
        let mut off = obj_base;
        let mut obj_base_ioa: u32 = 0;
        for i in 0..num_objects {
            if !sq || i == 0 {
                match layout.read_ioa(data, off) {
                    Some((v, n)) => { obj_base_ioa = v; off += n; }
                    None => break,
                }
            }
            let obj_ioa = if sq { obj_base_ioa + i as u32 * 16 } else { obj_base_ioa };
            if off + SCD_ELEM > data.len() { break; }
            let st = u16::from_le_bytes([data[off], data[off + 1]]);
            let quality = crate::decode::quality_from_qds(data[off + 4]);
            for n in 0..16u32 {
                let mut p = DataPoint::with_value(
                    obj_ioa + n,
                    asdu_id,
                    DataPointValue::SinglePoint { value: st & (1 << n) != 0 },
                );
                p.quality = quality;
                p.test = test_mode;
                points.push(p);
            }
            off += SCD_ELEM;
        }
    } else {
    let elem_size = match asdu_element_size(asdu_type) {
        Some((base, ts_len)) => base + ts_len,
        None => return Vec::new(), // Unknown type, skip
    };

    let mut obj_offset = obj_base;
    let mut base_ioa: u32 = 0;

    for i in 0..num_objects {
        if !sq || i == 0 {
            match layout.read_ioa(data, obj_offset) {
                Some((v, n)) => { base_ioa = v; obj_offset += n; }
                None => break,
            }
        }

        let ioa = if sq { base_ioa + i as u32 } else { base_ioa };

        if obj_offset + elem_size > data.len() { break; }

        let value = match asdu_type {
            1 | 2 | 30 => {
                let siq = data[obj_offset];
                DataPointValue::SinglePoint { value: siq & 0x01 != 0 }
            }
            3 | 4 | 31 => {
                let diq = data[obj_offset];
                DataPointValue::DoublePoint { value: diq & 0x03 }
            }
            5 | 6 | 32 => {
                let vti = data[obj_offset];
                let value = (vti & 0x7F) as i8;
                let transient = vti & 0x80 != 0;
                DataPointValue::StepPosition { value, transient }
            }
            7 | 8 | 33 => {
                let bsi = u32::from_le_bytes([
                    data[obj_offset], data[obj_offset + 1],
                    data[obj_offset + 2], data[obj_offset + 3],
                ]);
                DataPointValue::Bitstring { value: bsi }
            }
            9 | 10 | 34 | 21 => {
                let nva = i16::from_le_bytes([data[obj_offset], data[obj_offset + 1]]);
                DataPointValue::Normalized { value: nva as f32 / layout.norm_divisor_f() }
            }
            11 | 12 | 35 => {
                let sva = i16::from_le_bytes([data[obj_offset], data[obj_offset + 1]]);
                DataPointValue::Scaled { value: sva }
            }
            13 | 14 | 36 => {
                let fval = f32::from_le_bytes([
                    data[obj_offset], data[obj_offset + 1],
                    data[obj_offset + 2], data[obj_offset + 3],
                ]);
                DataPointValue::ShortFloat { value: fval }
            }
            15 | 37 => {
                let counter = i32::from_le_bytes([
                    data[obj_offset], data[obj_offset + 1],
                    data[obj_offset + 2], data[obj_offset + 3],
                ]);
                let bcr = data[obj_offset + 4];
                let carry = bcr & 0x20 != 0;
                let adjusted = bcr & 0x40 != 0;
                let sequence = bcr & 0x1F;
                DataPointValue::IntegratedTotal { value: counter, carry, sequence, adjusted }
            }
            // M_EP_TD/TE/TF_1 (38/39/40): 定长元素,时标内嵌于元素尾部
            // (见下方 timestamp 分支)。
            38 | 39 | 40 => {
                let b = data[obj_offset];
                if asdu_type == 40 {
                    // M_EP_TF_1: OCI = 4 路输出电路各 2 bit;按原始位保留。
                    DataPointValue::Bitstring { value: b as u32 }
                } else {
                    // SE/SEP: 状态 2 bit,与 DPI 语义一致(0/3 不确定,1=OFF,2=ON)。
                    DataPointValue::DoublePoint { value: b & 0x03 }
                }
            }
            _ => break,
        };

        // 解出品质,填到点上(此前主站只解值、品质恒为 good)。
        // SP/DP 的 bit0 是状态值不是 OV,只取高 4 位;ST/BO/ME 用完整 QDS
        // (含 OV);IT 仅 IV 在 BCR bit8。
        let quality = match asdu_type {
            1 | 2 | 30 | 3 | 4 | 31 => {
                let b = data[obj_offset];
                QualityFlags {
                    ov: false,
                    bl: b & 0x10 != 0,
                    sb: b & 0x20 != 0,
                    nt: b & 0x40 != 0,
                    iv: b & 0x80 != 0,
                }
            }
            5 | 6 | 32 => crate::decode::quality_from_qds(data[obj_offset + 1]),
            7 | 8 | 33 | 13 | 14 | 36 => crate::decode::quality_from_qds(data[obj_offset + 4]),
            9 | 10 | 34 | 11 | 12 | 35 => crate::decode::quality_from_qds(data[obj_offset + 2]),
            15 | 37 => QualityFlags { iv: data[obj_offset + 4] & 0x80 != 0, ..Default::default() },
            // M_EP_TD_1 (38): QDP 内嵌于 SE 字节 bit2-7。
            38 => {
                let b = data[obj_offset];
                QualityFlags {
                    bl: b & 0x10 != 0,
                    sb: b & 0x20 != 0,
                    nt: b & 0x40 != 0,
                    iv: b & 0x80 != 0,
                    ov: false,
                }
            }
            // M_EP_TE/TF_1 (39/40): QDP 为独立字节(状态字节之后)。
            39 | 40 => crate::decode::quality_from_qds(data[obj_offset + 1]),
            _ => QualityFlags::good(),
        };

        // 时标解码:
        // - CP56(7 字节,尾部)直接解码;
        // - CP24(3 字节,尾部,TA 变体)以本地时钟重建完整时刻(分针回绕退 1 小时);
        // - M_EP(38/39/40)时标内嵌于元素尾部(38: +3;39/40: +4)。
        let ts_len = asdu_element_size(asdu_type).map(|(_, t)| t).unwrap_or(0);
        let timestamp = match asdu_type {
            38 | 39 | 40 => {
                let ts_off = obj_offset + if asdu_type == 38 { 3 } else { 4 };
                if obj_offset + elem_size <= data.len() && ts_off + 7 <= data.len() {
                    crate::decode::decode_cp56time2a(&data[ts_off..ts_off + 7])
                        .and_then(|t| t.to_datetime())
                } else {
                    None
                }
            }
            _ => {
                if ts_len == 7 && obj_offset + elem_size <= data.len() {
                    let ts_off = obj_offset + (elem_size - 7);
                    crate::decode::decode_cp56time2a(&data[ts_off..ts_off + 7])
                        .and_then(|t| t.to_datetime())
                } else if ts_len == 3 && obj_offset + elem_size <= data.len() {
                    let ts_off = obj_offset + (elem_size - 3);
                    crate::decode::decode_cp24time2a(&data[ts_off..ts_off + 3])
                        .and_then(|t| crate::decode::cp24_to_datetime(t.minute, t.millisecond))
                } else {
                    None
                }
            }
        };
        obj_offset += elem_size;
        let mut point = DataPoint::with_value(ioa, asdu_id, value);
        point.quality = quality;
        point.timestamp = timestamp;
        point.test = test_mode;
        points.push(point);
    }
    } // 定长对象分支(非 M_EI / M_PS)

    // 入库交给调用方做(见 store_received_points):收包线程要在**释放**
    // plain_write_lock 之后再取 received_data 写锁,否则"持写锁等异步锁"会与
    // 发送路径构成潜在死锁(2026-12 审计 M3)。每个点仍带自己的 CA,
    // 同一 TCP 连接上的多公共地址互不覆盖。
    if points.is_empty() {
        Vec::new()
    } else {
        points.into_iter().map(|p| (ca, p)).collect()
    }
}

/// 把解析出的点位写入 `received_data`(批量一次写锁)。
/// 找不到 tokio 运行时上下文时**报错**而不是静默丢数据(旧实现静默丢弃)。
fn store_received_points(received_data: &SharedReceivedData, points: Vec<(u16, DataPoint)>) {
    if points.is_empty() {
        return;
    }
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let rd = received_data.clone();
            handle.block_on(async {
                let mut maps = rd.write().await;
                for (ca, p) in points {
                    maps.insert(ca, p);
                }
            });
        }
        Err(_) => log::error!(
            "收包线程缺少 tokio 运行时上下文,{} 个点位未入库(数据丢失)",
            points.len()
        ),
    }
}

// --- Command frame builders ---

/// ASDU 头: 类型标识 + VSQ + COT(+OA) + CA。APCI 6 字节由调用方另加。
fn asdu_header(
    layout: &crate::layout::AsduLayout,
    type_id: u8,
    vsq: u8,
    cause: u8,
    originator: u8,
    ca: u16,
) -> Vec<u8> {
    let mut h = Vec::with_capacity(layout.asdu_header_len());
    h.push(type_id);
    h.push(vsq);
    layout.write_cot(&mut h, cause & 0x3F, false, false, originator);
    layout.write_ca(&mut h, ca);
    h
}

/// I 帧骨架: APCI(0x68+len+4 控制域, SSN/RSN 由发送路径回填) + ASDU 头。
fn i_frame_prefix(
    layout: &crate::layout::AsduLayout,
    type_id: u8,
    vsq: u8,
    cause: u8,
    ca: u16,
) -> Vec<u8> {
    let mut f = vec![0x68, 0x00, 0x00, 0x00, 0x00, 0x00];
    f.extend(asdu_header(layout, type_id, vsq, cause, 0, ca));
    f
}

/// 收尾: 回填 APCI 长度字段(字节 1 = 除 0x68 外的总长)。
fn finish_i_frame(mut f: Vec<u8>) -> Vec<u8> {
    f[1] = (f.len() - 2) as u8;
    f
}

fn build_gi_command(layout: &crate::layout::AsduLayout, ca: u16, qoi: u8, cot: u8, with_ioa: bool) -> Vec<u8> {
    // COT 字节低 6 位为 cause(bit6/7 为 negative/test);mask 防上游传入非法值污染帧。
    let mut f = i_frame_prefix(layout, 100, 0x01, cot & 0x3F, ca);
    // 标准 C_IC_NA_1 = IOA=0 + QOI(IEC 60870-5-101/104;lib60870 同);
    // with_ioa=false 仅用于兼容省略 IOA 的非标方言。
    if with_ioa {
        layout.write_ioa(&mut f, 0);
    }
    f.push(qoi);
    finish_i_frame(f)
}

fn build_clock_sync_command(layout: &crate::layout::AsduLayout, ca: u16) -> Vec<u8> {
    // P2-14: 复用 asdu_encode::encode_cp56time2a —— 含星期(DOW)位与正确位布局,
    // 严格校验 DOW 的从站可正常对时;同时省去 format!().parse() 的重复堆分配。
    let now = chrono::Utc::now();
    let mut f = i_frame_prefix(layout, 103, 0x01, 6, ca);
    layout.write_ioa(&mut f, 0);
    f.extend_from_slice(&crate::asdu_encode::encode_cp56time2a(now, false));
    finish_i_frame(f)
}

fn build_counter_read_command(layout: &crate::layout::AsduLayout, ca: u16, qcc: u8, cot: u8, with_ioa: bool) -> Vec<u8> {
    // COT 字节低 6 位为 cause(bit6/7 为 negative/test);mask 防上游传入非法值污染帧。
    let mut f = i_frame_prefix(layout, 101, 0x01, cot & 0x3F, ca);
    if with_ioa {
        layout.write_ioa(&mut f, 0);
    }
    f.push(qcc);
    finish_i_frame(f)
}

fn build_single_command(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: bool, select: bool, qu: u8, cot: u8) -> Vec<u8> {
    let mut sco = (qu & 0x1F) << 2;
    if value { sco |= 0x01; }
    if select { sco |= 0x80; }
    let mut f = i_frame_prefix(layout, 45, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.push(sco);
    finish_i_frame(f)
}

fn build_double_command(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: u8, select: bool, qu: u8, cot: u8) -> Vec<u8> {
    let mut dco = (value & 0x03) | ((qu & 0x1F) << 2);
    if select { dco |= 0x80; }
    let mut f = i_frame_prefix(layout, 46, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.push(dco);
    finish_i_frame(f)
}

fn build_step_command(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: u8, select: bool, qu: u8, cot: u8) -> Vec<u8> {
    let mut rco = (value & 0x03) | ((qu & 0x1F) << 2);
    if select { rco |= 0x80; }
    let mut f = i_frame_prefix(layout, 47, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.push(rco);
    finish_i_frame(f)
}

fn build_setpoint_normalized(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, nva: i16, select: bool, ql: u8, cot: u8) -> Vec<u8> {
    let nva_bytes = nva.to_le_bytes();
    let mut qos = ql & 0x7F;
    if select { qos |= 0x80; }
    let mut f = i_frame_prefix(layout, 48, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.extend_from_slice(&nva_bytes);
    f.push(qos);
    finish_i_frame(f)
}

fn build_setpoint_scaled(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: i16, select: bool, ql: u8, cot: u8) -> Vec<u8> {
    let sva_bytes = value.to_le_bytes();
    let mut qos = ql & 0x7F;
    if select { qos |= 0x80; }
    let mut f = i_frame_prefix(layout, 49, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.extend_from_slice(&sva_bytes);
    f.push(qos);
    finish_i_frame(f)
}

fn build_setpoint_float_command(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: f32, select: bool, ql: u8, cot: u8) -> Vec<u8> {
    let val_bytes = value.to_le_bytes();
    let mut qos = ql & 0x7F;
    if select { qos |= 0x80; }
    let mut f = i_frame_prefix(layout, 50, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.extend_from_slice(&val_bytes);
    f.push(qos);
    finish_i_frame(f)
}

fn build_bitstring_command(layout: &crate::layout::AsduLayout, ca: u16, ioa: u32, value: u32, cot: u8) -> Vec<u8> {
    let val_bytes = value.to_le_bytes();
    let mut f = i_frame_prefix(layout, 51, 0x01, cot, ca);
    layout.write_ioa(&mut f, ioa);
    f.extend_from_slice(&val_bytes);
    finish_i_frame(f)
}

#[derive(Debug, thiserror::Error)]
pub enum MasterError {
    #[error("already connected")]
    AlreadyConnected,
    #[error("not connected")]
    NotConnected,
    #[error("connection error: {0}")]
    ConnectionError(String),
    #[error("TLS error: {0}")]
    TlsError(String),
    #[error("send error: {0}")]
    SendError(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_asdu_element_size_m_me_nd_1() {
        // M_ME_ND_1 (21): 2 字节 NVA,无 QDS、无时标。
        // 必须与 decode.rs::asdu_element_size 镜像一致(两处注释要求)。
        assert_eq!(asdu_element_size(21), Some((2, 0)));
        // 对照:带品质的 M_ME_NA_1 (9) 多一个 QDS 字节
        assert_eq!(asdu_element_size(9), Some((3, 0)));
    }

    #[test]
    fn test_asdu_element_size_cp24_types() {
        // CP24Time2a (TA) 变体:值段与 NA 相同,时标 3 字节。
        assert_eq!(asdu_element_size(2), Some((1, 3)));   // M_SP_TA_1
        assert_eq!(asdu_element_size(4), Some((1, 3)));   // M_DP_TA_1
        assert_eq!(asdu_element_size(6), Some((2, 3)));   // M_ST_TA_1
        assert_eq!(asdu_element_size(10), Some((3, 3)));  // M_ME_TA_1
        assert_eq!(asdu_element_size(12), Some((3, 3)));  // M_ME_TB_1
        assert_eq!(asdu_element_size(14), Some((5, 3)));  // M_ME_TC_1
        // CP56 对照
        assert_eq!(asdu_element_size(30), Some((1, 7)));  // M_SP_TB_1
    }

    #[test]
    fn test_master_config_default() {
        let config = MasterConfig::default();
        assert_eq!(config.port, 2404);
        assert_eq!(config.common_address, 1);
        assert!(!config.tls.enabled);
    }

    #[test]
    fn test_tls_config_default() {
        let tls = TlsConfig::default();
        assert!(!tls.enabled);
        assert!(tls.ca_file.is_empty());
        assert!(tls.cert_file.is_empty());
        assert!(tls.key_file.is_empty());
        assert!(!tls.accept_invalid_certs);
    }

    #[test]
    fn test_tls_version_policy_default_is_auto() {
        let v = TlsVersionPolicy::default();
        assert_eq!(v, TlsVersionPolicy::Auto);
    }

    #[test]
    fn test_tls_config_default_version_is_auto() {
        let cfg = TlsConfig::default();
        assert_eq!(cfg.version, TlsVersionPolicy::Auto);
    }

    #[test]
    fn test_tls_version_policy_serde_snake_case() {
        let auto = serde_json::to_string(&TlsVersionPolicy::Auto).unwrap();
        let v12  = serde_json::to_string(&TlsVersionPolicy::Tls12Only).unwrap();
        let v13  = serde_json::to_string(&TlsVersionPolicy::Tls13Only).unwrap();
        assert_eq!(auto, "\"auto\"");
        assert_eq!(v12, "\"tls12_only\"");
        assert_eq!(v13, "\"tls13_only\"");
    }

    #[test]
    fn test_tls_config_deserialize_without_version_field_defaults_to_auto() {
        let json = r#"{"enabled": true}"#;
        let cfg: TlsConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.version, TlsVersionPolicy::Auto);
        assert!(cfg.enabled);
    }

    #[test]
    fn test_build_gi_command() {
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 1, 0x14, 6, true);
        assert_eq!(frame[0], 0x68);
        assert_eq!(frame[6], 100);
        assert_eq!(frame[8], 6);
        assert_eq!(frame[15], 0x14);
    }

    #[test]
    fn test_build_gi_command_custom_qoi() {
        // QOI=21 (group 1 interrogation)
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 2, 21, 6, true);
        assert_eq!(frame[15], 21);
        assert_eq!(frame[10], 2u16.to_le_bytes()[0]);
    }

    #[test]
    fn master_config_default_broadcast_addr_is_ffff() {
        let cfg = MasterConfig::default();
        assert_eq!(cfg.broadcast_address, 0xFFFF);
    }

    #[test]
    fn test_build_counter_read_command_custom_qcc() {
        // QCC=0x45 = total + freeze (group 1)
        let frame = build_counter_read_command(&crate::layout::AsduLayout::default(), 1, 0x45, 6, true);
        assert_eq!(frame[6], 101);
        assert_eq!(frame[15], 0x45);
    }

    #[test]
    fn test_seq_lt_wraparound() {
        // Within window
        assert!(seq_lt(0, 1));
        assert!(seq_lt(100, 200));
        assert!(!seq_lt(1, 0));
        // Equal is not strictly less than
        assert!(!seq_lt(5, 5));
        // Wrap: 32767 -> 0 should be "less than" because diff=1
        assert!(seq_lt(32767, 0));
        assert!(seq_lt(32766, 1));
    }

    #[test]
    fn test_seq_inc_wraparound() {
        assert_eq!(seq_inc(0), 1);
        assert_eq!(seq_inc(32767), 0);
    }

    #[test]
    fn received_frame_decodes_quality_onto_point() {
        // parse_and_store_asdu 内部用 Handle::block_on 落库,真实路径跑在
        // spawn_blocking 线程上;此处用一条普通 OS 线程(非 runtime worker)
        // 进入 runtime 上下文调用,避免 "runtime within runtime" panic。
        let rt = tokio::runtime::Runtime::new().unwrap();
        let received: SharedReceivedData = Arc::new(RwLock::new(MasterReceivedData::new()));
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        // M_ME_NC_1(type 13),1 对象,COT=3,CA=1,IOA=100,float 0.0,QDS=NT(0x40)
        let frame: Vec<u8> = vec![
            0x68, 0x14, 0, 0, 0, 0, // start + len + APCI
            13, 0x01, 3, 0x00,      // type / vsq(1 obj,SQ=0) / cot / oa
            1, 0,                   // CA=1
            100, 0, 0,              // IOA=100
            0, 0, 0, 0,             // IEEE float 0.0
            0x40,                   // QDS = NT
        ];
        let handle = rt.handle().clone();
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));
        let parsed = std::thread::scope(|s| {
            s.spawn(|| {
                let _g = handle.enter();
                parse_and_store_asdu(&frame, &None, &tx, &None, &configured_cas, 0xFFFF, crate::layout::AsduLayout::default())
            }).join().unwrap()
        });
        rt.block_on(async {
            for (ca, p) in parsed {
                received.write().await.insert(ca, p);
            }
        });

        let guard = received.try_read().unwrap();
        let pts = guard.all_sorted();
        let (_, p) = pts.iter().find(|(_, p)| p.ioa == 100).expect("point should be stored");
        assert!(p.quality.nt, "NT 应解码到点上");
        assert!(!p.quality.iv && !p.quality.ov && !p.quality.bl && !p.quality.sb, "未置位品质应为 false");
    }

    #[test]
    fn unknown_asdu_type_frame_is_skipped_not_stored() {
        // 回归 P1-3:未知 ASDU 类型帧必须被跳过(告警)而非兜成 M_SP_NA_1 入库,
        // 否则未知类型点会与真实单点遥信互相覆盖。
        let rt = tokio::runtime::Runtime::new().unwrap();
        let received: SharedReceivedData = Arc::new(RwLock::new(MasterReceivedData::new()));
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        // type=250(未定义),1 对象,COT=3,CA=1,IOA=100。
        let frame: Vec<u8> = vec![
            0x68, 0x10, 0, 0, 0, 0, // start + len + APCI
            250, 0x01, 3, 0x00,     // type(未知) / vsq(1 obj,SQ=0) / cot / oa
            1, 0,                   // CA=1
            100, 0, 0,              // IOA=100
            0x00,                   // SIQ
        ];
        let handle = rt.handle().clone();
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));
        let parsed = std::thread::scope(|s| {
            s.spawn(|| {
                let _g = handle.enter();
                parse_and_store_asdu(&frame, &None, &tx, &None, &configured_cas, 0xFFFF, crate::layout::AsduLayout::default())
            }).join().unwrap()
        });
        rt.block_on(async {
            for (ca, p) in parsed {
                received.write().await.insert(ca, p);
            }
        });

        let guard = received.try_read().unwrap();
        assert_eq!(guard.total_len(), 0, "未知 ASDU 类型帧不应落任何点");
        assert!(guard.ca_map(1).is_none(), "未知 ASDU 类型不应生成 CA=1 映射");
    }

    #[tokio::test]
    async fn master_logs_tx_testfr_con_on_received_testfr_act() {
        // 回归:主站收到 TESTFR ACT(0x43)会回发 TESTFR CON(0x83),
        // 这条 TX 帧必须出现在通信日志里(此前 write_raw 后漏记)。
        struct VecWriter(Vec<u8>);
        impl RawWrite for VecWriter {
            fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
                self.0.extend_from_slice(frame);
                Ok(())
            }
        }

        let received: SharedReceivedData = Arc::new(RwLock::new(MasterReceivedData::new()));
        let collector = Arc::new(LogCollector::new());
        let log: Option<Arc<LogCollector>> = Some(collector.clone());
        let mut writer = VecWriter(Vec::new());
        let protocol = Arc::new(std::sync::Mutex::new(ProtocolState::new(
            std::time::Duration::from_secs(15),
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(20),
            12,
            8,
        )));
        let ack_notify = Arc::new(tokio::sync::Notify::new());
        let (control_tx, _rx) = tokio::sync::broadcast::channel(8);
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));

        let testfr_act = [0x68u8, 0x04, 0x43, 0x00, 0x00, 0x00];
        let _ = received;
        process_received_frame(
            &testfr_act, &log, &mut writer, &protocol,
            &ack_notify, &control_tx, &None, &configured_cas, 0xFFFF,
            crate::layout::AsduLayout::default(),
        );

        // 链路上确实回发了 TESTFR CON
        assert_eq!(writer.0, vec![0x68, 0x04, 0x83, 0x00, 0x00, 0x00], "应回发 TESTFR CON");

        // 通信日志里必须有一条 Tx / UTestCon
        let logs = collector.get_all().await;
        assert!(
            logs.iter().any(|e| matches!(e.direction, Direction::Tx)
                && matches!(e.frame_label, FrameLabel::UTestCon)),
            "通信日志应记录 TX TESTFR CON,实际: {:?}",
            logs.iter()
                .map(|e| (format!("{:?}", e.direction), e.frame_label.name()))
                .collect::<Vec<_>>()
        );
    }

    /// P2-12: N(S) 跳号(丢帧)不再静默接受 —— 前向跳号递增 dropped_frames,
    /// 连续/重传/回绕均不误计;跳号帧本身仍被接受(兼容非标从站)。
    #[test]
    fn rx_counts_ns_gaps_as_dropped_frames() {
        struct VecWriter(Vec<u8>);
        impl RawWrite for VecWriter {
            fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
                self.0.extend_from_slice(frame);
                Ok(())
            }
        }
        // 构造完整 M_SP_NA_1 I 帧,控制字携带指定 N(S)(15 位,bit0=1 表 I 帧)。
        let iframe_with_ssn = |ssn: u16| -> Vec<u8> {
            // N(S) 是 15 位,移位后占 ctrl 的 bit1..15 → 掩码 0xFFFE
            // (旧掩码 0x7FFE 把 bit15 砍掉,>16383 的序号会被静默截断)。
            let ctrl = (ssn << 1) & 0xFFFE;
            let c = ctrl.to_le_bytes();
            let mut f = vec![
                0x68, 0x00, c[0], c[1], 0x00, 0x00, // APCI: N(S) | RSN=0
                1u8, 0x01, 0x14, 0x00, 1u8, 0x00, // M_SP_NA_1, VSQ=1, COT=20, CA=1
                0x01, 0x00, 0x00, 0x00, // IOA=1, SIQ=OFF
            ];
            f[1] = (f.len() - 2) as u8;
            f
        };

        let mut writer = VecWriter(Vec::new());
        let protocol = Arc::new(std::sync::Mutex::new(ProtocolState::new(
            std::time::Duration::from_secs(15),
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(20),
            12,
            8,
        )));
        let ack_notify = Arc::new(tokio::sync::Notify::new());
        let (control_tx, _rx) = tokio::sync::broadcast::channel(8);
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));
        let layout = crate::layout::AsduLayout::default();
        // 本用例只验证协议状态机(丢帧计数),入库结果直接丢弃。
        let mut recv = |f: &[u8]| {
            let _ = process_received_frame(
                f, &None, &mut writer, &protocol,
                &ack_notify, &control_tx, &None, &configured_cas, 0xFFFF, layout,
            );
        };
        let dropped = || protocol.lock().unwrap().dropped_frames;

        // 首帧 N(S)=0(与 V(R)=0 一致): 连续,不计数。
        recv(&iframe_with_ssn(0));
        assert_eq!(dropped(), 0, "连续帧不得计数");
        // 跳到 N(S)=5: 中间 1..=4 共 4 帧被丢。
        recv(&iframe_with_ssn(5));
        assert_eq!(dropped(), 4, "跳号 1→5 应计 4 帧");
        // 连续 N(S)=6: 不再累计。
        recv(&iframe_with_ssn(6));
        assert_eq!(dropped(), 4, "连续帧不得重复计数");
        // 重传旧帧 N(S)=4(早于 V(R)=7): 不计丢帧,仅提示。
        recv(&iframe_with_ssn(4));
        assert_eq!(dropped(), 4, "重传/乱序帧不得计为丢帧");
        // 序号回绕: V(R)(=下一个期望的 N(S))设为 32767,32767→0 连续不误报。
        {
            let mut s = protocol.lock().unwrap();
            s.rsn = 32767;
        }
        recv(&iframe_with_ssn(32767));
        assert_eq!(dropped(), 4, "回绕前最后帧连续");
        recv(&iframe_with_ssn(0));
        assert_eq!(dropped(), 4, "回绕后首帧连续");
        // 回绕后跳号仍能检测: V(R)=1(已收 0),收到 3 → 跳过 1..=2 共 2 帧。
        recv(&iframe_with_ssn(3));
        assert_eq!(dropped(), 6, "回绕后跳号应计 2 帧");
    }

    #[test]
    fn test_master_config_protocol_defaults() {
        let cfg = MasterConfig::default();
        assert_eq!(cfg.t0, 30);
        assert_eq!(cfg.t1, 15);
        assert_eq!(cfg.t2, 10);
        assert_eq!(cfg.t3, 20);
        assert_eq!(cfg.k, 12);
        assert_eq!(cfg.w, 8);
        assert_eq!(cfg.default_qoi, 20);
        assert_eq!(cfg.default_qcc, 5);
        assert_eq!(cfg.interrogate_period_s, 0);
        assert_eq!(cfg.counter_interrogate_period_s, 0);
    }

    #[test]
    fn test_master_config_serde_back_compat() {
        // Old configs without the new protocol fields must still deserialize.
        let json = r#"{"target_address":"127.0.0.1","port":2404,"common_address":1,"timeout_ms":3000}"#;
        let cfg: MasterConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.t1, 15); // pulled from default_t1
        assert_eq!(cfg.k, 12);
        assert_eq!(cfg.default_qoi, 20);
        assert_eq!(cfg.broadcast_address, 0xFFFF);
    }

    #[test]
    fn test_build_single_command() {
        let frame = build_single_command(&crate::layout::AsduLayout::default(), 1, 100, true, false, 0, 6);
        assert_eq!(frame[6], 45);
        assert_eq!(frame[12], 100);
        assert_eq!(frame[15], 0x01);
        assert_eq!(frame[8], 6); // COT
    }

    #[test]
    fn test_build_single_command_with_qu_short_pulse() {
        // QU=1 (short pulse), value=ON, SbO select bit on
        let frame = build_single_command(&crate::layout::AsduLayout::default(), 1, 100, true, true, 1, 6);
        // SCO = SE(0x80) | (QU=1 << 2) | SCS(1) = 0x85
        assert_eq!(frame[15], 0x85);
    }

    #[test]
    fn test_build_step_command() {
        // Lower, Execute, QU=0
        let frame = build_step_command(&crate::layout::AsduLayout::default(), 1, 600, 1, false, 0, 6);
        assert_eq!(frame[0], 0x68);
        assert_eq!(frame[6], 47);
        assert_eq!(frame[12], 600u32.to_le_bytes()[0]);
        assert_eq!(frame[15], 0x01); // RCO = lower

        // Higher, Select, QU=0
        let frame = build_step_command(&crate::layout::AsduLayout::default(), 1, 600, 2, true, 0, 6);
        assert_eq!(frame[15], 0x82); // RCO = higher + select bit
    }

    #[test]
    fn test_build_setpoint_normalized() {
        // 入参现在是原始 NVA i16，原样写线，不做任何缩放。
        let frame = build_setpoint_normalized(&crate::layout::AsduLayout::default(), 1, 400, 16384, false, 0, 6);
        assert_eq!(frame[0], 0x68);
        assert_eq!(frame[6], 48);
        let nva = i16::from_le_bytes([frame[15], frame[16]]);
        assert_eq!(nva, 16384);
        assert_eq!(frame[17], 0x00); // QOS = no select, QL=0

        // 边界原样透传
        let frame = build_setpoint_normalized(&crate::layout::AsduLayout::default(), 1, 400, -32768, false, 0, 6);
        assert_eq!(i16::from_le_bytes([frame[15], frame[16]]), -32768);
        let frame = build_setpoint_normalized(&crate::layout::AsduLayout::default(), 1, 400, 32767, false, 0, 6);
        assert_eq!(i16::from_le_bytes([frame[15], frame[16]]), 32767);

        // 带 select 位
        let frame = build_setpoint_normalized(&crate::layout::AsduLayout::default(), 1, 400, -16384, true, 0, 6);
        assert_eq!(frame[17], 0x80); // QOS = select bit
    }

    #[test]
    fn test_build_setpoint_normalized_with_ql() {
        // QL=2, no SbO
        let frame = build_setpoint_normalized(&crate::layout::AsduLayout::default(), 1, 400, 0, false, 2, 6);
        assert_eq!(frame[17], 0x02);
    }

    #[test]
    fn test_build_setpoint_scaled() {
        let frame = build_setpoint_scaled(&crate::layout::AsduLayout::default(), 1, 500, 1024, false, 0, 6);
        assert_eq!(frame[0], 0x68);
        assert_eq!(frame[6], 49);
        let sva = i16::from_le_bytes([frame[15], frame[16]]);
        assert_eq!(sva, 1024);
        assert_eq!(frame[17], 0x00);
    }

    #[test]
    fn test_build_setpoint_float_with_select() {
        let frame = build_setpoint_float_command(&crate::layout::AsduLayout::default(), 1, 300, 25.5, true, 0, 6);
        assert_eq!(frame[6], 50);
        let val = f32::from_le_bytes([frame[15], frame[16], frame[17], frame[18]]);
        assert!((val - 25.5).abs() < 0.001);
        assert_eq!(frame[19], 0x80);

        let frame = build_setpoint_float_command(&crate::layout::AsduLayout::default(), 1, 300, 25.5, false, 0, 6);
        assert_eq!(frame[19], 0x00);
    }

    #[test]
    fn test_build_bitstring_command() {
        let frame = build_bitstring_command(&crate::layout::AsduLayout::default(), 1, 700, 0xDEADBEEF, 6);
        assert_eq!(frame[0], 0x68);
        assert_eq!(frame[1], 0x11);
        assert_eq!(frame[6], 51);
        assert_eq!(frame[8], 6); // COT
        // BSI 4 bytes LE at frame[15..19]
        assert_eq!(frame[15], 0xEF);
        assert_eq!(frame[16], 0xBE);
        assert_eq!(frame[17], 0xAD);
        assert_eq!(frame[18], 0xDE);
    }

    #[test]
    fn test_build_command_cot_override() {
        // COT=8 (deactivation)
        let frame = build_single_command(&crate::layout::AsduLayout::default(), 1, 100, true, false, 0, 8);
        assert_eq!(frame[8], 8);
    }

    #[test]
    fn test_asdu_type_step_command() {
        assert_eq!(AsduTypeId::from_u8(47), Some(AsduTypeId::CRcNa1));
        assert_eq!(AsduTypeId::CRcNa1.name(), "C_RC_NA_1");
        assert_eq!(AsduTypeId::CRcNa1.description(), "步调节命令");
        assert_eq!(AsduTypeId::CRcNa1.category(), crate::types::DataCategory::StepCommand);
    }

    #[test]
    fn test_frame_label_step_command() {
        assert_eq!(FrameLabel::StepCommand.name(), "C_RC");
    }

    #[test]
    fn build_gi_command_broadcast_ffff_emits_le_ff_ff() {
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 0xFFFF, 20, 6, true);
        // 帧结构:68 0E 00 00 00 00 64 01 06 00 [CA_lo] [CA_hi] 00 00 00 [QOI]
        assert_eq!(frame[10], 0xFF, "CA low byte");
        assert_eq!(frame[11], 0xFF, "CA high byte");
        assert_eq!(frame[15], 20, "QOI");
    }

    #[test]
    fn build_gi_command_broadcast_ff00_emits_le_00_ff() {
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 0xFF00, 20, 6, true);
        assert_eq!(frame[10], 0x00, "CA low byte");
        assert_eq!(frame[11], 0xFF, "CA high byte");
    }

    #[test]
    fn build_gi_command_deactivation_emits_cot8() {
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 1, 20, 8, true);
        assert_eq!(frame[6], 100, "type");
        assert_eq!(frame[8], 8, "COT=8(停止激活)应写入 ASDU 第 3 字节");
    }

    #[test]
    fn build_clock_sync_broadcast_ffff_emits_le_ff_ff() {
        let frame = build_clock_sync_command(&crate::layout::AsduLayout::default(), 0xFFFF);
        assert_eq!(frame[10], 0xFF);
        assert_eq!(frame[11], 0xFF);
    }

    /// P2-14: 对时帧 CP56Time2a 必须带星期(DOW)字段(此前手搓编码恒为 0,
    /// 严格校验 DOW 的从站会拒收)。帧布局: APCI(6)+ASDU头(6)+IOA(3)+CP56(7),
    /// CP56 起始于索引 15,其中 b4 = (DOW<<5)|day, DOW∈[1,7] 故高 3 位非 0。
    #[test]
    fn build_clock_sync_cp56_has_dow_bits() {
        let frame = build_clock_sync_command(&crate::layout::AsduLayout::default(), 1);
        assert_eq!(frame.len(), 22, "帧长应含 7 字节 CP56Time2a");
        let cp56 = &frame[15..22];
        assert_eq!(cp56.len(), 7);
        let dow = cp56[4] >> 5;
        assert!((1..=7).contains(&dow), "DOW 应为 1..=7,实际 {dow}({:#04x})", cp56[4]);
        assert_eq!(cp56[2] & 0x80, 0, "IV 位应为 0(有效时间)");
        // 时分秒字段不得越界(encode_cp56time2a 按位域截断,非 format 解析)。
        assert_eq!(cp56[2] & 0x3F, cp56[2], "minute 应限制在 6 位");
        assert_eq!(cp56[3] & 0x1F, cp56[3], "hour 应限制在 5 位");
        assert_eq!(cp56[5] & 0x0F, cp56[5], "month 应限制在 4 位");
    }

    #[test]
    fn build_counter_read_broadcast_ffff_emits_le_ff_ff() {
        let frame = build_counter_read_command(&crate::layout::AsduLayout::default(), 0xFFFF, 5, 6, true);
        assert_eq!(frame[10], 0xFF);
        assert_eq!(frame[11], 0xFF);
        assert_eq!(frame[15], 5, "QCC");
    }

    #[test]
    fn build_counter_read_command_deactivation_emits_cot8() {
        let frame = build_counter_read_command(&crate::layout::AsduLayout::default(), 1, 5, 8, true);
        assert_eq!(frame[6], 101, "type");
        assert_eq!(frame[8], 8, "COT=8(停止激活)应写入 ASDU 第 3 字节");
    }

    #[test]
    fn receive_path_pushes_unknown_ca_to_inbox() {
        let cfg = MasterConfig::default();
        let configured: Vec<u16> = vec![1];
        let mut frame = vec![
            0x68, 0x0E, 0x00, 0x00, 0x00, 0x00,
            1u8,        // TypeID
            0x01,       // VSQ: N=1
            0x14,       // CauseTx = 20 (响应总召)
            0x00,
            99u8, 0x00, // CA = 99 (little-endian)
            0x01, 0x00, 0x00, // IOA = 1
            0x00,       // SIQ
        ];
        frame[1] = (frame.len() - 2) as u8;

        let mut hits: Vec<u16> = Vec::new();
        filter_unknown_ca(&frame, &configured, cfg.broadcast_address, crate::layout::AsduLayout::default(), |ca| hits.push(ca));
        assert_eq!(hits, vec![99]);
    }

    #[test]
    fn receive_path_skips_all_control_response_types() {
        let cfg = MasterConfig::default();
        for type_id in [45u8, 50, 51, 58, 63, 64] {
            let frame = vec![
                0x68, 0x0E, 0, 0, 0, 0, type_id, 1, 7, 0, 99, 0, 1, 0, 0, 0,
            ];
            let mut hits = Vec::new();
            filter_unknown_ca(&frame, &[], cfg.broadcast_address, crate::layout::AsduLayout::default(), |ca| hits.push(ca));
            assert!(hits.is_empty(), "control response type {type_id} must not discover CA");
        }
    }

    #[test]
    fn master_dispatches_bitstring_and_timestamped_control_responses() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(16);
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));

        for type_id in [51u8, 58, 59, 60, 61, 62, 63, 64] {
            let frame = vec![
                0x68, 0x0E, 0, 0, 0, 0, type_id, 1, 7, 0, 1, 0, 0x34, 0x12, 0, 0,
            ];
            parse_and_store_asdu(
                &frame,
                &None,
                &tx,
                &None,
                &configured_cas,
                0xFFFF,
                crate::layout::AsduLayout::default(),
            );
            let response = rx.try_recv().unwrap_or_else(|_| {
                panic!("control response type {type_id} should be dispatched")
            });
            assert_eq!(response.asdu_type, type_id);
            assert_eq!(response.ioa, 0x1234);
            assert_eq!(response.cot, 7);
            assert!(response.positive);
        }
    }

    #[test]
    fn receive_path_skips_configured_ca() {
        let cfg = MasterConfig::default();
        let configured: Vec<u16> = vec![1];
        let mut frame = vec![
            0x68, 0x0E, 0x00, 0x00, 0x00, 0x00,
            1u8, 0x01, 0x14, 0x00, 1u8, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        frame[1] = (frame.len() - 2) as u8;
        let mut hits: Vec<u16> = Vec::new();
        filter_unknown_ca(&frame, &configured, cfg.broadcast_address, crate::layout::AsduLayout::default(), |ca| hits.push(ca));
        assert!(hits.is_empty(), "configured CA must not trigger inbox");
    }

    #[test]
    fn receive_path_skips_broadcast_addr_self() {
        let cfg = MasterConfig::default(); // broadcast = 0xFFFF
        let configured: Vec<u16> = vec![];
        let mut frame = vec![
            0x68, 0x0E, 0x00, 0x00, 0x00, 0x00,
            1u8, 0x01, 0x14, 0x00, 0xFF, 0xFF, 0x01, 0x00, 0x00, 0x00,
        ];
        frame[1] = (frame.len() - 2) as u8;
        let mut hits: Vec<u16> = Vec::new();
        filter_unknown_ca(&frame, &configured, cfg.broadcast_address, crate::layout::AsduLayout::default(), |ca| hits.push(ca));
        assert!(hits.is_empty(), "slave reflecting broadcast addr must not persist");
    }

    #[tokio::test(start_paused = true)]
    async fn disconnect_drops_ca_inbox_so_pending_cas_flush() {
        use crate::ca_debouncer;
        use std::time::Duration;
        let (inbox, mut rx, _h) = ca_debouncer::spawn(Duration::from_secs(60));
        let mut conn = MasterConnection::new(MasterConfig::default()).with_ca_inbox(inbox);
        // 模拟接收到未知 CA(直接调内部 API 喂)
        if let Some(ix) = conn.ca_inbox.as_ref() { ix.push(77); }

        // 断连:必须把 ca_inbox drop 掉
        conn.shutdown_for_test();
        // debouncer 因 sender 关闭而强制 flush 一次
        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await.expect("flush timeout").expect("no event");
        assert_eq!(ev.new_cas, vec![77]);
    }

    #[test]
    fn extend_configured_cas_dedupes_and_returns_only_new() {
        let conn = MasterConnection::new(MasterConfig::default());
        conn.set_configured_cas(vec![1, 2]);
        let added = conn.extend_configured_cas(&[2, 3, 4]);
        assert_eq!(added, vec![3, 4]);
        assert_eq!(conn.configured_cas(), vec![1, 2, 3, 4]);
    }

    /// P0-3 回归: 写失败(对端 RST)后 ssn 回退、pending_acks 回滚。
    /// 修复前 ssn 在写前已提交,写失败不回滚 → N(S) 空洞 + k 窗口槽位泄漏。
    #[tokio::test]
    async fn send_failure_rolls_back_ssn_and_pending_acks() {
        use tokio::net::{TcpListener as AsyncTcpListener, TcpStream as AsyncTcpStream};

        // 1) 真实 TCP 对;服务端 SO_LINGER(0) 关闭 → 立即 RST。
        let listener = AsyncTcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = AsyncTcpStream::connect(addr).await.unwrap().into_std().unwrap();
        let (server, _) = listener.accept().await.unwrap();
        server.set_linger(Some(std::time::Duration::from_secs(0))).unwrap();
        drop(server);
        // 等 RST 送达本地栈,保证后续 write 必然 ECONNRESET。
        std::thread::sleep(std::time::Duration::from_millis(100));

        // 2) 准备协议状态: 已 STARTDT,ssn=5,无 pending_acks。
        let protocol = Arc::new(std::sync::Mutex::new(ProtocolState::new(
            std::time::Duration::from_secs(15),
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(20),
            12,
            8,
        )));
        {
            let mut s = protocol.lock().unwrap();
            s.startdt_acked = true;
            s.ssn = 5;
        }
        let stream: Arc<RwLock<Option<MasterStream>>> =
            Arc::new(RwLock::new(Some(MasterStream::Plain(client))));
        let (state_tx, _rx) = tokio::sync::watch::channel(MasterState::Connected);

        // 3) 发送总召 I 帧 → 写失败必须回滚。
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 1, 0x14, 6, true);
        let res = send_async_frame(
            &Arc::new(tokio::sync::Mutex::new(())),
            &Arc::new(std::sync::Mutex::new(())),
            &protocol,
            &Arc::new(tokio::sync::Notify::new()),
            &stream,
            &None,
            &None,
            &state_tx,
            frame,
            "test",
            FrameLabel::GeneralInterrogation,
            1,
            true,
            None,
        )
        .await;
        assert!(res.is_err(), "写已 RST 的 socket 应失败");

        // 4) 序号与窗口必须回滚到写前状态。
        let s = protocol.lock().unwrap();
        assert_eq!(s.ssn, 5, "写失败后 ssn 应回滚到 5");
        assert!(s.pending_acks.is_empty(), "写失败后 pending_acks 应为空");
    }

    /// P0-4 回归: k 窗口满且对端停 ACK(但连接存活)时,
    /// 发送必须在 t1 总超时后返回 Err,而不是永久阻塞(还占着 send_lock)。
    #[tokio::test]
    async fn k_window_wait_times_out_after_t1() {
        use tokio::net::{TcpListener as AsyncTcpListener, TcpStream as AsyncTcpStream};

        // 1) 真实 TCP 对;服务端保持连接但不读不答(永不 ACK)。
        let listener = AsyncTcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = AsyncTcpStream::connect(addr).await.unwrap().into_std().unwrap();
        let (_server, _) = listener.accept().await.unwrap();

        // 2) k=4 且窗口已满,t1=1s。
        let protocol = Arc::new(std::sync::Mutex::new(ProtocolState::new(
            std::time::Duration::from_secs(1), // t1
            std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(20),
            4, // k
            8,
        )));
        {
            let mut s = protocol.lock().unwrap();
            s.startdt_acked = true;
            for i in 0..4 {
                s.pending_acks.push_back(i);
            }
        }
        let stream: Arc<RwLock<Option<MasterStream>>> =
            Arc::new(RwLock::new(Some(MasterStream::Plain(client))));
        let (state_tx, _rx) = tokio::sync::watch::channel(MasterState::Connected);

        // 3) 发送 I 帧 → t1 后必须超时返回,不能永久等待。
        let frame = build_gi_command(&crate::layout::AsduLayout::default(), 1, 0x14, 6, true);
        let start = std::time::Instant::now();
        let res = send_async_frame(
            &Arc::new(tokio::sync::Mutex::new(())),
            &Arc::new(std::sync::Mutex::new(())),
            &protocol,
            &Arc::new(tokio::sync::Notify::new()),
            &stream,
            &None,
            &None,
            &state_tx,
            frame,
            "test",
            FrameLabel::GeneralInterrogation,
            1,
            true,
            None,
        )
        .await;
        let elapsed = start.elapsed();
        let msg = res.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(msg.contains("k 窗口等待 ACK 超时"), "应报 k 窗口超时,实际 {msg:?}");
        assert!(elapsed.as_secs() >= 1, "应在 t1=1s 后才超时,实际 {elapsed:?}");
        assert!(elapsed.as_secs() < 10, "不得永久阻塞,实际 {elapsed:?}");
    }
}

    // ---- ASDU 全覆盖回归: 时标解码 / M_BO_TA_1 / M_EP_* ----

    fn parse_frame_into_map(frame: &[u8]) -> MasterReceivedData {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let received: SharedReceivedData = Arc::new(RwLock::new(MasterReceivedData::new()));
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        let configured_cas = Arc::new(std::sync::RwLock::new(Vec::<u16>::new()));
        let handle = rt.handle().clone();
        let f2 = frame.to_vec();
        let pts = std::thread::scope(|s| {
            s.spawn(move || {
                let _g = handle.enter();
                parse_and_store_asdu(
                    &f2, &None, &tx, &None, &configured_cas, 0xFFFF,
                    crate::layout::AsduLayout::default(),
                )
            }).join().unwrap()
        });
        rt.block_on(async move {
            for (ca, p) in pts {
                received.write().await.insert(ca, p);
            }
            let g = received.read().await;
            MasterReceivedData {
                by_ca: g.by_ca.clone(),
                seq_counter: g.seq_counter,
            }
        })
    }

    fn cp56_bytes(hour: u8, minute: u8, sec_ms: u16, day: u8, month: u8, year_off: u8) -> [u8; 7] {
        let ms = sec_ms.to_le_bytes();
        [ms[0], ms[1], minute & 0x3F, hour & 0x1F, day & 0x1F, month & 0x0F, year_off & 0x7F]
    }

    /// M_SP_TB_1 (30): CP56 时标应解码到点(此前 RX 直接跳过时标)。
    #[test]
    fn rx_decodes_cp56_timestamp_onto_point() {
        let mut frame = vec![
            0x68, 0x16, 0, 0, 0, 0,
            30, 0x01, 3, 0x00, // M_SP_TB_1 COT=3
            1, 0,              // CA=1
            5, 0, 0,           // IOA=5
            0x01,              // SIQ=ON
        ];
        frame.extend_from_slice(&cp56_bytes(9, 30, 15_250, 13, 8, 26)); // 2026-08-13 09:30:15.250
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let (_, p) = data.all_sorted().into_iter().find(|(_, p)| p.ioa == 5).expect("point stored");
        use chrono::Timelike;
        let ts = p.timestamp.expect("CP56 时标应解码");
        assert_eq!(ts.hour(), 9);
        assert_eq!(ts.minute(), 30);
        assert_eq!(ts.second(), 15);
        assert_eq!(ts.timestamp_subsec_millis(), 250);
    }

    /// M_BO_TA_1 (8): 位串 CP24 变体——值/品质/长度正确,且 CP24 时标按本地时钟重建。
    #[test]
    fn rx_decodes_m_bo_ta_1_bitstring() {
        use chrono::Timelike;
        let now = chrono::Utc::now();
        let (cp24_minute, cp24_ms) = (
            now.minute() as u8,
            (now.second() as u16) * 1000 + (now.timestamp_subsec_millis() as u16),
        );
        let mut frame = vec![
            0x68, 0x17, 0, 0, 0, 0,
            8, 0x01, 3, 0x00,   // M_BO_TA_1 COT=3
            1, 0,               // CA=1
            7, 0, 0,            // IOA=7
            0xEF, 0xBE, 0xAD, 0xDE, // BSI=0xDEADBEEF
            0x00,               // QDS=OK
        ];
        let ms = cp24_ms.to_le_bytes();
        frame.extend_from_slice(&[ms[0], ms[1], cp24_minute & 0x3F]);
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let (_, p) = data.all_sorted().into_iter().find(|(_, p)| p.ioa == 7).expect("point stored");
        assert_eq!(p.asdu_type, AsduTypeId::MBoTa1);
        assert!(matches!(p.value, DataPointValue::Bitstring { value: 0xDEADBEEF }));
        assert!(!p.quality.iv && !p.quality.nt, "QDS=0 应为 OK 品质");
        let ts = p.timestamp.expect("CP24 时标应重建,不再丢弃");
        assert_eq!(ts.minute(), cp24_minute as u32, "重建时标分钟与 CP24 一致");
        assert!((now - ts).num_seconds().abs() <= 120, "重建时标应接近当前时刻");
    }

    /// M_EP_TD_1 (38) 标准定长元素:SE(1) + CP16(2) + CP56(7),SQ=1 时
    /// 仅首对象带 IOA,后续对象地址递增;每个事件自带完整 CP56 时标。
    #[test]
    fn rx_decodes_m_ep_td_1_standard_elements() {
        use chrono::Timelike;
        let mut frame = vec![
            0x68, 0x1C, 0, 0, 0, 0,
            38, 0x82, 3, 0x00,  // M_EP_TD_1, VSQ=0x82 (SQ=1, 2 对象), COT=3
            1, 0,               // CA=1
            100, 0, 0,          // IOA=100 起始
        ];
        // 事件1: SE=0x02(ON,QDP=0) + CP16(2) + CP56(9:30:15.250)
        frame.extend_from_slice(&[0x02, 0x00, 0x00]);
        frame.extend_from_slice(&cp56_bytes(9, 30, 15_250, 13, 8, 26));
        // 事件2: SE=0x81(OFF, IV=1) + CP16(2) + CP56(9:31:00.000)
        frame.extend_from_slice(&[0x81, 0x00, 0x00]);
        frame.extend_from_slice(&cp56_bytes(9, 31, 0, 13, 8, 26));
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 2, "2 个定长事件对象: {pts:?}");
        assert_eq!(pts[0].1.ioa, 100);
        assert_eq!(pts[1].1.ioa, 101);
        // 状态 2 bit,与 DPI 语义一致(1=OFF,2=ON)。
        assert!(matches!(pts[0].1.value, DataPointValue::DoublePoint { value: 2 }));
        assert!(matches!(pts[1].1.value, DataPointValue::DoublePoint { value: 1 }));
        assert!(pts[1].1.quality.iv, "事件2 的 SE 内嵌 QDP IV 位应解码");
        let t0 = pts[0].1.timestamp.expect("事件1 自带 CP56 时标");
        assert_eq!((t0.hour(), t0.minute(), t0.second()), (9, 30, 15));
        let t1 = pts[1].1.timestamp.expect("事件2 自带 CP56 时标");
        assert_eq!((t1.hour(), t1.minute()), (9, 31));
    }

    /// M_EP_TE_1 (39): SEP(1) + QDP(1) + CP16(2) + CP56(7),品质在独立字节。
    #[test]
    fn rx_decodes_m_ep_te_1_qdp_byte() {
        let mut frame = vec![
            0x68, 0x15, 0, 0, 0, 0,
            39, 0x01, 3, 0x00,  // M_EP_TE_1, N=1, COT=3
            1, 0,               // CA=1
            200, 0, 0,          // IOA=200
            0x02,               // SEP=ON
            0x20,               // QDP=SB(取代)
            0x00, 0x00,          // CP16
        ];
        frame.extend_from_slice(&cp56_bytes(10, 5, 0, 13, 8, 26));
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 1, "单事件对象: {pts:?}");
        assert!(matches!(pts[0].1.value, DataPointValue::DoublePoint { value: 2 }));
        assert!(pts[0].1.quality.sb, "QDP 独立字节的 SB 位应解码");
        assert!(pts[0].1.timestamp.is_some(), "M_EP_TE 应带 CP56 时标");
    }

    /// M_EP_TF_1 (40): OCI(1) + QDP(1) + CP16(2) + CP56(7),输出电路按原始位保留。
    #[test]
    fn rx_decodes_m_ep_tf_1_oci_bitstring() {
        let mut frame = vec![
            0x68, 0x15, 0, 0, 0, 0,
            40, 0x01, 3, 0x00,  // M_EP_TF_1, N=1, COT=3
            1, 0,               // CA=1
            44, 1, 0,           // IOA=300 (0x012C)
            0xAA,               // OCI 原始字节
            0x10,               // QDP=BL
            0x00, 0x00,          // CP16
        ];
        frame.extend_from_slice(&cp56_bytes(10, 5, 0, 13, 8, 26));
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 1);
        assert!(matches!(pts[0].1.value, DataPointValue::Bitstring { value: 0xAA }), "OCI 原始位保留");
        assert!(pts[0].1.quality.bl, "QDP BL 位应解码");
    }

    /// M_PS_NA_1 (20): 单对象 SCD(4)+QDS(1) 展开为 16 个单点(IOA 基址+位偏移)。
    #[test]
    fn rx_expands_m_ps_na_1_scd_16_points() {
        let mut frame = vec![
            0x68, 0x0E, 0, 0, 0, 0,
            20, 0x01, 3, 0x00,  // M_PS_NA_1, N=1, COT=3
            1, 0,               // CA=1
            100, 0, 0,          // IOA=100
            0x05, 0x00,          // ST: bit0 与 bit2 = ON
            0x00, 0x00,          // CD: 无变位检测
            0x00,               // QDS=OK
        ];
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 16, "SCD 应展开为 16 个单点,got {}", pts.len());
        assert_eq!(pts[0].1.ioa, 100);
        assert_eq!(pts[15].1.ioa, 115);
        assert!(matches!(pts[0].1.value, DataPointValue::SinglePoint { value: true }));
        assert!(matches!(pts[1].1.value, DataPointValue::SinglePoint { value: false }));
        assert!(matches!(pts[2].1.value, DataPointValue::SinglePoint { value: true }));
        assert!(matches!(pts[3].1.value, DataPointValue::SinglePoint { value: false }));
    }

    /// COT test 位(bit7)置位的数据应打上 test 标记,便于第三方隔离。
    #[test]
    fn rx_marks_test_bit_data() {
        let mut frame = vec![
            0x68, 0x0A, 0, 0, 0, 0,
            1, 0x01, 3 | 0x80, 0x00, // M_SP_NA_1, COT=3|test
            1, 0,               // CA=1
            5, 0, 0,            // IOA=5
            0x01,               // SIQ=ON
        ];
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 1);
        assert!(pts[0].1.test, "test 位数据应打标记");
    }

    /// M_IT_NA_1 BCR 标志字节: CA(0x40) 与 CY(0x20)/SQ 一并解码。
    #[test]
    fn rx_decodes_bcr_adjusted_flag() {
        let mut frame = vec![
            0x68, 0x0E, 0, 0, 0, 0,
            15, 0x01, 37, 0x00,  // M_IT_NA_1, COT=37
            1, 0,               // CA=1
            9, 0, 0,            // IOA=9
            0xE8, 0x03, 0, 0,   // 1000
            0x63,               // BCR: SQ=3 | CY | CA
        ];
        frame[1] = (frame.len() - 2) as u8;
        let data = parse_frame_into_map(&frame);
        let pts: Vec<(u16, &DataPoint)> = data.all_sorted();
        assert_eq!(pts.len(), 1);
        match pts[0].1.value {
            DataPointValue::IntegratedTotal { value, carry, sequence, adjusted } => {
                assert_eq!(value, 1000);
                assert!(carry, "CY 位");
                assert!(adjusted, "CA 位");
                assert_eq!(sequence, 3, "SQ 序号");
            }
            ref v => panic!("expect IntegratedTotal, got {v:?}"),
        }
    }

    /// 类型注册完整性: 全部标准 TypeID 往返 + 名称非 TypeN。
    #[test]
    fn all_standard_typeids_registered() {
        let ids = [
            1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
            20, 21, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40,
            45, 46, 47, 48, 49, 50, 51, 58, 59, 60, 61, 62, 63, 64,
            70, 100, 101, 102, 103, 104, 105, 106, 107,
        ];
        for id in ids {
            let t = AsduTypeId::from_u8(id).unwrap_or_else(|| panic!("TypeID {id} 未注册"));
            assert_eq!(t.as_u8(), id, "TypeID {id} 往返失败");
            assert!(!t.name().starts_with("Type"), "TypeID {id} 名称缺失");
        }
    }

    // ---- 2026-12 审计: 15 位序号回绕 / N(R) 窗口 / 配置默认值 ----

    #[test]
    fn audit_drain_acked_handles_wrap_and_rejects_ahead() {
        let mut q: std::collections::VecDeque<u16> = [32764u16, 32765, 32766, 32767, 0, 1].into_iter().collect();
        // ssn=2(已发到 N(S)=1); peer N(R)=1 → 确认 32764..0 共 5 帧, 保留 1
        assert_eq!(drain_acked(&mut q, 1, 2), 5);
        assert_eq!(q, std::collections::VecDeque::from([1u16]));
        // 超前 N(R)=5 → 忽略
        assert_eq!(drain_acked(&mut q, 5, 2), 0);
        assert_eq!(q.len(), 1);
        // 旧 N(R)=32764 → 无进展
        assert_eq!(drain_acked(&mut q, 32764, 2), 0);
    }

    struct AuditVecWriter(Vec<u8>);
    impl RawWrite for AuditVecWriter {
        fn write_raw(&mut self, frame: &[u8]) -> std::io::Result<()> {
            self.0.extend_from_slice(frame);
            Ok(())
        }
    }

    fn audit_data_frame(ns: u16, ioa_n: u32) -> Vec<u8> {
        let b = ioa_n.to_le_bytes();
        let mut f = vec![0x68u8, 0x0e];
        f.extend_from_slice(&(ns << 1).to_le_bytes());
        f.extend_from_slice(&(0u16).to_le_bytes()); // N(R)=0
        // type1 vsq1 cot20 oa0 ca=1 IOA(3) SIQ
        f.extend_from_slice(&[1, 1, 20, 0, 1, 0, b[0], b[1], b[2], 1]);
        f
    }

    #[test]
    fn audit_process_received_frame_accepts_ns_wraparound() {
        let mut ps = ProtocolState::new(
            std::time::Duration::from_secs(15), std::time::Duration::from_secs(10),
            std::time::Duration::from_secs(20), 12, 8);
        ps.startdt_acked = true;
        ps.rsn = 32766; // 期望 N(S)=32766, 之后 32767, 0, 1
        let protocol = Arc::new(std::sync::Mutex::new(ps));
        let ack_notify = Arc::new(tokio::sync::Notify::new());
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        let cas = Arc::new(std::sync::RwLock::new(vec![1u16]));
        let layout = crate::layout::AsduLayout::default();
        let mut writer = AuditVecWriter(Vec::new());
        for (i, ns) in [32766u16, 32767, 0, 1].into_iter().enumerate() {
            let frame = audit_data_frame(ns, i as u32 + 1);
            let pts = process_received_frame(&frame, &None, &mut writer, &protocol, &ack_notify, &tx, &None, &cas, 0xFFFF, layout);
            assert_eq!(pts.len(), 1, "ns={ns} must be accepted across 15-bit wraparound");
            assert_eq!(pts[0].1.ioa, i as u32 + 1);
        }
        let s = protocol.lock().unwrap();
        assert_eq!(s.rsn, 2, "V(R) must wrap 32767 -> 0 -> 2");
        assert_eq!(s.dropped_frames, 0, "continuous wrap must not count dropped frames");
    }

    #[test]
    fn audit_config_defaults_are_standard_and_serde_backcompat() {
        let cfg = MasterConfig::default();
        assert!(cfg.gi_with_ioa, "standard C_IC_NA_1/C_CI_NA_1 carry IOA=0 + QOI/QCC");
        assert!(cfg.require_startdt_con, "standard requires STARTDT CON before I-frames");
        let old: MasterConfig = serde_json::from_str(
            r#"{"target_address":"127.0.0.1","port":2404,"common_address":1,"timeout_ms":3000}"#)
            .unwrap();
        assert!(old.require_startdt_con, "old configs default to strict STARTDT");
        assert!(old.gi_with_ioa);
    }

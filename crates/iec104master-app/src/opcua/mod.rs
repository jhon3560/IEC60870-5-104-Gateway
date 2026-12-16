//! OPC UA 主站驱动(步骤1 南向采集 + 步骤2 Write 遥控)。
//!
//! opcua 0.12(locka99/rust-opcua)是**同步阻塞** API(`Session::read`/`Session::write`
//! 阻塞当前线程),不能直接放进 tokio async;因此:
//!
//! - `connect` 用 `spawn_blocking` 建立 `ClientBuilder → Client → Session`(匿名/用户名密码),
//!   会话常驻独立线程(`Session::run` 阻塞运行);
//! - 后台轮询线程(同步): 周期 `read` 点表每个数值 nodeId(`NodeId::new(2, point_id)`) →
//!   原始 `DataValue` → tokio mpsc channel 发回;
//! - 桥接线程(tokio): 从 mpsc Receiver 收值,按点表分类映射
//!   `DataPoint`(ioa=point_id; YX→MSpNa1、SOE→MSpTb1、YC→MMeNc1、KWH→MItNa1) →
//!   `received_data.insert`;
//! - `refresh_all` 经 channel 通知后台线程立即再读一轮;
//! - `send_control`(步骤2): `Session::write(WriteValue)` 写节点值
//!   (single → 布尔 YX 点、setpoint → 数值 YC 点),经 `spawn_blocking` 不阻塞 tokio。
//!
//! 值类型映射: 布尔 → SinglePoint(YX/SOE); 数值(f64/i32)→ ShortFloat(YC);
//! 整型累计 → IntegratedTotal(KWH)。分类缺失时按 Variant 类型回退。

use crate::scada_db::Point;
use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::master::{MasterError, MasterState, SharedReceivedData};
use iec104sim_core::types::{AsduTypeId, QualityFlags};
use opcua::client::prelude::*;
use opcua::sync::RwLock;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// OPC UA 数据命名空间(步骤1 约定: 数值 nodeId = `NodeId::new(2, point_id)`)。
const OPC_UA_NS: u16 = 2;
/// 单次 Read 请求的节点数上限(OPC UA 服务端 MaxNodesPerRead 常见 100/1000,
/// 取 500 兼顾效率与兼容; 超过时服务端回 BadTooManyOperations)。
const MAX_NODES_PER_READ: usize = 500;

/// OPC UA 主站配置。
#[derive(Debug, Clone)]
pub struct OpcUaConfig {
    /// 端点 URL,如 `opc.tcp://127.0.0.1:4840/`。
    pub endpoint_url: String,
    /// 用户名密码认证(Some/Some);否则匿名。
    pub username: Option<String>,
    pub password: Option<String>,
    /// 轮询周期。
    pub poll_interval: Duration,
    /// 连接建立超时(秒)。
    pub connect_timeout: Duration,
    /// 写入 received_data 时使用的公共地址(CA)。
    pub ca: u16,
    /// 点表(步骤1: nodeId 用数值与 point_id 对应)。
    pub points: Vec<Point>,
    /// 安全策略: "None"(默认, 明文) / "Basic256Sha256" / "Aes128Sha256RsaOaep" /
    /// "Aes256Sha256RsaPss" / "Basic256" / "Basic128Rsa15"(后两个已弃用)。
    /// 非 None 需要 PKI 目录里本端证书+私钥(own/)与服务端信任链(trusted/)。
    pub security_policy: String,
    /// 安全模式: "None"(默认) / "Sign" / "SignAndEncrypt"。
    pub security_mode: String,
    /// PKI 目录(证书/私钥/信任列表)。None 策略可留空(用临时目录);
    /// 非 None 策略必须填, 否则建连前就报错。
    pub pki_dir: Option<String>,
    /// 是否信任未知服务端证书(None 策略下默认 true 兼容旧行为; 非 None 策略默认 false)。
    pub trust_server_certs: bool,
}

impl Default for OpcUaConfig {
    fn default() -> Self {
        Self {
            endpoint_url: String::new(),
            username: None,
            password: None,
            poll_interval: Duration::from_secs(1),
            connect_timeout: Duration::from_secs(30),
            ca: 1,
            points: Vec::new(),
            security_policy: "None".into(),
            security_mode: "None".into(),
            pki_dir: None,
            trust_server_certs: true,
        }
    }
}

/// 后台轮询线程 → 桥接线程的原始读数(保持 opcua 类型,映射放在 tokio 侧)。
struct OpcUaReading {
    point_id: u32,
    category: String,
    value: Option<Variant>,
    status: Option<StatusCode>,
    timestamp: Option<DateTime>,
}

struct OpcUaInner {
    config: OpcUaConfig,
    received_data: SharedReceivedData,
    #[allow(dead_code)]
    log: Arc<LogCollector>,
    state_tx: watch::Sender<MasterState>,
    stop_flag: AtomicBool,
    /// 后台轮询线程 → 桥接线程的值通道(每次 connect 重建)。
    value_tx: Mutex<Option<mpsc::Sender<OpcUaReading>>>,
    /// refresh_all/refresh_counters 触发全量读(std 通道,轮询线程 try_recv)。
    refresh_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// OPC UA 会话(disconnect 主动断链用)。
    session: Mutex<Option<Arc<RwLock<Session>>>>,
    session_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    poll_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    bridge_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 因"读回条目数 ≠ 点数"而整轮丢弃的次数(O2 可观测点)。
    rounds_dropped: AtomicU64,
}

/// OPC UA 主站驱动(步骤1)。
pub struct OpcUaMaster {
    inner: Arc<OpcUaInner>,
}

impl OpcUaMaster {
    pub fn new(config: OpcUaConfig) -> Self {
        let (state_tx, _) = watch::channel(MasterState::Disconnected);
        let log = Arc::new(LogCollector::new());
        log.set_enabled(true);
        Self {
            inner: Arc::new(OpcUaInner {
                config,
                received_data: SharedReceivedData::default(),
                log,
                state_tx,
                stop_flag: AtomicBool::new(false),
                value_tx: Mutex::new(None),
                refresh_tx: Mutex::new(None),
                session: Mutex::new(None),
                session_thread: Mutex::new(None),
                poll_thread: Mutex::new(None),
                bridge_handle: Mutex::new(None),
                rounds_dropped: AtomicU64::new(0),
            }),
        }
    }
}

impl ProtocolMaster for OpcUaMaster {
    fn state(&self) -> MasterState {
        *self.inner.state_tx.borrow()
    }

    fn subscribe_state(&self) -> watch::Receiver<MasterState> {
        self.inner.state_tx.subscribe()
    }

    fn is_initialized(&self) -> bool {
        // OPC UA 会话建立即就绪。
        *self.inner.state_tx.borrow() == MasterState::Connected
    }

    fn received_data(&self) -> &SharedReceivedData {
        &self.inner.received_data
    }

    fn connect(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if *inner.state_tx.borrow() == MasterState::Connected {
                return Err(MasterError::AlreadyConnected);
            }
            inner.stop_flag.store(false, Ordering::SeqCst);
            inner.state_tx.send_replace(MasterState::Connecting);

            // 1) 桥接线程(先起): mpsc 收值 → received_data。
            let (value_tx, value_rx) = mpsc::channel::<OpcUaReading>(256);
            *inner.value_tx.lock().unwrap() = Some(value_tx);
            let bridge_inner = inner.clone();
            let bridge = tokio::spawn(async move { bridge_loop(bridge_inner, value_rx).await });

            // 2) spawn_blocking 建立 Client → Session(匿名/用户名密码)→ connect_and_activate。
            let cfg = inner.config.clone();
            let setup = tokio::task::spawn_blocking(move || establish_session(&cfg));
            let session = match tokio::time::timeout(inner.config.connect_timeout, setup).await {
                Ok(Ok(Ok(session))) => session,
                Ok(Ok(Err(e))) => {
                    bridge.abort();
                    inner.state_tx.send_replace(MasterState::Error);
                    return Err(MasterError::ConnectionError(e));
                }
                Ok(Err(_)) => {
                    bridge.abort();
                    inner.state_tx.send_replace(MasterState::Error);
                    return Err(MasterError::ConnectionError("OPC UA 会话建立线程异常退出".into()));
                }
                Err(_) => {
                    bridge.abort();
                    inner.state_tx.send_replace(MasterState::Error);
                    return Err(MasterError::ConnectionError(format!(
                        "OPC UA 连接超时({}s)",
                        inner.config.connect_timeout.as_secs()
                    )));
                }
            };

            // 3) 起后台会话线程(Session::run 阻塞,常驻)。
            *inner.session.lock().unwrap() = Some(session.clone());
            let s = session.clone();
            let session_thread = std::thread::spawn(move || {
                let _ = Session::run(s);
            });
            *inner.session_thread.lock().unwrap() = Some(session_thread);

            // 4) 起后台轮询线程(同步 read → mpsc)。
            let (refresh_tx, refresh_rx) = std::sync::mpsc::channel::<()>();
            *inner.refresh_tx.lock().unwrap() = Some(refresh_tx);
            let value_tx = inner.value_tx.lock().unwrap().clone().unwrap();
            let poll_inner = inner.clone();
            let poll_thread = std::thread::spawn(move || {
                poll_loop(poll_inner, session, value_tx, refresh_rx);
            });
            *inner.poll_thread.lock().unwrap() = Some(poll_thread);
            *inner.bridge_handle.lock().unwrap() = Some(bridge);

            inner.state_tx.send_replace(MasterState::Connected);
            Ok(())
        })
    }

    fn disconnect(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.stop_flag.store(true, Ordering::SeqCst);

            // 会话主动断链(阻塞,放 spawn_blocking 避免占住 tokio worker)。
            let session = inner.session.lock().unwrap().take();
            if let Some(session) = session {
                let _ = tokio::task::spawn_blocking(move || {
                    let s = session.write();
                    if s.is_connected() {
                        s.disconnect();
                    }
                })
                .await;
            }
            // 桥接任务停止。
            if let Some(h) = inner.bridge_handle.lock().unwrap().take() {
                h.abort();
            }
            // P0-7: join() 可能阻塞最多 ~10s(轮询线程请求超时)甚至永久,直接 join
            // 会占住 tokio worker(本函数是 async)。改为 spawn_blocking + timeout,
            // 超时后放弃等待(JoinHandle 随任务 drop,线程 detach,不阻塞运行时)。
            // 注意: 锁守卫必须随 let 语句立刻释放,否则跨越 await 导致 future 非 Send。
            let poll_h = inner.poll_thread.lock().unwrap().take();
            if let Some(h) = poll_h {
                let joined = tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    tokio::task::spawn_blocking(move || h.join()),
                )
                .await;
                if joined.is_err() {
                    log::warn!("OPC UA 轮询线程 join 超时,放弃等待(线程 detach)");
                }
            }
            let session_h = inner.session_thread.lock().unwrap().take();
            if let Some(h) = session_h {
                let joined = tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    tokio::task::spawn_blocking(move || h.join()),
                )
                .await;
                if joined.is_err() {
                    log::warn!("OPC UA 会话线程 join 超时,放弃等待(线程 detach)");
                }
            }
            inner.state_tx.send_replace(MasterState::Disconnected);
            Ok(())
        })
    }

    fn refresh_all(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if *inner.state_tx.borrow() != MasterState::Connected {
                return Err(MasterError::NotConnected);
            }
            if let Some(tx) = inner.refresh_tx.lock().unwrap().as_ref() {
                let _ = tx.send(());
            }
            Ok(())
        })
    }

    fn refresh_counters(
        &self,
        ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        // OPC UA 无累计量召唤语义;触发一次全量读即可拿到 KWH 点。
        self.refresh_all(ca)
    }

    fn sync_clock(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        // OPC UA 没有 104 那样的时钟同步命令。旧实现直接返回 Ok(()) 是**假成功**,
        // 上层(手动对时/周期对时)会记成"已对时"(2026-12 审计 O1)。
        // 真对时需写服务端的 Server.CurrentTime 或现场约定的对时节点,按需再接。
        Box::pin(async move {
            Err(MasterError::SendError(
                "OPC UA 无时钟同步命令(如需对时请配置写服务端时间节点)".into(),
            ))
        })
    }

    fn send_control(
        &self,
        kind: String,
        ioa: u32,
        value: f64,
        _select: bool,
        _qu: u8,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if *inner.state_tx.borrow() != MasterState::Connected {
                return Err(MasterError::NotConnected);
            }
            let session = inner
                .session
                .lock()
                .unwrap()
                .clone()
                .ok_or(MasterError::NotConnected)?;
            // 按命令类型映射 Variant(single → 布尔 YX 点,setpoint → 数值 YC 点)。
            let variant = match kind.as_str() {
                "single" => Variant::Boolean(value != 0.0),
                "setpoint" => {
                    // 先读一眼当前值, 按节点实际类型写 —— 一律写 Double 会被
                    // Int32/Float 节点以 BadTypeMismatch 拒绝(2026-12 审计 O3)。
                    let s2 = session.clone();
                    let cur: Option<Variant> = tokio::task::spawn_blocking(move || {
                        let s = s2.read();
                        let id = ReadValueId {
                            node_id: NodeId::new(OPC_UA_NS, ioa),
                            attribute_id: AttributeId::Value as u32,
                            index_range: UAString::null(),
                            data_encoding: QualifiedName::null(),
                        };
                        s.read(&[id], TimestampsToReturn::Neither, 0.0)
                            .ok()
                            .and_then(|v| v.into_iter().next())
                            .and_then(|dv| dv.value)
                    })
                    .await
                    .unwrap_or(None);
                    coerce_numeric_variant(cur.as_ref(), value)
                }
                other => {
                    return Err(MasterError::SendError(format!(
                        "OPC UA 不支持命令类型: {other}"
                    )))
                }
            };
            // Session::write 是同步阻塞 API,经 spawn_blocking 不阻塞 tokio。
            let result = tokio::task::spawn_blocking(move || {
                let s = session.read();
                let write_value = WriteValue {
                    node_id: NodeId::new(OPC_UA_NS, ioa),
                    attribute_id: AttributeId::Value as u32,
                    index_range: UAString::null(),
                    value: DataValue::value_only(variant),
                };
                s.write(&[write_value])
            })
            .await
            .map_err(|e| MasterError::SendError(format!("OPC UA 写线程异常: {e}")))?;
            match result {
                Ok(statuses) => match statuses.first() {
                    Some(st) if st.is_good() => Ok(()),
                    Some(st) => Err(MasterError::SendError(format!("OPC UA 写失败: {st}"))),
                    None => Err(MasterError::SendError("OPC UA 写无响应".into())),
                },
                Err(e) => Err(MasterError::SendError(format!("OPC UA 写请求失败: {e}"))),
            }
        })
    }
}

/// 按目标节点当前值的类型, 把设定值转成对应的 Variant(写不匹配的类型会 BadTypeMismatch)。
fn coerce_numeric_variant(current: Option<&Variant>, value: f64) -> Variant {
    match current {
        Some(Variant::Boolean(_)) => Variant::Boolean(value != 0.0),
        Some(Variant::SByte(_)) => Variant::SByte(value as i8),
        Some(Variant::Byte(_)) => Variant::Byte(value as u8),
        Some(Variant::Int16(_)) => Variant::Int16(value as i16),
        Some(Variant::UInt16(_)) => Variant::UInt16(value as u16),
        Some(Variant::Int32(_)) => Variant::Int32(value as i32),
        Some(Variant::UInt32(_)) => Variant::UInt32(value as u32),
        Some(Variant::Int64(_)) => Variant::Int64(value as i64),
        Some(Variant::UInt64(_)) => Variant::UInt64(value as u64),
        Some(Variant::Float(_)) => Variant::Float(value as f32),
        Some(Variant::Double(_)) => Variant::Double(value),
        _ => Variant::Double(value),
    }
}

/// 建立 OPC UA 会话(阻塞)。安全策略步骤1 固定 None(匿名/用户名密码)。
fn establish_session(cfg: &OpcUaConfig) -> Result<Arc<RwLock<Session>>, String> {
    let (identity, user_token_policy) = match (&cfg.username, &cfg.password) {
        (Some(u), Some(p)) => (
            IdentityToken::UserName(u.clone(), p.clone()),
            UserTokenPolicy {
                policy_id: UAString::from("username"),
                token_type: opcua::types::UserTokenType::UserName,
                issued_token_type: UAString::null(),
                issuer_endpoint_url: UAString::null(),
                security_policy_uri: UAString::null(),
            },
        ),
        _ => (IdentityToken::Anonymous, UserTokenPolicy::anonymous()),
    };

    // OPC UA 安全策略/模式(O5): 旧实现写死 None+None+trust_server_certs(true),
    // 等于明文、不校验服务端证书。现在按配置选择; 非 None 策略必须先有 PKI 目录。
    let policy = cfg
        .security_policy
        .parse::<SecurityPolicy>()
        .map_err(|_| format!("OPC UA 安全策略无法识别: {}", cfg.security_policy))?;
    let mode: MessageSecurityMode = cfg.security_mode.as_str().into();
    let uses_security = !matches!(policy, SecurityPolicy::None);
    if uses_security && matches!(mode, MessageSecurityMode::None) {
        return Err(format!(
            "OPC UA 安全策略 {} 不能配安全模式 None(应选 Sign 或 SignAndEncrypt)",
            cfg.security_policy
        ));
    }
    if uses_security && cfg.pki_dir.is_none() {
        return Err(format!(
            "OPC UA 安全策略 {} 需要 pki_dir(PKI 目录: own 证书/私钥 + trusted 服务端证书)",
            cfg.security_policy
        ));
    }
    let pki_dir = cfg
        .pki_dir
        .clone()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("iec104sim-opcua-pki"));
    let endpoint = ClientEndpoint {
        url: cfg.endpoint_url.clone(),
        security_policy: policy.to_str().to_string(),
        security_mode: mode.to_string(),
        user_token_id: match identity {
            IdentityToken::UserName(ref u, _) => u.clone(),
            _ => ANONYMOUS_USER_TOKEN_ID.to_string(),
        },
    };

    let mut client = ClientBuilder::new()
        .application_name("IEC104Sim OPC UA Master")
        .application_uri("urn:iec104sim:opcua-master")
        .pki_dir(pki_dir)
        .endpoints(vec![("default", endpoint)])
        .default_endpoint("default")
        // None 策略: 兼容旧行为(信任任意服务端证书、自动生成示例密钥);
        // 非 None 策略: 必须用 PKI 目录里真实的 own 证书/私钥, 并按信任列表校验证书。
        .create_sample_keypair(!uses_security)
        .trust_server_certs(cfg.trust_server_certs && !uses_security)
        .session_retry_limit(0) // 重连由网关 supervisor 负责
        .client()
        .ok_or_else(|| "OPC UA 客户端配置无效".to_string())?;

    let endpoint_desc: EndpointDescription = (
        cfg.endpoint_url.as_str(),
        policy.to_str(),
        mode,
        user_token_policy,
    )
        .into();
    client
        .connect_to_endpoint(endpoint_desc, identity)
        .map_err(|e| format!("OPC UA 连接/会话建立失败: {e}"))
}

/// 后台轮询线程(同步): 周期 read 点表 → mpsc 发回 → 桥接线程写 received_data。
fn poll_loop(
    inner: Arc<OpcUaInner>,
    session: Arc<RwLock<Session>>,
    value_tx: mpsc::Sender<OpcUaReading>,
    refresh_rx: std::sync::mpsc::Receiver<()>,
) {
    let points: Vec<(u32, String, NodeId)> = inner
        .config
        .points
        .iter()
        .map(|p| {
            (
                p.point_id as u32,
                p.category.clone(),
                NodeId::new(OPC_UA_NS, p.point_id as u32),
            )
        })
        .collect();
    let poll_interval = inner.config.poll_interval;
    // 2026-12 审计: 分块上限**自适应**服务端 MaxNodesPerRead。O7 固定 500 块在
    // MaxNodesPerRead < 500 的服务端(常见 100,甚至 10/2)仍会整批 BadTooManyOperations,
    // 导致每次轮询都失败、链路被误判 Error 并循环重连。遇到服务端级
    // BadTooManyOperations 时把块大小减半重试,并记住更小上限供后续轮次使用。
    let mut chunk_limit = MAX_NODES_PER_READ.max(1);

    loop {
        if inner.stop_flag.load(Ordering::SeqCst) {
            return;
        }
        // 读一轮(全量), 按 chunk_limit 分块。
        let mut read_err: Option<String> = None;
        let mut idx = 0usize;
        while idx < points.len() {
            let take = chunk_limit.min(points.len() - idx);
            let chunk = &points[idx..idx + take];
            let nodes: Vec<ReadValueId> = chunk
                .iter()
                .map(|(_, _, node_id)| ReadValueId {
                    node_id: node_id.clone(),
                    attribute_id: AttributeId::Value as u32,
                    index_range: UAString::null(),
                    data_encoding: QualifiedName::null(),
                })
                .collect();
            match session.read().read(&nodes, TimestampsToReturn::Both, 0.0) {
                Ok(values) => {
                    if values.len() != chunk.len() {
                        // 服务端少返回/多返回: 本块丢弃但不静默(2026-12 审计 O2)。
                        let n = inner.rounds_dropped.fetch_add(1, Ordering::Relaxed) + 1;
                        if n == 1 || n % 100 == 0 {
                            log::warn!(
                                "OPC UA 读回条目数 {} 与块内点数 {} 不一致, 本块丢弃(累计 {} 块)",
                                values.len(), chunk.len(), n
                            );
                        }
                        idx += take;
                        continue;
                    }
                    for ((point_id, category, _), dv) in chunk.iter().zip(values.into_iter()) {
                        // 通道满时阻塞等桥接线程消费(有界缓冲)。
                        let _ = value_tx.blocking_send(OpcUaReading {
                            point_id: *point_id,
                            category: category.clone(),
                            value: dv.value,
                            status: dv.status,
                            timestamp: dv.source_timestamp,
                        });
                    }
                    idx += take;
                }
                Err(e) if e == StatusCode::BadTooManyOperations && take > 1 => {
                    let next = (take / 2).max(1);
                    log::warn!(
                        "OPC UA 服务端限制 MaxNodesPerRead(块 {take} 被拒 BadTooManyOperations), 调整为 {next} 重试"
                    );
                    chunk_limit = next;
                    // 同一 idx 用更小块重试。
                }
                Err(e) => {
                    read_err = Some(format!("OPC UA 读失败: {e}"));
                    break; // 会话级错误(断链/服务端拒绝): 本轮其余块也不必再试
                }
            }
        }
        if let Some(e) = read_err {
            log::warn!("{e}");
            inner.state_tx.send_replace(MasterState::Error);
            return; // 等 supervisor 重连
        }
        // 睡眠(100ms 分片,响应 stop_flag 与 refresh 触发)。
        let mut slept = 0u64;
        let total = poll_interval.as_millis() as u64;
        while slept < total {
            if inner.stop_flag.load(Ordering::SeqCst) {
                return;
            }
            if refresh_rx.try_recv().is_ok() {
                break; // 触发全量读: 立即进入下一轮。
            }
            std::thread::sleep(Duration::from_millis(100));
            slept += 100;
        }
    }
}

/// 桥接线程(tokio): mpsc 收值 → 映射 DataPoint → received_data.insert。
///
/// 2026-12 审计: 读到 Bad 且没有可用值(如 BadSensorFailure/无 Variant)时不再整条丢弃
/// (旧实现丢弃后旧值仍带 good quality,界面/快照看不出测点已失效);现在保留上一次好值,
/// 只把 quality 置 invalid。没有历史值的点不插入(避免凭空造点/误发 SOE)。
async fn bridge_loop(inner: Arc<OpcUaInner>, mut rx: mpsc::Receiver<OpcUaReading>) {
    while let Some(reading) = rx.recv().await {
        if let Some(dp) = map_reading(&reading) {
            inner.received_data.write().await.insert(inner.config.ca, dp);
            continue;
        }
        let bad = reading.status.map(|s| !s.is_good()).unwrap_or(false);
        if !bad {
            continue;
        }
        let at = match reading.category.trim() {
            "YX" | "SOE" => AsduTypeId::MSpNa1,
            "YC" => AsduTypeId::MMeNc1,
            "KWH" => AsduTypeId::MItNa1,
            _ => continue,
        };
        let mut rd = inner.received_data.write().await;
        let existing = rd
            .ca_map(inner.config.ca)
            .and_then(|m| m.get(reading.point_id, at))
            .cloned();
        if let Some(mut dp) = existing {
            if !dp.quality.iv {
                dp.quality = QualityFlags::invalid();
                rd.insert(inner.config.ca, dp);
            }
        }
    }
}

/// Variant 是否携带有效值(None 与 OPC UA Null/Empty 都算无值)。
fn has_meaningful_value(value: &Option<Variant>) -> bool {
    match value {
        None => false,
        Some(Variant::Empty) => false,
        Some(_) => true,
    }
}

/// 布尔读数(含数值→非零)。
fn variant_bool(value: &Option<Variant>) -> bool {
    match value {
        Some(Variant::Boolean(b)) => *b,
        Some(v) => v.as_f64().map(|f| f != 0.0).unwrap_or(false),
        None => false,
    }
}

/// 整型读数(i32 截断;非整数返回 None)。
fn variant_int(value: &Option<Variant>) -> Option<i32> {
    match value {
        Some(Variant::SByte(v)) => Some(*v as i32),
        Some(Variant::Byte(v)) => Some(*v as i32),
        Some(Variant::Int16(v)) => Some(*v as i32),
        Some(Variant::UInt16(v)) => Some(*v as i32),
        Some(Variant::Int32(v)) => Some(*v),
        Some(Variant::UInt32(v)) => Some(*v as i32),
        Some(Variant::Int64(v)) => Some(*v as i32),
        Some(Variant::UInt64(v)) => Some(*v as i32),
        Some(v) => v.as_f64().map(|f| f as i32),
        None => None,
    }
}

/// 是否整型 Variant。
fn is_integer_variant(value: &Option<Variant>) -> bool {
    matches!(
        value,
        Some(
            Variant::SByte(_)
                | Variant::Byte(_)
                | Variant::Int16(_)
                | Variant::UInt16(_)
                | Variant::Int32(_)
                | Variant::UInt32(_)
                | Variant::Int64(_)
                | Variant::UInt64(_)
        )
    )
}

/// 原始读数 → DataPoint。按点表分类映射:
/// YX→MSpNa1/SinglePoint、SOE→MSpTb1/SinglePoint、YC→MMeNc1/ShortFloat、KWH→MItNa1/IntegratedTotal;
/// 分类缺失时按 Variant 类型回退(布尔→YX、整数→KWH、浮点→YC)。
fn map_reading(r: &OpcUaReading) -> Option<DataPoint> {
    let category = r.category.trim();
    let (asdu_type, value) = match category {
        // 2026-12 审计: Bad 状态且无值(Variant 为空)时不得当成 false —— 否则一次读失败
        // 会把 YX 伪造成 0,下游按值变化生成假 SOE(旧实现 variant_bool(None)=false)。
        // 无值直接不产出 DataPoint(由 bridge_loop 把已有点标 IV)。
        "YX" => {
            // 无值(None)或空 Variant(Empty ≡ Null)都视为"无有效读数"。
            if !has_meaningful_value(&r.value) {
                return None;
            }
            (
                AsduTypeId::MSpNa1,
                DataPointValue::SinglePoint { value: variant_bool(&r.value) },
            )
        }
        "SOE" => {
            if !has_meaningful_value(&r.value) {
                return None;
            }
            (
                AsduTypeId::MSpTb1,
                DataPointValue::SinglePoint { value: variant_bool(&r.value) },
            )
        }
        "YC" => {
            let v = r.value.as_ref().and_then(|v| v.as_f64())? as f32;
            (AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value: v })
        }
        "KWH" => {
            let v = variant_int(&r.value)?;
            (
                AsduTypeId::MItNa1,
                DataPointValue::IntegratedTotal { value: v, carry: false, sequence: 0, adjusted: false },
            )
        }
        _ => match &r.value {
            Some(Variant::Boolean(_)) => (
                AsduTypeId::MSpNa1,
                DataPointValue::SinglePoint { value: variant_bool(&r.value) },
            ),
            Some(v) if is_integer_variant(&r.value) => (
                AsduTypeId::MItNa1,
                DataPointValue::IntegratedTotal {
                    value: variant_int(&r.value)?,
                    carry: false,
                    sequence: 0,
                    adjusted: false,
                },
            ),
            Some(v) if v.as_f64().is_some() => (
                AsduTypeId::MMeNc1,
                DataPointValue::ShortFloat { value: v.as_f64().unwrap_or(0.0) as f32 },
            ),
            _ => return None,
        },
    };
    let quality = match r.status {
        Some(s) if s.is_good() => QualityFlags::good(),
        Some(_) => QualityFlags::invalid(),
        None => QualityFlags::good(),
    };
    // O6: 不少服务端把 source_timestamp 发成 null(OPC UA 空时间 = 1601-01-01),
    // 旧实现会原样当点时间戳 → 快照/SOE/趋势里出现 1601 的时间。null 或明显不合理的
    // 年份(< 2000)统一视为"无时标" → 用当前时间。
    let timestamp = r
        .timestamp
        .and_then(|t| {
            if t.is_null() {
                return None;
            }
            let dt = chrono::DateTime::parse_from_rfc3339(&t.to_rfc3339())
                .ok()
                .map(|d| d.with_timezone(&chrono::Utc))?;
            use chrono::Datelike;
            if dt.year() < 2000 {
                return None;
            }
            Some(dt)
        })
        .or_else(|| Some(chrono::Utc::now()));
    Some(DataPoint {
        ioa: r.point_id,
        asdu_type,
        value,
        quality,
        timestamp,
        update_seq: 0,
        test: false,
                group: 0,
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opcua::server::address_space::variable::{Variable, VariableBuilder};
    use opcua::server::address_space::{AccessLevel, UserAccessLevel};
    use opcua::server::builder::ServerBuilder;

    /// 串行化两个内嵌 OPC UA server 的集成测试,消除 `free_port` 的 TOCTOU 竞态:
    /// 释放端口后到 server 绑定前的窗口内,并行跑的另一个测试可能抢到同一端口,
    /// 导致 AddrInUse(workspace 并行时偶发)。两个测试串行后,任一时刻只绑定一个端口。
    static OPCUA_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    /// 起内嵌 OPC UA server(ServerBuilder::new_sample,独立线程)。
    /// 数据命名空间 ns=2,变量: 100=布尔(true)、200=浮点(25.5)、300=整型(1234)(只读);
    /// 400=布尔(false)、500=浮点(0.0)(可写,供步骤2 Write 遥控测试)。
    fn start_sample_server(port: u16, pki_dir: &std::path::Path) -> std::thread::JoinHandle<()> {
        let server = ServerBuilder::new_sample()
            .host_and_port("127.0.0.1", port)
            .pki_dir(pki_dir)
            .discovery_server_url(None)
            .server()
            .expect("内嵌 server 应可构建");
        {
            let address_space_ref = server.address_space();
            let mut address_space = address_space_ref.write();
            let ns = address_space
                .register_namespace("urn:test:data")
                .expect("注册数据命名空间应成功");
            assert_eq!(ns, OPC_UA_NS, "数据命名空间应为 2(与 OpcUaMaster 默认一致)");
            let folder = address_space
                .add_folder("Test", "Test", &NodeId::objects_folder_id())
                .expect("添加文件夹应成功");
            let vars = vec![
                Variable::new(&NodeId::new(ns, 100), "v100", "v100", true),
                Variable::new(&NodeId::new(ns, 200), "v200", "v200", 25.5f64),
                Variable::new(&NodeId::new(ns, 300), "v300", "v300", 1234i32),
                VariableBuilder::new(&NodeId::new(ns, 400), "w400", "w400")
                    .data_type(DataTypeId::Boolean)
                    .user_access_level(UserAccessLevel::CURRENT_READ | UserAccessLevel::CURRENT_WRITE)
                    .access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE)
                    .value(false)
                    .build(),
                VariableBuilder::new(&NodeId::new(ns, 500), "w500", "w500")
                    .data_type(DataTypeId::Double)
                    .user_access_level(UserAccessLevel::CURRENT_READ | UserAccessLevel::CURRENT_WRITE)
                    .access_level(AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE)
                    .value(0.0f64)
                    .build(),
            ];
            let _ = address_space.add_variables(vars, &folder);
        }
        std::thread::spawn(move || server.run())
    }

    fn test_point(point_id: i32, category: &str) -> Point {
        Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id,
            target_name: format!("p{point_id}"),
            category: category.into(),
            asdu_type_id: 0,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        }
    }

    /// O6 回归: 服务端把 source_timestamp 发成 null(OPC UA 空时间 = 1601-01-01)时,
    /// 不能把 1601 当点时间戳写入快照, 应回退到当前时间。
    #[test]
    fn map_reading_treats_null_timestamp_as_now() {
        let before = chrono::Utc::now();
        let dp = map_reading(&OpcUaReading {
            point_id: 100,
            category: "YX".into(),
            value: Some(Variant::Boolean(true)),
            status: Some(StatusCode::Good),
            timestamp: Some(DateTime::null()),
        })
        .unwrap();
        let ts = dp.timestamp.expect("应回退为当前时间");
        assert!(ts >= before - chrono::Duration::seconds(1), "不得是 1601: {ts}");
        use chrono::Datelike;
        assert!(ts.year() >= 2000, "时间戳年份应合理, 实际 {}", ts.year());

        // 正常时标应原样采用
        use chrono::TimeZone;
        let real = DateTime::from(chrono::Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap());
        let dp2 = map_reading(&OpcUaReading {
            point_id: 101,
            category: "YX".into(),
            value: Some(Variant::Boolean(false)),
            status: Some(StatusCode::Good),
            timestamp: Some(real),
        })
        .unwrap();
        let ts2 = dp2.timestamp.unwrap();
        assert_eq!((ts2.year(), ts2.month(), ts2.day()), (2026, 3, 4));
    }

    #[test]
    fn map_reading_categories() {
        let dp = map_reading(&OpcUaReading {
            point_id: 100,
            category: "YX".into(),
            value: Some(Variant::Boolean(true)),
            status: Some(StatusCode::Good),
            timestamp: None,
        })
        .unwrap();
        assert_eq!(dp.ioa, 100);
        assert_eq!(dp.asdu_type, AsduTypeId::MSpNa1);
        assert!(matches!(dp.value, DataPointValue::SinglePoint { value: true }));

        let dp = map_reading(&OpcUaReading {
            point_id: 200,
            category: "YC".into(),
            value: Some(Variant::Double(25.5)),
            status: Some(StatusCode::Good),
            timestamp: None,
        })
        .unwrap();
        assert_eq!(dp.asdu_type, AsduTypeId::MMeNc1);
        assert!(matches!(dp.value, DataPointValue::ShortFloat { value } if (value - 25.5).abs() < 1e-4));

        let dp = map_reading(&OpcUaReading {
            point_id: 300,
            category: "KWH".into(),
            value: Some(Variant::Int32(1234)),
            status: Some(StatusCode::Good),
            timestamp: None,
        })
        .unwrap();
        assert_eq!(dp.asdu_type, AsduTypeId::MItNa1);
        assert!(matches!(dp.value, DataPointValue::IntegratedTotal { value: 1234, .. }));

        // YC 读失败(无值)→ None。
        assert!(map_reading(&OpcUaReading {
            point_id: 200,
            category: "YC".into(),
            value: None,
            status: Some(StatusCode::BadUnexpectedError),
            timestamp: None,
        })
        .is_none());
    }

    /// 2026-12 审计回归: YX/SOE 读到 Bad 且无值(Variant 为空)时不得伪造成 false;
    /// 带值但 Bad 时应保留值并映射 quality=IV。
    #[test]
    fn map_reading_bad_status_without_value_does_not_fabricate_false() {
        let dp = map_reading(&OpcUaReading {
            point_id: 100,
            category: "YX".into(),
            value: None,
            status: Some(StatusCode::BadSensorFailure),
            timestamp: None,
        });
        assert!(dp.is_none(), "YX 读失败且无值不得产出 false(会误发 SOE): {dp:?}");

        let dp = map_reading(&OpcUaReading {
            point_id: 210,
            category: "YC".into(),
            value: Some(Variant::Double(77.0)),
            status: Some(StatusCode::BadSensorFailure),
            timestamp: None,
        })
        .expect("YC Bad 但带值应保留值并标 quality=IV");
        assert!(dp.quality.iv, "Bad 状态应映射 quality=IV");
    }

    /// 端到端: 内嵌 OPC UA server → OpcUaMaster connect → 轮询 →
    /// received_data 出现布尔/数值/累计量三映射点。
    /// O3 回归: setpoint 写入按节点实际类型转换, 不再一律写 Double。
    #[test]
    fn coerce_numeric_variant_matches_node_type() {
        assert!(matches!(coerce_numeric_variant(Some(&Variant::Int32(0)), 5.0), Variant::Int32(5)));
        assert!(matches!(coerce_numeric_variant(Some(&Variant::Float(0.0)), 2.5), Variant::Float(v) if (v - 2.5).abs() < 1e-6));
        assert!(matches!(coerce_numeric_variant(Some(&Variant::UInt16(0)), 7.0), Variant::UInt16(7)));
        assert!(matches!(coerce_numeric_variant(Some(&Variant::Boolean(false)), 1.0), Variant::Boolean(true)));
        assert!(matches!(coerce_numeric_variant(Some(&Variant::Double(0.0)), 1.5), Variant::Double(_)));
        // 未知类型 / 无当前值 → 退回 Double
        assert!(matches!(coerce_numeric_variant(None, 1.5), Variant::Double(_)));
        assert!(matches!(coerce_numeric_variant(Some(&Variant::String(UAString::null())), 1.5), Variant::Double(_)));
    }

    #[tokio::test]
    async fn opcua_poll_reads_points_from_embedded_server() {
        let _guard = OPCUA_TEST_LOCK.lock().await;
        let port = free_port();
        let pki_dir = std::env::temp_dir().join(format!("iec104sim-opcua-test-{}", std::process::id()));
        std::fs::create_dir_all(&pki_dir).ok();
        let server_thread = start_sample_server(port, &pki_dir);

        // 等待内嵌 server 完成建链监听(首次会生成样例密钥,耗时较长)。
        let ready = {
            let mut ok = false;
            for _ in 0..150 {
                if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    ok = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            ok
        };
        assert!(ready, "内嵌 OPC UA server 应在 30s 内就绪");

        let mut master = OpcUaMaster::new(OpcUaConfig {
            endpoint_url: format!("opc.tcp://127.0.0.1:{port}/"),
            username: None,
            password: None,
            poll_interval: Duration::from_millis(200),
            connect_timeout: Duration::from_secs(30),
            ca: 1,
            points: vec![
                test_point(100, "YX"),
                test_point(200, "YC"),
                test_point(300, "KWH"),
            ],
            ..Default::default()
        });
        master.connect().await.expect("连接内嵌 server 应成功");
        assert_eq!(master.state(), MasterState::Connected);

        // 轮询等待三映射点出现(周期 200ms,上限 15s)。
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let (mut yx, mut yc, mut kwh) = (false, false, false);
        while std::time::Instant::now() < deadline {
            let rd = master.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            if let Some(p) = map.get(100, AsduTypeId::MSpNa1) {
                assert!(matches!(p.value, DataPointValue::SinglePoint { value: true }));
                yx = true;
            }
            if let Some(p) = map.get(200, AsduTypeId::MMeNc1) {
                assert!(matches!(p.value, DataPointValue::ShortFloat { value } if (value - 25.5).abs() < 1e-3));
                yc = true;
            }
            if let Some(p) = map.get(300, AsduTypeId::MItNa1) {
                assert!(matches!(p.value, DataPointValue::IntegratedTotal { value: 1234, .. }));
                kwh = true;
            }
            if yx && yc && kwh {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(yx, "YX 点(布尔→SinglePoint)应被轮询到");
        assert!(yc, "YC 点(浮点→ShortFloat)应被轮询到");
        assert!(kwh, "KWH 点(整型→IntegratedTotal)应被轮询到");

        // refresh_all 触发一次全量读,不报错。
        master.refresh_all(1).await.expect("refresh_all 应成功");
        // send_control 步骤1 不支持(读节点不可写)。
        assert!(master.send_control("single".into(), 100, 1.0, false, 0, 1).await.is_err());

        master.disconnect().await.expect("断开应成功");
        assert_eq!(master.state(), MasterState::Disconnected);

        // 内嵌 server 常驻运行(无 abort 接口),不 join,进程退出时随之回收。
        drop(server_thread);
        let _ = pki_dir;
    }

    /// 步骤2: Write 遥控。内嵌 server 设可写节点 400(布尔)/500(浮点),
    /// send_control(single/setpoint) → 读回值变化。
    #[tokio::test]
    async fn opcua_write_remote_control() {
        let _guard = OPCUA_TEST_LOCK.lock().await;
        let port = free_port();
        let pki_dir = std::env::temp_dir().join(format!(
            "iec104sim-opcua-test-{}-w",
            std::process::id()
        ));
        std::fs::create_dir_all(&pki_dir).ok();
        let server_thread = start_sample_server(port, &pki_dir);

        let ready = {
            let mut ok = false;
            for _ in 0..150 {
                if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    ok = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            ok
        };
        assert!(ready, "内嵌 OPC UA server 应在 30s 内就绪");

        let mut master = OpcUaMaster::new(OpcUaConfig {
            endpoint_url: format!("opc.tcp://127.0.0.1:{port}/"),
            username: None,
            password: None,
            poll_interval: Duration::from_millis(200),
            connect_timeout: Duration::from_secs(30),
            ca: 1,
            points: vec![test_point(400, "YX"), test_point(500, "YC")],
            ..Default::default()
        });
        master.connect().await.expect("连接内嵌 server 应成功");

        // 等待初始值(false/0.0)被轮询到。
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut initial = (false, false);
        while std::time::Instant::now() < deadline {
            let rd = master.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            if map.contains(400, AsduTypeId::MSpNa1) {
                initial.0 = true;
            }
            if map.contains(500, AsduTypeId::MMeNc1) {
                initial.1 = true;
            }
            if initial.0 && initial.1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(initial.0 && initial.1, "可写点初始值应被轮询到");

        // single → 写布尔(YX 点 400)。
        master
            .send_control("single".into(), 400, 1.0, false, 0, 1)
            .await
            .expect("single 写布尔应成功");
        // setpoint → 写数值(YC 点 500)。
        master
            .send_control("setpoint".into(), 500, 12.5, false, 0, 1)
            .await
            .expect("setpoint 写数值应成功");
        // 其它 kind 不支持。
        assert!(master.send_control("double".into(), 400, 1.0, false, 0, 1).await.is_err());

        // 读回值变化(等一轮轮询)。
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let (mut w400, mut w500) = (false, false);
        while std::time::Instant::now() < deadline {
            let rd = master.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            if let Some(p) = map.get(400, AsduTypeId::MSpNa1) {
                if matches!(p.value, DataPointValue::SinglePoint { value: true }) {
                    w400 = true;
                }
            }
            if let Some(p) = map.get(500, AsduTypeId::MMeNc1) {
                if matches!(p.value, DataPointValue::ShortFloat { value } if (value - 12.5).abs() < 1e-3) {
                    w500 = true;
                }
            }
            if w400 && w500 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(w400, "single 写后节点 400 应读回 true");
        assert!(w500, "setpoint 写后节点 500 应读回 12.5");

        master.disconnect().await.expect("断开应成功");
        drop(server_thread);
        let _ = pki_dir;
    }
}

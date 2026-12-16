//! SCADA 运行时引擎。
//!
//! 职责分层:
//! - `RuntimeManager`: 全站注册表 + 配置热更新(reconcile)+ 事件分发;
//! - `StationRuntime`: 单站 = 参数/点表/链路集合 + 活跃链路仲裁 + 实时快照 + SOE;
//! - `LinkRuntime`: 单链路 = MasterConnection 督导(supervisor)任务,负责
//!   连接/重连/状态机/数据转发;
//! - SOE 归档走独立写线程(批量事务),不阻塞协议路径。
//!
//! 主备规则(需求 3.2):所有启用链路同时连接;活跃 = 健康链路中优先级最高者;
//! 故障自动切换;高优先级恢复后需稳定 `PREEMPT_DELAY` 秒才抢占,防抖动。

use crate::scada_db::{Database, Link, Point, SoeRecord, Station, StationParams};
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::types::{AsduTypeId, DataCategory};
use iec104sim_core::layout::AsduLayout;
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::master::{MasterConfig, MasterConnection, MasterError, MasterState, SharedReceivedData, TlsConfig, TlsVersionPolicy};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::{mpsc, watch};

/// 高优先级链路恢复后的抢占稳定期(秒)。
pub const PREEMPT_DELAY_SECS: u64 = 3;
/// 数据轮询间隔(链路 supervisor 从 core 增量拉取)。
const DATA_POLL_MS: u64 = 500;
/// 每站 SOE 内存环形缓冲容量。
const SOE_RING_CAP: usize = 2000;
/// SOE 归档写通道容量(P1-11): SQLite 持锁/磁盘慢时积压超过该值即丢弃新记录
/// 并计数告警,避免无界内存堆积。
const SOE_ARCHIVE_CHANNEL_CAP: usize = 20_000;

/// 测点「信号族」:用于点表/快照键,支持 YX/YC 同号段。
/// 离散量(单/双点/步位/位串/打包事件)归 YX,模拟量归 YC,累计量归 KWH;
/// 配置里的 SOE 归入 YX 族(同一离散信号族)。
fn family_of_category(category: &str) -> &'static str {
    match category {
        "YX" | "SOE" => "YX",
        "KWH" => "KWH",
        _ => "YC",
    }
}

/// 由 ASDU 类型推断信号族(与 `family_of_category` 对应)。
fn family_of_asdu(t: AsduTypeId) -> &'static str {
    match t.category() {
        DataCategory::IntegratedTotals => "KWH",
        DataCategory::SinglePoint
        | DataCategory::DoublePoint
        | DataCategory::StepPosition
        | DataCategory::Bitstring => "YX",
        _ => "YC",
    }
}

// ---------------------------------------------------------------------------
// 状态定义
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    Stopped,
    Failed,
    Connecting,
    Degraded,
    Online,
}

impl LinkState {
    /// 仲裁评分: 在线 > 降级 > 连接中 > 失败 > 停止。
    pub fn score(self) -> u8 {
        match self {
            Self::Online => 4,
            Self::Degraded => 3,
            Self::Connecting => 2,
            Self::Failed => 1,
            Self::Stopped => 0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Connecting => "connecting",
            Self::Degraded => "degraded",
            Self::Online => "online",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStats {
    pub rx_points: u64,
    pub reconnects: u64,
    pub last_data_secs_ago: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineeredPoint {
    pub point_id: i32,
    pub name: String,
    pub category: String,
    pub asdu_type_id: u8,
    pub value: String,
    /// 工程值数值(时序库写入用)。
    pub value_num: f64,
    pub raw: String,
    pub unit: String,
    pub quality: String,
    pub quality_bad: bool,
    pub timestamp: Option<String>,
    pub link_id: String,
    /// 链路协议(iec104 | iec102 | iec102_ft12 | modbus_tcp | modbus_rtu | modbus_udp | opcua)。
    pub protocol: String,
    // ---- 协议保真度元数据(仅对应类型存在,转发第三方用) ----
    /// 步位置 transient 位(VTI bit7)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transient: Option<bool>,
    /// 累计量 BCR:进位标志(CY)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_carry: Option<bool>,
    /// 累计量 BCR:序号(SQ,0-31)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_sequence: Option<u8>,
    /// 累计量 BCR:计数器被调整标志(CA)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_adjusted: Option<bool>,
}

// ---------------------------------------------------------------------------
// 事件(推送给前端)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScadaEvent {
    #[serde(rename_all = "camelCase")]
    LinkState {
        station_id: String,
        link_id: String,
        state: String,
        detail: String,
        stats: LinkStats,
    },
    #[serde(rename_all = "camelCase")]
    ActiveLink {
        station_id: String,
        link_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Data {
        station_id: String,
        points: Vec<EngineeredPoint>,
    },
    #[serde(rename_all = "camelCase")]
    Soe {
        station_id: String,
        record: SoeRecord,
    },
    #[serde(rename_all = "camelCase")]
    ClusterEvent {
        ev: crate::scada_cluster::ClusterEvent,
    },
}

// ---------------------------------------------------------------------------
// 全局状态
// ---------------------------------------------------------------------------

/// 由 Tauri 管理的全局状态: 配置库 + 运行时。
pub struct ScadaState {
    pub db: Arc<Database>,
    pub runtime: Arc<RuntimeManager>,
    /// 用户认证(网关守护进程挂载;桌面壳控制台为 None)。
    pub auth: Option<Arc<crate::scada_auth::AuthManager>>,
    /// 机器通道令牌(守护进程注入;桌面壳为空)。
    pub api_token: std::sync::RwLock<String>,
}

impl ScadaState {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        Self::with_auth(db, None)
    }

    pub fn with_auth(db: Arc<Database>, auth: Option<Arc<crate::scada_auth::AuthManager>>) -> Arc<Self> {
        Arc::new(Self {
            db: db.clone(),
            runtime: RuntimeManager::new(db),
            auth,
            api_token: std::sync::RwLock::new(String::new()),
        })
    }

    /// 读取机器通道令牌。
    pub fn api_token(&self) -> String {
        self.api_token.read().unwrap().clone()
    }
}

pub struct RuntimeManager {
    /// 事件总线: 守护进程(WS)或内嵌模式订阅此通道推送前端。
    events: tokio::sync::broadcast::Sender<ScadaEvent>,
    db: Arc<Database>,
    pub stations: RwLock<HashMap<String, Arc<StationRuntime>>>,
    /// SOE 归档写通道(独立线程批量落库)。有界:积压超限丢弃并计数(P1-11)。
    soe_tx: mpsc::Sender<SoeRecord>,
    /// SOE 归档通道因积压/发送失败丢弃的记录数(P1-11,诊断可见)。
    soe_dropped: AtomicU64,
    /// InfluxDB 1.x 时序存储 sink(可热开关)。
    pub influx: Arc<crate::scada_influx::InfluxSink>,
    /// MQTT 北向输出 sink(可热开关)。
    pub mqtt: Arc<crate::scada_mqtt::MqttSink>,
    /// 集群门控(可选): 启用后仅"本节点拥有"的子站允许拉起链路。
    pub cluster: RwLock<Option<Arc<crate::scada_cluster::ClusterManager>>>,
    /// 已删除子站墓碑(C3)：删除与 reconcile 并发时，防止已删除站被重新注册成
    /// 幽灵 StationRuntime / 孤儿链路；同 id 子站重新创建时按 DB 存在自动解除。
    removed_stations: RwLock<HashSet<String>>,
}

/// 从 DB 设置读取 Influx 配置(缺省用默认值)。
pub fn load_influx_config(db: &Database) -> crate::scada_influx::InfluxConfig {
    db.get_setting("influx_config")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 从 DB 设置读取 MQTT 配置(缺省用默认值)。
pub fn load_mqtt_config(db: &Database) -> crate::scada_mqtt::MqttConfig {
    db.get_setting("mqtt_config")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

impl RuntimeManager {
    pub fn new(db: Arc<Database>) -> Arc<Self> {
        // 归档写线程: 每 200ms 或积压 100 条落一批。有界通道(P1-11)。
        let (soe_tx, mut soe_rx) = mpsc::channel::<SoeRecord>(SOE_ARCHIVE_CHANNEL_CAP);
        let db_thread = db.clone();
        std::thread::Builder::new()
            .name("scada-soe-archive".into())
            .spawn(move || {
                let db = db_thread;
                let mut buf: Vec<SoeRecord> = Vec::with_capacity(256);
                loop {
                    match soe_rx.blocking_recv() {
                        Some(r) => {
                            buf.push(r);
                            while buf.len() < 100 {
                                match soe_rx.try_recv() {
                                    Ok(r) => buf.push(r),
                                    Err(_) => break,
                                }
                            }
                            if !buf.is_empty() {
                                let batch = std::mem::take(&mut buf);
                                // 写库失败(如 SQLite busy)时重试几次再放弃 —— 旧实现一次失败就把
                                // 整批 SOE 丢掉且只打一行日志, 现场会看到"SOE 缺一段"。
                                let mut last_err = None;
                                for attempt in 0..3 {
                                    match db.bulk_insert_soe(&batch) {
                                        Ok(_) => { last_err = None; break; }
                                        Err(e) => {
                                            last_err = Some(e);
                                            std::thread::sleep(std::time::Duration::from_millis(50 * (attempt + 1) as u64));
                                        }
                                    }
                                }
                                if let Some(e) = last_err {
                                    log::error!("SOE 归档失败(重试 3 次后放弃, 本批 {} 条丢失): {e}", batch.len());
                                }
                            }
                        }
                        None => break, // 通道关闭,退出
                    }
                }
            })
            .expect("failed to spawn SOE archive thread");
        let influx_cfg = load_influx_config(&db);
        let influx = crate::scada_influx::InfluxSink::new(influx_cfg);
        let mqtt_cfg = load_mqtt_config(&db);
        let mqtt = crate::scada_mqtt::MqttSink::new(mqtt_cfg);
        let (events, _) = tokio::sync::broadcast::channel::<ScadaEvent>(2048);
        Arc::new(Self {
            events,
            db,
            stations: RwLock::new(HashMap::new()),
            soe_tx,
            soe_dropped: AtomicU64::new(0),
            influx,
            mqtt,
            cluster: RwLock::new(None),
            removed_stations: RwLock::new(HashSet::new()),
        })
    }

    /// 订阅运行时事件(守护进程 WS 广播 / 内嵌模式转发)。
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ScadaEvent> {
        self.events.subscribe()
    }

    fn emit(&self, ev: &ScadaEvent) {
        let _ = self.events.send(ev.clone());
    }

    /// 外部模块(集群)推事件。
    pub fn emit_event(&self, ev: &ScadaEvent) {
        let _ = self.events.send(ev.clone());
    }

    pub fn station_ids(&self) -> Vec<String> {
        self.stations.read().unwrap().keys().cloned().collect()
    }

    /// 获取(或注册)一个站运行时。不启动任何链路。
    fn get_or_create(self: &Arc<Self>, station_id: &str) -> Arc<StationRuntime> {
        let mut stations = self.stations.write().unwrap();
        if let Some(s) = stations.get(station_id) {
            return s.clone();
        }
        let st = Arc::new(StationRuntime::new(
            station_id.to_string(),
            self.db.clone(),
            Arc::downgrade(self),
        ));
        stations.insert(station_id.to_string(), st.clone());
        st
    }

    /// 配置热更新: 按 DB 配置对齐某站的运行时(启动/停止链路、更新参数与点表)。
    /// 幂等,可被任意配置命令调用。
    pub fn reconcile(self: &Arc<Self>, station_id: &str) {
        // C3：已删除的站不再因并发 reconcile 被重新注册。墓碑只能由显式
        // 路径解除（create_station / 配置同步导入），不能因 DB 行暂时还在
        // （delete_station 先标记、后删 DB 的窗口）就自动清除，否则仍会复活幽灵站。
        if self.removed_stations.read().unwrap().contains(station_id) {
            return;
        }
        let st = self.get_or_create(station_id);
        st.reconcile();
    }

    /// 解除单个站的删除墓碑（同 id 子站被显式重建/导入时调用）。
    pub fn clear_removed(&self, station_id: &str) {
        self.removed_stations.write().unwrap().remove(station_id);
    }

    /// 解除全部删除墓碑（全量配置同步导入后调用，配置里的站应重新对齐）。
    pub fn clear_removed_all(&self) {
        self.removed_stations.write().unwrap().clear();
    }

    /// 移除一个站(删除子站时调用): 标记墓碑并停掉所有链路，再从注册表移除。
    /// 墓碑阻止删除窗口内的并发 reconcile 重新拉起/t 重新注册该站（C3）。
    pub fn remove_station(self: &Arc<Self>, station_id: &str) {
        self.removed_stations.write().unwrap().insert(station_id.to_string());
        if let Some(st) = self.stations.write().unwrap().remove(station_id) {
            st.removed.store(true, Ordering::SeqCst);
            st.stop_all_links();
        }
    }

    /// 程序启动: 为所有子站注册运行时(enabled 的拉起链路,
    /// 停用的仅注册以显示在总览中——需求 3.7 要求一览含未运行的子站)。
    pub fn start_all(self: &Arc<Self>) {
        let db = self.db();
        let stations: Vec<Station> = match db.list_stations() {
            Ok(v) => v,
            Err(e) => {
                log::error!("加载子站列表失败: {e}");
                return;
            }
        };
        for s in stations {
            // 全部注册;reconcile 内部按 enabled 决定是否拉起链路。
            let st = self.get_or_create(&s.station_id);
            st.reconcile();
        }
    }

    fn db(&self) -> Arc<Database> {
        self.db.clone()
    }

    fn soe_tx(&self) -> mpsc::Sender<SoeRecord> {
        self.soe_tx.clone()
    }

    /// SOE 归档丢弃计数(通道积压/发送失败,P1-11)。
    pub fn soe_dropped(&self) -> u64 {
        self.soe_dropped.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// 站运行时
// ---------------------------------------------------------------------------

pub struct StationRuntime {
    pub station_id: String,
    /// 期望运行态(镜像 DB stations.enabled)。
    desired: AtomicBool,
    pub name: RwLock<String>,
    pub params: RwLock<StationParams>,
    /// 点表: (point_id, 信号族) → Point(工程变换配置)。
    pub point_table: RwLock<HashMap<(i32, &'static str), Point>>,
    pub links: RwLock<HashMap<String, Arc<LinkRuntime>>>,
    pub active_link: RwLock<Option<String>>,
    /// 实时快照: (point_id, 信号族) → 工程值。
    pub snapshot: RwLock<HashMap<(i32, &'static str), EngineeredPoint>>,
    /// 收到但未匹配点表的 IOA(ioa, asdu_type_id)集合,辅助定位点表错位。
    pub unmatched: RwLock<std::collections::HashSet<(u32, u8)>>,
    /// 因公共地址(CA)与链路配置不符而被丢弃的数据帧计数(A1 回归可观测点)。
    pub ca_mismatch_dropped: std::sync::atomic::AtomicU64,
    pub soe_ring: RwLock<VecDeque<SoeRecord>>,
    /// 串行化 reconcile,避免并发配置变更竞态。
    reconcile_lock: tokio::sync::Mutex<()>,
    /// 已被删除(C3)：置位后拒绝再启动任何链路/仲裁任务；并发 reconcile 尽快退出。
    removed: AtomicBool,
    db: Arc<Database>,
    mgr: Weak<RuntimeManager>,
    arbiter_stop: tokio::sync::Notify,
    arbiter_handle: RwLock<Option<tokio::task::JoinHandle<()>>>,
}

impl StationRuntime {
    fn new(station_id: String, db: Arc<Database>, mgr: Weak<RuntimeManager>) -> Self {
        let params = StationParams::default_for(&station_id);
        Self {
            station_id,
            desired: AtomicBool::new(false),
            name: RwLock::new(String::new()),
            params: RwLock::new(params),
            point_table: RwLock::new(HashMap::new()),
            links: RwLock::new(HashMap::new()),
            active_link: RwLock::new(None),
            snapshot: RwLock::new(HashMap::new()),
            unmatched: RwLock::new(std::collections::HashSet::new()),
            ca_mismatch_dropped: std::sync::atomic::AtomicU64::new(0),
            soe_ring: RwLock::new(VecDeque::with_capacity(SOE_RING_CAP)),
            reconcile_lock: tokio::sync::Mutex::new(()),
            removed: AtomicBool::new(false),
            db,
            mgr,
            arbiter_stop: tokio::sync::Notify::new(),
            arbiter_handle: RwLock::new(None),
        }
    }

    fn reconcile(self: &Arc<Self>) {
        let st = self.clone();
        spawn_task(async move {
            let _guard = st.reconcile_lock.lock().await;
            if st.removed.load(Ordering::SeqCst) {
                st.stop_all_links();
                return;
            }
            let db = st.db.clone();

            // 子站已删除 → 整体停止。
            let station_row = match db.get_station(&st.station_id) {
                Ok(Some(s)) => s,
                Ok(None) | Err(_) => {
                    st.stop_all_links();
                    return;
                }
            };
            *st.name.write().unwrap() = station_row.name.clone();
            st.desired.store(station_row.enabled, Ordering::SeqCst);

            if let Ok(p) = db.get_params(&st.station_id) {
                *st.params.write().unwrap() = p;
            }
            if let Ok(pts) = db.list_points(&st.station_id) {
                let mut table = st.point_table.write().unwrap();
                table.clear();
                for p in pts {
                    let key = (p.point_id, family_of_category(&p.category));
                    table.insert(key, p);
                }
                // 点表配置变更(补配/重导)后,旧「未匹配 IOA」记录不再成立,清空
                // 重新积累,避免横幅残留已配上的 IOA 误导排障。
                st.unmatched.write().unwrap().clear();
            }

            let links = db.list_links(&st.station_id).unwrap_or_default();
            // 配置告警: 多条启用 primary 链路且优先级相同时,主备仲裁语义退化,
            // 现场易误配(牟平曾出现双 primary 同 priority)。
            {
                let mut primaries: Vec<&Link> = links.iter().filter(|l| l.enabled && l.role == "primary").collect();
                primaries.sort_by_key(|l| l.priority);
                for w in primaries.windows(2) {
                    if w[0].priority == w[1].priority {
                        log::warn!(
                            "子站 {} 存在多条 primary 链路且优先级相同({} vs {} priority={}): 主备仲裁语义退化,建议改为 primary/backup",
                            st.station_id, w[0].link_id, w[1].link_id, w[0].priority
                        );
                    }
                }
            }
            // 子站停用时仅注册条目不上线,界面仍可看到全部链路。
            // 集群门控: 非本节点拥有的子站不拉起链路。
            let cluster_allows = st
                .mgr
                .upgrade()
                .and_then(|m| m.cluster.read().unwrap().clone())
                .map(|c| c.owns(&st.station_id))
                .unwrap_or(true);
            let start_enabled = st.desired.load(Ordering::SeqCst) && cluster_allows;
            // C3：DB 读取期间可能被删除；删除后不得再拉起链路/仲裁。
            if st.removed.load(Ordering::SeqCst) {
                st.stop_all_links();
                return;
            }
            st.sync_link_entries(&links, start_enabled);
            // 收尾再查一次：覆盖“检查后、start_link 前被删除”的窗口。
            if st.removed.load(Ordering::SeqCst) {
                st.stop_all_links();
                return;
            }
            st.reevaluate_active();
        });
    }

    /// 对齐链路条目与配置(始终注册条目,界面可见停用/停站链路):
    /// - 配置变化或曾停用 → 停旧运行时,启用且站启用时用新运行时重启;
    /// - 停用链路 → 保留停止态条目并刷新 cfg;
    /// - 配置中已删除的链路 → 移除条目。
    fn sync_link_entries(self: &Arc<Self>, links: &[Link], start_enabled: bool) {
        let mut config_ids: Vec<String> = Vec::new();
        for lc in links {
            config_ids.push(lc.link_id.clone());
            let existing = { self.links.read().unwrap().get(&lc.link_id).cloned() };
            match existing {
                Some(lr) => {
                    let changed = lr.config_fingerprint() != fingerprint(lc);
                    let should_start = lc.enabled && start_enabled;
                    if changed || lr.is_stopped() {
                        self.stop_link(&lc.link_id);
                        if should_start {
                            self.start_link(lc.clone());
                        } else if let Some(lr2) = self.links.read().unwrap().get(&lc.link_id) {
                            *lr2.cfg.write().unwrap() = lc.clone();
                        }
                    } else if !should_start {
                        self.stop_link(&lc.link_id);
                        if let Some(lr2) = self.links.read().unwrap().get(&lc.link_id) {
                            *lr2.cfg.write().unwrap() = lc.clone();
                        }
                    }
                }
                None => {
                    if lc.enabled && start_enabled {
                        self.start_link(lc.clone());
                    } else {
                        // 注册停止态占位条目(不 spawn 督导任务)。
                        let lr = Arc::new(LinkRuntime::new(lc.clone()));
                        self.links.write().unwrap().insert(lc.link_id.clone(), lr);
                    }
                }
            }
        }
        let current: Vec<String> = self.links.read().unwrap().keys().cloned().collect();
        for id in current {
            if !config_ids.contains(&id) {
                self.remove_link(&id);
            }
        }
    }

    fn start_link(self: &Arc<Self>, lc: Link) {
        // C3：已删除站拒绝启动链路（remove_station 置位）。
        if self.removed.load(Ordering::SeqCst) {
            return;
        }
        let lr = Arc::new(LinkRuntime::new(lc));
        {
            let mut links = self.links.write().unwrap();
            links.insert(lr.link_id(), lr.clone());
        }
        let link = lr.clone();
        let st = Arc::downgrade(self);
        spawn_task(link_supervisor(link, st));
        self.ensure_arbiter();
    }

    /// 确保站仲裁任务在跑(活跃链路仲裁 + 周期总召/对时/召唤)。
    fn ensure_arbiter(self: &Arc<Self>) {
        if self.removed.load(Ordering::SeqCst) {
            return;
        }
        {
            let h = self.arbiter_handle.read().unwrap();
            if h.is_some() {
                return;
            }
        }
        let st = self.clone();
        let handle = spawn_task(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut was_active: Option<String> = None;
            let mut last_gi: Option<tokio::time::Instant> = None;
            let mut last_counter: Option<tokio::time::Instant> = None;
            let mut last_clock: Option<tokio::time::Instant> = None;
            let mut last_snapshot: Option<tokio::time::Instant> = None;
            // 首次总召门控:等从站 M_EI_NA_1(初始化结束)或 3s 超时兜底。
            let mut gi_pending_since: Option<tokio::time::Instant> = None;
            loop {
                tokio::select! {
                    _ = st.arbiter_stop.notified() => break,
                    _ = tick.tick() => {
                        st.reevaluate_active();
                        let active = st.active_link.read().unwrap().clone();
                        let active_runtime = active.as_ref().and_then(|id| {
                            st.links.read().unwrap().get(id).cloned()
                        });
                        // 首次获得活跃链路 → 总召(先等 M_EI,3s 超时兜底)。
                        // C5：同一 tick 里“首次/补发 GI”与周期 GI 可能连发两条；
                        // 发送首次 GI 时同步刷新 last_gi，周期分支同一 tick 不再重复。
                        if was_active != active {
                            was_active = active.clone();
                            if let Some(lr) = &active_runtime {
                                if lr.is_initialized().await {
                                    let _ = lr.send_gi().await;
                                    last_gi = Some(tokio::time::Instant::now());
                                    gi_pending_since = None;
                                } else {
                                    gi_pending_since = Some(tokio::time::Instant::now());
                                    // 未初始化时不立即发；抑制周期分支在等待窗口内抢先发 GI。
                                    last_gi = Some(tokio::time::Instant::now());
                                }
                            }
                        }
                        // M_EI 到达或超时 → 补发首次总召。
                        if let (Some(since), Some(lr)) = (gi_pending_since, &active_runtime) {
                            if lr.is_initialized().await
                                || since.elapsed() >= std::time::Duration::from_secs(3)
                            {
                                let _ = lr.send_gi().await;
                                last_gi = Some(tokio::time::Instant::now());
                                gi_pending_since = None;
                            }
                        }
                        // 周期任务(仅活跃链路)。
                        let p = st.params.read().unwrap().clone();
                        if let Some(lr) = &active_runtime {
                            let now = tokio::time::Instant::now();
                            if p.gi_interval > 0 {
                                let due = last_gi.map(|t| now.duration_since(t).as_secs() >= p.gi_interval as u64).unwrap_or(true);
                                if due {
                                    last_gi = Some(now);
                                    let _ = lr.send_gi().await;
                                }
                            }
                            if p.counter_interval > 0 {
                                let due = last_counter.map(|t| now.duration_since(t).as_secs() >= p.counter_interval as u64).unwrap_or(true);
                                if due {
                                    last_counter = Some(now);
                                    let _ = lr.send_counter_read().await;
                                }
                            }
                            if p.clock_sync_interval > 0 {
                                let due = last_clock.map(|t| now.duration_since(t).as_secs() >= p.clock_sync_interval as u64).unwrap_or(true);
                                if due {
                                    last_clock = Some(now);
                                    let _ = lr.send_clock_sync().await;
                                }
                            }
                        }
                        // InfluxDB 周期快照(趋势曲线数据源)。
                        if let Some(mgr) = st.mgr.upgrade() {
                            let icfg = mgr.influx.config();
                            if icfg.enabled && icfg.snapshot_interval_s > 0 {
                                let due = last_snapshot
                                    .map(|t| tokio::time::Instant::now().duration_since(t).as_secs() >= icfg.snapshot_interval_s as u64)
                                    .unwrap_or(true);
                                if due {
                                    last_snapshot = Some(tokio::time::Instant::now());
                                    let now_ms = chrono::Utc::now().timestamp_millis();
                                    let snap: Vec<_> =
                                        st.snapshot.read().unwrap().values().cloned().collect();
                                    for pt in snap {
                                        mgr.influx.push_point(&st.station_id, pt, now_ms);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        *self.arbiter_handle.write().unwrap() = handle;
    }

    /// 停用链路督导任务,但**保留**映射条目(界面仍可见,可重新启用)。
    fn stop_link(&self, link_id: &str) {
        let lr = { self.links.read().unwrap().get(link_id).cloned() };
        if let Some(lr) = lr {
            lr.stop();
        }
        // 若停的是活跃链路,仲裁切到次优链路。
        self.reevaluate_active();
    }

    /// 彻底移除链路条目(仅当链路已从配置中删除)。
    fn remove_link(&self, link_id: &str) {
        let lr = { self.links.write().unwrap().remove(link_id) };
        if let Some(lr) = lr {
            lr.stop();
        }
        self.reevaluate_active();
    }

    fn stop_all_links(&self) {
        // 保留映射条目: 子站停用后界面仍展示各链路(状态=已停止)。
        let lrs: Vec<Arc<LinkRuntime>> =
            self.links.read().unwrap().values().cloned().collect();
        for lr in lrs {
            lr.stop();
        }
        if let Some(h) = self.arbiter_handle.write().unwrap().take() {
            h.abort();
        }
        self.arbiter_stop.notify_waiters();
        // 停站后活跃链路必须清空: 旧实现只发 ActiveLink=None 事件却没改 active_link,
        // all_status/详情仍显示原活跃链路(且 dispatch 仍按旧 id 放行)。
        *self.active_link.write().unwrap() = None;
        if let Some(mgr) = self.mgr.upgrade() {
            mgr.emit(&ScadaEvent::ActiveLink { station_id: self.station_id.clone(), link_id: None });
        }
    }

    /// 活跃链路仲裁。评分优先、同分按 priority、再按 link_id 稳定序。
    /// 只有健康链路(在线/降级)可成为候选;高优先级链路恢复后需稳定
    /// PREEMPT_DELAY_SECS 才抢占当前健康链路。
    fn reevaluate_active(&self) {
        let mgr = self.mgr.upgrade();
        let links = self.links.read().unwrap();
        let current = self.active_link.read().unwrap().clone();

        // 收集候选: (score, priority, link_id) — 仅健康链路。
        let mut candidates: Vec<(u8, i32, String)> = Vec::new();
        for (id, lr) in links.iter() {
            let score = lr.state().score();
            if score < 3 {
                continue; // Connecting/Failed/Stopped 不作为候选
            }
            candidates.push((score, lr.cfg().priority, id.clone()));
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));

        let best = candidates.first().map(|c| c.2.clone());
        let current_score = current
            .as_ref()
            .and_then(|id| links.get(id))
            .map(|lr| lr.state().score())
            .unwrap_or(0);

        let switch = match (&current, &best) {
            (None, Some(b)) => Some(b.clone()),
            (Some(c), Some(b)) if c != b => {
                let best_score = links.get(b).map(|lr| lr.state().score()).unwrap_or(0);
                if best_score > current_score {
                    // 更健康 → 立即切。
                    Some(b.clone())
                } else if best_score == current_score && best_score >= 3 {
                    // 同健康度、优先级更高 → 需要稳定期。
                    let stable = links
                        .get(b)
                        .map(|lr| lr.healthy_for_secs() >= PREEMPT_DELAY_SECS)
                        .unwrap_or(false);
                    if stable { Some(b.clone()) } else { None }
                } else {
                    None
                }
            }
            // 当前链路不再健康且无候选 → 清空活跃。
            (Some(_), None) if current_score < 3 => {
                *self.active_link.write().unwrap() = None;
                if let Some(mgr) = &mgr {
                    mgr.emit(&ScadaEvent::ActiveLink {
                        station_id: self.station_id.clone(),
                        link_id: None,
                    });
                }
                return;
            }
            _ => None,
        };

        if let Some(b) = switch {
            *self.active_link.write().unwrap() = Some(b.clone());
            if let Some(mgr) = &mgr {
                mgr.emit(&ScadaEvent::ActiveLink {
                    station_id: self.station_id.clone(),
                    link_id: Some(b),
                });
            }
        }
    }

    /// 数据分发(仅活跃链路的数据进入快照/SOE)。
    pub fn dispatch(&self, link_id: &str, points: &[(u16, DataPoint)], protocol: &str) {
        let mgr = self.mgr.upgrade();
        let active = self.active_link.read().unwrap().clone();
        if active.as_deref() != Some(link_id) {
            return; // 非活跃链路数据丢弃(健康计数由链路层负责)
        }

        // 同一测点的 NA/TB 两个变体映射到同一 point_id: 让带时标的变体
        // 后处理(覆盖无时标版本),快照/SOE 始终保留时标。
        let mut ordered: Vec<(u16, DataPoint)> = points.to_vec();
        ordered.sort_by_key(|(_, dp)| dp.timestamp.is_some());

        let table = self.point_table.read().unwrap().clone();
        // 本链路配置的公共地址。数据帧的 CA 必须与之一致(CA=0 视为不限),
        // 否则不上快照 —— 旧实现直接忽略 CA(`point_id = dp.ioa`),多点共线
        // (广播/多 CA 从站)时不同公共地址的同号点会互相覆盖(2026-12 审计 A1)。
        let expected_ca = self.links.read().unwrap().get(link_id).map(|l| l.cfg().common_addr);
        let mut snap = self.snapshot.write().unwrap();
        let mut changed: Vec<EngineeredPoint> = Vec::new();
        let mut soe_new: Vec<SoeRecord> = Vec::new();
        let now_ts = chrono::Utc::now().to_rfc3339();

        for (ca, dp) in &ordered {
            if let Some(exp) = expected_ca {
                if exp != 0 && *ca != exp {
                    // CA 不符:记录(可定位点表/配置错位)+ 限流告警,不入快照。
                    let n = self
                        .ca_mismatch_dropped
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        + 1;
                    if n == 1 || n % 100 == 0 {
                        log::warn!(
                            "子站 {} 链路 {}: 收到 CA={} 的数据,与链路配置 CA={} 不符,已丢弃(累计 {}) —— 请核对链路公共地址或点表",
                            self.station_id, link_id, ca, exp, n
                        );
                    }
                    let mut um = self.unmatched.write().unwrap();
                    if um.len() < 10_000 {
                        um.insert((dp.ioa, dp.asdu_type.as_u8()));
                    }
                    continue;
                }
            }
            let point_id = dp.ioa as i32;
            let family = family_of_asdu(dp.asdu_type);
            let key = (point_id, family);
            let Some(pt) = table.get(&key) else {
                // 未匹配点表 → 记录(上限保护),现场可据此秒级定位点表错位。
                let mut um = self.unmatched.write().unwrap();
                if um.len() < 10_000 {
                    um.insert((dp.ioa, dp.asdu_type.as_u8()));
                }
                continue;
            };
            let new = engineer(dp, pt, link_id, protocol);
            let old = snap.get(&key).cloned();

            // SOE 检测: YX/SOE 类点值变化。
            let category = pt.category.as_str();
            let is_soe_type = category == "YX" || category == "SOE";
            if is_soe_type {
                if let Some(o) = &old {
                    if o.value != new.value {
                        let rec = SoeRecord {
                            id: 0,
                            station_id: self.station_id.clone(),
                            ts: new.timestamp.clone().unwrap_or_else(|| now_ts.clone()),
                            point_id,
                            target_name: new.name.clone(),
                            category: pt.category.clone(),
                            old_value: o.value.clone(),
                            new_value: new.value.clone(),
                            quality: new.quality.clone(),
                            source_link: link_id.to_string(),
                            protocol: protocol.to_string(),
                        };
                        soe_new.push(rec);
                    }
                } else {
                    // 首次出现: 记录一次"上送"事件(old = 未知)。
                    let rec = SoeRecord {
                        id: 0,
                        station_id: self.station_id.clone(),
                        ts: new.timestamp.clone().unwrap_or_else(|| now_ts.clone()),
                        point_id,
                        target_name: new.name.clone(),
                        category: pt.category.clone(),
                        old_value: "-".into(),
                        new_value: new.value.clone(),
                        quality: new.quality.clone(),
                        source_link: link_id.to_string(),
                        protocol: protocol.to_string(),
                    };
                    soe_new.push(rec);
                }
            }

            snap.insert(key, new.clone());
            changed.push(new);
        }
        drop(snap);

        // SOE 环形缓冲 + 归档(管理器存在时)。
        {
            let mut ring = self.soe_ring.write().unwrap();
            for rec in &soe_new {
                if ring.len() >= SOE_RING_CAP {
                    ring.pop_front();
                }
                ring.push_back(rec.clone());
                if let Some(mgr) = &mgr {
                    // P1-11: 有界 try_send,满/失败时计数 + 告警,不再静默吞错。
                    match mgr.soe_tx().try_send(rec.clone()) {
                        Ok(()) => {}
                        Err(e) => {
                            mgr.soe_dropped.fetch_add(1, Ordering::SeqCst);
                            if matches!(e, tokio::sync::mpsc::error::TrySendError::Full(_)) {
                                log::warn!("SOE 归档通道积压超限({}),丢弃 1 条(累计 {})",
                                    SOE_ARCHIVE_CHANNEL_CAP, mgr.soe_dropped());
                            } else {
                                log::error!("SOE 归档通道发送失败(归档线程可能已退出): {e}(累计 {})",
                                    mgr.soe_dropped());
                            }
                        }
                    }
                    mgr.influx.push_soe(
                        &self.station_id,
                        rec.clone(),
                        crate::scada_influx::rfc3339_to_ms(&rec.ts),
                    );
                    mgr.emit(&ScadaEvent::Soe { station_id: self.station_id.clone(), record: rec.clone() });
                }
            }
        }

        // InfluxDB 时序写入(变位)。
        if let Some(mgr) = &mgr {
            let now_ms = chrono::Utc::now().timestamp_millis();
            for p in &changed {
                let ts_ms = p
                    .timestamp
                    .as_deref()
                    .map(crate::scada_influx::rfc3339_to_ms)
                    .filter(|&t| t > 0)
                    .unwrap_or(now_ms);
                mgr.influx.push_point(&self.station_id, p.clone(), ts_ms);
            }
        }

        // MQTT 北向输出(变位,与 InfluxSink 平行 push)。
        if let Some(mgr) = &mgr {
            for p in &changed {
                mgr.mqtt.push_point(&self.station_id, p);
            }
        }

        if !changed.is_empty() {
            if let Some(mgr) = &mgr {
                mgr.emit(&ScadaEvent::Data { station_id: self.station_id.clone(), points: changed });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 链路运行时
// ---------------------------------------------------------------------------

/// 最小协议驱动抽象: 屏蔽具体协议(104/Modbus/IEC102)差异,
/// LinkRuntime 命令层与 supervisor 只面向本 trait 操作。
/// 方法返回 boxed future 以保持 dyn 兼容(可装箱成 Box<dyn ProtocolMaster>)。
pub trait ProtocolMaster: Send + Sync {
    fn state(&self) -> MasterState;
    fn subscribe_state(&self) -> watch::Receiver<MasterState>;
    fn is_initialized(&self) -> bool;
    /// 实时数据槽(增量拉取用)。
    fn received_data(&self) -> &SharedReceivedData;
    fn connect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
    fn disconnect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
    /// 总召(GI)。
    fn refresh_all(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
    /// 累计量召唤。
    fn refresh_counters(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
    /// 时钟同步。
    fn sync_clock(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
    /// 遥控命令(仅执行/仅选择/步调/设点/位串)。
    fn send_control(
        &self,
        kind: String,
        ioa: u32,
        value: f64,
        select: bool,
        qu: u8,
        ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>>;
}

/// 为 104 主连接实现协议驱动: 全部委托现有 104 逻辑,零行为变化。
impl ProtocolMaster for MasterConnection {
    fn state(&self) -> MasterState {
        self.state()
    }

    fn subscribe_state(&self) -> watch::Receiver<MasterState> {
        self.subscribe_state()
    }

    fn is_initialized(&self) -> bool {
        self.is_initialized()
    }

    fn received_data(&self) -> &SharedReceivedData {
        &self.received_data
    }

    fn connect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { MasterConnection::connect(self).await })
    }

    fn disconnect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { MasterConnection::disconnect(self).await })
    }

    fn refresh_all(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { self.send_interrogation(ca).await })
    }

    fn refresh_counters(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { self.send_counter_read(ca).await })
    }

    fn sync_clock(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { self.send_clock_sync(ca).await })
    }

    fn send_control(
        &self,
        kind: String,
        ioa: u32,
        value: f64,
        select: bool,
        qu: u8,
        ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move {
            match kind.as_str() {
                "single" => self.send_single_command(ioa, value != 0.0, select, ca, qu, 6).await,
                "double" => self.send_double_command(ioa, value as u8, select, ca, qu, 6).await,
                "step" => self.send_step_command(ioa, value as u8, select, ca, qu, 6).await,
                "setpoint_float" => self.send_setpoint_float(ioa, value as f32, select, ca, qu, 6).await,
                "bitstring" => self.send_bitstring_command(ioa, value as u32, ca, 6).await,
                _ => Err(MasterError::SendError(format!("未知命令类型: {kind}"))),
            }
        })
    }
}

pub struct LinkRuntime {
    cfg: RwLock<Link>,
    /// 连接句柄槽: supervisor 连接期间放这里,命令层取 &self 发送。
    /// 槽内为协议 trait 对象,后续 Modbus/IEC102 只需新增实现并按 protocol 构造。
    conn: Arc<tokio::sync::Mutex<Option<Box<dyn ProtocolMaster + Send>>>>,
    state_tx: watch::Sender<LinkState>,
    detail: RwLock<String>,
    stats: RwLock<LinkStats>,
    stop_flag: AtomicBool,
    stop_notify: tokio::sync::Notify,
    healthy_since: RwLock<Option<tokio::time::Instant>>,
    pub log: Arc<LogCollector>,
    /// 数据增量水位。每次(重)连接后归零 —— 新连接的 received_data 是全新序列,
    /// 沿用旧水位会导致新数据在序列号追上前被误判为「无数据」而长期不消费。
    last_seq: AtomicU64,
    /// 最近一次收到数据的时刻(用于精确计算 last_data_secs_ago,按秒而非轮询 tick)。
    last_data_at: RwLock<Option<std::time::Instant>>,
    /// 最近一次连接成功的时刻。数据陈旧判定基准: 有数据→最近数据时刻;
    /// 从未收到数据→连接时刻(避免「连接正常但子站无上送」永不被发现)。
    connected_at: RwLock<Option<std::time::Instant>>,
    /// 当前连接的 received_data 句柄(Arc 克隆)。数据拉取走它而**不拿 conn 锁** ——
    /// 旧实现数据 tick 用 conn.try_lock(), 一旦此刻有命令/对时持有 conn, 整个 500ms
    /// tick 就被跳过(A3)。句柄随连接建立/拆除同步置位/清空。
    data_handle: RwLock<Option<iec104sim_core::master::SharedReceivedData>>,
}

/// 任务投递抽象: 生产环境(同步命令线程)走 Tauri 全局运行时;
/// 测试环境(#[tokio::test])走当前 tokio 上下文。
/// tokio 上下文存在时返回 JoinHandle(供仲裁任务 abort)。
///
/// P1-10: 后台任务 panic 必须可见。JoinHandle 常被调用方丢弃,panic 的
/// JoinError 无人观测 → 任务静默死亡但链路状态仍显示在线。这里把 future
/// 包一层 catch_unwind,panic 时落 `log::error!`(含消息与调用点)再终止。
pub fn spawn_task<F>(fut: F) -> Option<tokio::task::JoinHandle<()>>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let guarded = std::panic::AssertUnwindSafe(fut)
        .catch_unwind()
        .map(|res| {
            if let Err(payload) = res {
                let msg = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(|s| s.as_str()))
                    .unwrap_or("(非字符串 panic payload)");
                log::error!("后台任务 panic(已被捕获,任务终止): {msg}");
            }
        });
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        Some(handle.spawn(guarded))
    } else {
        tauri::async_runtime::spawn(guarded);
        None
    }
}

fn fingerprint(l: &Link) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    l.link_id.hash(&mut h);
    l.name.hash(&mut h);
    l.ip.hash(&mut h);
    l.port.hash(&mut h);
    l.common_addr.hash(&mut h);
    l.role.hash(&mut h);
    l.priority.hash(&mut h);
    l.use_tls.hash(&mut h);
    l.ca_file.hash(&mut h);
    l.cert_file.hash(&mut h);
    l.key_file.hash(&mut h);
    l.accept_invalid_certs.hash(&mut h);
    l.tls_version.hash(&mut h);
    l.protocol.hash(&mut h);
    h.finish()
}

impl LinkRuntime {
    fn new(cfg: Link) -> Self {
        let (state_tx, _) = watch::channel(LinkState::Stopped);
        let log = Arc::new(LogCollector::new());
        log.set_enabled(true);
        Self {
            cfg: RwLock::new(cfg),
            conn: Arc::new(tokio::sync::Mutex::new(None)),
            state_tx,
            detail: RwLock::new(String::new()),
            stats: RwLock::new(LinkStats { rx_points: 0, reconnects: 0, last_data_secs_ago: None }),
            stop_flag: AtomicBool::new(false),
            stop_notify: tokio::sync::Notify::new(),
            healthy_since: RwLock::new(None),
            log,
            last_seq: AtomicU64::new(0),
            last_data_at: RwLock::new(None),
            connected_at: RwLock::new(None),
            data_handle: RwLock::new(None),
        }
    }

    pub fn link_id(&self) -> String {
        self.cfg.read().unwrap().link_id.clone()
    }

    pub fn cfg(&self) -> Link {
        self.cfg.read().unwrap().clone()
    }

    fn config_fingerprint(&self) -> u64 {
        fingerprint(&self.cfg.read().unwrap())
    }

    pub fn state(&self) -> LinkState {
        *self.state_tx.borrow()
    }

    pub fn stats(&self) -> LinkStats {
        let mut s = self.stats.read().unwrap().clone();
        s.last_data_secs_ago = self
            .last_data_at
            .read()
            .unwrap()
            .map(|t| t.elapsed().as_secs());
        s
    }

    pub fn detail(&self) -> String {
        self.detail.read().unwrap().clone()
    }

    /// 督导任务已退出(被停用或自然结束)。停用后的条目保留在站映射中,
    /// 重新启用时由 reconcile 用新运行时替换。
    pub fn is_stopped(&self) -> bool {
        self.stop_flag.load(Ordering::SeqCst) || self.state() == LinkState::Stopped
    }

    pub fn healthy_for_secs(&self) -> u64 {
        match *self.healthy_since.read().unwrap() {
            Some(t) => t.elapsed().as_secs(),
            None => 0,
        }
    }

    fn set_state(&self, s: LinkState, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut d = self.detail.write().unwrap();
            *d = detail;
        }
        // healthy_since 维护
        let healthy = s.score() >= 3;
        let mut hs = self.healthy_since.write().unwrap();
        match (healthy, *hs) {
            (true, None) => *hs = Some(tokio::time::Instant::now()),
            (false, _) => *hs = None,
            _ => {}
        }
        self.state_tx.send_replace(s);
    }

    fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.stop_notify.notify_waiters();
    }

    async fn stopped_signal(&self) {
        let notified = self.stop_notify.notified();
        tokio::pin!(notified);
        if self.stop_flag.load(Ordering::SeqCst) {
            return;
        }
        notified.await;
    }

    /// 供命令层: 对在线连接执行异步发送操作。
    pub async fn with_conn<F, T>(&self, f: F) -> Result<T, String>
    where
        F: for<'a> FnOnce(
            &'a (dyn ProtocolMaster + Send),
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, String>> + Send + 'a>,
        >,
    {
        // 用 lock().await 而非 try_lock: conn 只在建连/拆连时被长时间持有(命令本身都是
        // &self, 毫秒级), 短暂争用时等待比直接报"链路连接正在切换中"更好。
        let guard = self.conn.lock().await;
        let conn = guard.as_deref().ok_or("链路未连接")?;
        f(conn).await
    }

    /// 对端是否已发送 M_EI_NA_1(初始化结束)。未连接时返回 false。
    pub async fn is_initialized(&self) -> bool {
        let guard = self.conn.lock().await;
        guard.as_deref().map(|c| c.is_initialized()).unwrap_or(false)
    }

    /// 发送总召(活跃链路)。
    pub async fn send_gi(&self) -> Result<(), String> {
        let ca = self.cfg().common_addr;
        self.with_conn(|c| Box::pin(async move { c.refresh_all(ca).await.map_err(|e| e.to_string()) })).await
    }

    /// 发送时钟同步(活跃链路)。
    pub async fn send_clock_sync(&self) -> Result<(), String> {
        let ca = self.cfg().common_addr;
        self.with_conn(|c| Box::pin(async move { c.sync_clock(ca).await.map_err(|e| e.to_string()) })).await
    }

    /// 发送电度召唤(活跃链路)。
    pub async fn send_counter_read(&self) -> Result<(), String> {
        let ca = self.cfg().common_addr;
        self.with_conn(|c| Box::pin(async move { c.refresh_counters(ca).await.map_err(|e| e.to_string()) })).await
    }

    /// 发送遥控命令(活跃链路)。
    pub async fn send_control(
        &self,
        kind: &str,
        ioa: u32,
        value: f64,
        select: bool,
        qu: u8,
    ) -> Result<(), String> {
        let ca = self.cfg().common_addr;
        let kind = kind.to_string();
        self.with_conn(move |c| {
            Box::pin(async move {
                c.send_control(kind, ioa, value, select, qu, ca)
                    .await
                    .map_err(|e| e.to_string())
            })
        })
        .await
    }
}

/// 从链路配置 + 站参数构建 MasterConfig。
/// `ip` 字段是否像串口设备路径(Linux /dev/…、Windows COMx)而不是网络地址。
fn is_serial_device_path(ip: &str) -> bool {
    let s = ip.trim();
    if s.is_empty() {
        return false;
    }
    s.starts_with("/dev/")
        || s.starts_with("\\\\.\\") // Windows \\.\COMx
        || s.to_ascii_uppercase().starts_with("COM")
        || s.starts_with("tty")
}

fn build_master_config(l: &Link, p: &StationParams) -> MasterConfig {
    let layout = AsduLayout {
        ca_len: p.asdu_addr_len as u8,
        cot_len: p.cot_len as u8,
        ioa_len: p.ioa_len as u8,
        normalized_divisor: match p.norm_divisor {
            32767 => 32767,
            _ => 32768,
        },
    };
    let layout = if layout.validate().is_ok() {
        layout
    } else {
        log::warn!("子站 {} 的地址布局非法({:?}),回退默认 2/2/3", l.station_id, layout);
        AsduLayout::default()
    };
    let mut config = MasterConfig {
        target_address: l.ip.clone(),
        port: l.port,
        common_address: l.common_addr,
        timeout_ms: 3000,
        tls: TlsConfig {
            enabled: l.use_tls,
            ca_file: l.ca_file.clone(),
            cert_file: l.cert_file.clone(),
            key_file: l.key_file.clone(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: l.accept_invalid_certs,
            accept_invalid_hostnames: l.accept_invalid_hostnames,
            version: match l.tls_version.as_str() {
                "tls12_only" => TlsVersionPolicy::Tls12Only,
                "tls13_only" => TlsVersionPolicy::Tls13Only,
                _ => TlsVersionPolicy::Auto,
            },
        },
        t0: p.t0 as u32,
        t1: p.t1 as u32,
        t2: p.t2 as u32,
        t3: p.t3 as u32,
        k: p.k as u16,
        w: p.w as u16,
        default_qoi: 20,
        default_qcc: 5,
        // 自动轮询由站仲裁在活跃链路上统一驱动,连接内轮询关闭,
        // 避免主备多条链路同时总召淹没 RTU。
        interrogate_period_s: 0,
        counter_interrogate_period_s: 0,
        broadcast_address: 0xFFFF,
        layout,
        gi_with_ioa: p.gi_ioa != 0,
        // STARTDT 兼容（站点参数 startdt_compat）：0=标准（等待 CON，最长 t1）；
        // 1=兼容不响应 STARTDT 的非标 RTU（跳过 CON 等待，仍发送 STARTDT ACT）。
        require_startdt_con: p.startdt_compat == 0,
    };
    // 强制 IEC104 时序不变量 (t2<t1<t3, w≤⌊2k/3⌋)。
    config.normalize_timing();
    config
}

/// 链路督导任务: 连接 → 督导 → 掉线重连(T0 退避),直到被 stop。
async fn link_supervisor(link: Arc<LinkRuntime>, station: Weak<StationRuntime>) {
    loop {
        if link.stop_flag.load(Ordering::SeqCst) {
            break;
        }

        // ---- 构建 + 连接 ----
        let cfg = link.cfg().clone();
        let station_id = cfg.station_id.clone();
        let params = match station.upgrade() {
            Some(st) => st.params.read().unwrap().clone(),
            None => break,
        };
        // 数据陈旧判定: max(3×t3, 15s)。
        let degrade_timeout = std::time::Duration::from_secs((3 * params.t3.max(1)) as u64).max(std::time::Duration::from_secs(15));

        link.set_state(LinkState::Connecting, "连接中");
        emit_link_state(&link, &station, &station_id);

        // 按协议构造驱动: iec104 / modbus_tcp / modbus_udp / modbus_rtu。
        let mut conn: Box<dyn ProtocolMaster + Send> = match cfg.protocol.as_str() {
            "iec104" => {
                let config = build_master_config(&cfg, &params);
                let c = MasterConnection::new(config);
                c.set_configured_cas(vec![cfg.common_addr]);
                let c = c.with_log_collector(link.log.clone());
                Box::new(c)
            }
            "modbus_tcp" | "modbus_udp" | "modbus_rtu" => {
                // 站的点表快照(Modbus 点表)。
                let points: Vec<Point> = match station.upgrade() {
                    Some(st) => st.point_table.read().unwrap().values().cloned().collect(),
                    None => break,
                };
                let transport = if cfg.protocol == "modbus_rtu" {
                    crate::modbus::master::TransportConfig::Rtu {
                        path: cfg.ip.clone(),
                        baud_rate: cfg.modbus_baud as u32,
                        data_bits: cfg.modbus_data_bits as u8,
                        stop_bits: cfg.modbus_stop_bits as u8,
                        parity: cfg.modbus_parity.clone(),
                    }
                } else {
                    let addr = match format!("{}:{}", cfg.ip, cfg.port).parse::<std::net::SocketAddr>() {
                        Ok(a) => a,
                        Err(e) => {
                            link.set_state(LinkState::Failed, format!("地址解析失败: {e}"));
                            emit_link_state(&link, &station, &station_id);
                            link.stop_flag.store(true, Ordering::SeqCst);
                            break;
                        }
                    };
                    if cfg.protocol == "modbus_udp" {
                        crate::modbus::master::TransportConfig::Udp { addr }
                    } else {
                        crate::modbus::master::TransportConfig::Tcp { addr }
                    }
                };
                let m = crate::modbus::master::ModbusMaster::new(
                    crate::modbus::master::ModbusConfig {
                        transport,
                        slave_id: cfg.modbus_slave_id as u8,
                        poll_interval: std::time::Duration::from_secs(1),
                        ca: cfg.common_addr,
                        points,
                    },
                );
                Box::new(m)
            }
            "iec102_ft12" => {
                // 标准 IEC 60870-5-102(FT1.2 链路 + 标准 ASDU)。`ip` 形如设备路径
                // (/dev/… 或 COMx) → 串口(RS-485);否则按 host:port 走 FT1.2 over TCP。
                // 串口参数复用 links 表的串口列(modbus_baud/data_bits/stop_bits/parity)。
                let is_serial = is_serial_device_path(&cfg.ip);
                let target = if is_serial {
                    crate::iec102::Ft12Target::Serial {
                        path: cfg.ip.clone(),
                        baud: cfg.modbus_baud.max(300) as u32,
                        data_bits: cfg.modbus_data_bits.clamp(5, 8) as u8,
                        stop_bits: if cfg.modbus_stop_bits == 2 { 2 } else { 1 },
                        parity: cfg.modbus_parity.clone(),
                    }
                } else {
                    crate::iec102::Ft12Target::Tcp { host: cfg.ip.clone(), port: cfg.port }
                };
                // 链路地址:现场电表的 FT1.2 链路地址通常等于表地址(取 common_addr);
                // 宽度默认自动(能放进 1 字节就用 1, 否则 2), 可用 iec102_link_addr_size 覆盖。
                let link_address = cfg.common_addr;
                let link_addr_size = match params.iec102_link_addr_size {
                    1 => 1u8,
                    2 => 2u8,
                    _ => if link_address <= 0xFF { 1 } else { 2 },
                };
                let m = crate::iec102::Iec102Ft12Master::new(crate::iec102::Iec102Ft12Config {
                    target,
                    link_address,
                    link_addr_size,
                    common_address: cfg.common_addr,
                    common_addr_size: 2,
                    // 记录地址/读命令类型来自站点参数(默认 1=结算周期起 / 104=最老周期)。
                    record: params.iec102_record.clamp(0, 255) as u8,
                    read_type: match params.iec102_read_type { 108 | 112 | 116 => params.iec102_read_type as u8, _ => 104u8 },
                    range_first: 0,
                    range_last: 0,
                    poll_interval: std::time::Duration::from_secs(1),
                    timeout: std::time::Duration::from_secs(params.t1.max(1) as u64),
                    max_retries: 3,
                    max_frames: 32,
                    dfc_backoff: std::time::Duration::from_millis(500),
                });
                Box::new(m)
            }
            "iec102" => {
                // 「102 ASDU 套 104 APCI」历史方言(非标准链路层),保留给既有部署;
                // 对接真实电表请用 iec102_ft12。
                let m = crate::iec102::Iec102Master::new(crate::iec102::Iec102Config {
                    target_address: cfg.ip.clone(),
                    port: cfg.port,
                    common_address: cfg.common_addr,
                    t0: params.t0.max(1) as u32,
                    t1: params.t1.max(1) as u32,
                    t2: params.t2.max(1) as u32,
                    t3: params.t3.max(1) as u32,
                    k: params.k.max(1) as u16,
                    w: params.w.max(1) as u16,
                });
                Box::new(m)
            }
            "opcua" => {
                // OPC UA 南向采集(步骤1): 端点 URL = opc.tcp://{ip}:{port},匿名认证,
                // nodeId 用数值与点表 point_id 对应(NodeId::new(2, point_id))。
                let points: Vec<Point> = match station.upgrade() {
                    Some(st) => st.point_table.read().unwrap().values().cloned().collect(),
                    None => break,
                };
                // 安全策略: 沿用链路的 TLS 开关 —— use_tls=true 时用
                // Basic256Sha256 + SignAndEncrypt(OPC UA 侧唯一常用的加密组合),
                // PKI 目录取 ca_file 所在目录(留空则报错, 见 establish_session);
                // use_tls=false 保持 None/None 明文(与历史行为一致)。
                let (security_policy, security_mode, pki_dir) = if cfg.use_tls {
                    let dir = std::path::Path::new(cfg.ca_file.trim())
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .filter(|p| !p.is_empty());
                    ("Basic256Sha256".to_string(), "SignAndEncrypt".to_string(), dir)
                } else {
                    ("None".to_string(), "None".to_string(), None)
                };
                if cfg.use_tls {
                    log::info!(
                        "子站 {} 链路 {}: OPC UA 使用 {}/{} , PKI 目录 {:?}",
                        cfg.station_id, cfg.link_id, security_policy, security_mode, pki_dir
                    );
                }
                let m = crate::opcua::OpcUaMaster::new(crate::opcua::OpcUaConfig {
                    endpoint_url: format!("opc.tcp://{}:{}/", cfg.ip, cfg.port),
                    username: None,
                    password: None,
                    poll_interval: std::time::Duration::from_secs(1),
                    connect_timeout: std::time::Duration::from_secs(30),
                    ca: cfg.common_addr,
                    points,
                    security_policy,
                    security_mode,
                    pki_dir,
                    trust_server_certs: cfg.accept_invalid_certs,
                });
                Box::new(m)
            }
            other => {
                link.set_state(LinkState::Failed, format!("协议暂不支持: {other}"));
                emit_link_state(&link, &station, &station_id);
                link.stop_flag.store(true, Ordering::SeqCst);
                break;
            }
        };
        let mut state_rx = conn.subscribe_state();

        // C4：连接阶段也响应 stop/停用（旧实现 connect().await 期间无视 stopped_signal，
        // t0=30 时停链路要等半分钟）；connect 内部已改异步 TCP + TLS 握手 spawn_blocking。
        let connect_result = tokio::select! {
            r = conn.connect() => Some(r),
            _ = link.stopped_signal() => None,
        };
        let connect_result = match connect_result {
            Some(r) => r,
            None => break,
        };
        match connect_result {
            Ok(()) => {}
            Err(e) => {
                link.set_state(LinkState::Failed, format!("连接失败: {e}"));
                emit_link_state(&link, &station, &station_id);
                let t0 = params.t0.max(1) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(t0)) => {}
                    _ = link.stopped_signal() => break,
                }
                continue;
            }
        }

        {
            // 先克隆 received_data 句柄(Arc), 数据拉取直接读它, 不再和命令抢 conn 锁。
            let handle = conn.received_data().clone();
            *link.conn.lock().await = Some(conn);
            *link.data_handle.write().unwrap() = Some(handle);
        }
        // 新连接 = 全新的 received_data 序列,数据增量水位必须归零,否则新数据
        // 在序列号追上前会被误判为「无数据」→ 长期不消费 → 误报 Degraded。
        link.last_seq.store(0, Ordering::SeqCst);
        *link.connected_at.write().unwrap() = Some(std::time::Instant::now());
        // 新连接起点即陈旧判定基准: 从未收到数据时按连接时刻起算超时。
        *link.last_data_at.write().unwrap() = None;
        {
            let mut st = link.stats.write().unwrap();
            st.reconnects += 1;
        }
        link.set_state(LinkState::Online, "在线");
        emit_link_state(&link, &station, &station_id);
        if let Some(st) = station.upgrade() {
            st.reevaluate_active();
        }

        // ---- 督导循环 ----
        let mut data_tick = tokio::time::interval(std::time::Duration::from_millis(DATA_POLL_MS));
        data_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut degraded = false;

        'supervise: loop {
            tokio::select! {
                _ = link.stopped_signal() => {
                    break 'supervise;
                }
                res = state_rx.changed() => {
                    if res.is_err() {
                        break 'supervise;
                    }
                    let s = *state_rx.borrow_and_update();
                    if matches!(s, MasterState::Disconnected | MasterState::Error) {
                        link.set_state(LinkState::Failed, "链路断开");
                        emit_link_state(&link, &station, &station_id);
                        break 'supervise;
                    }
                }
                _ = data_tick.tick() => {
                    // 增量拉取数据。直接用 connected 时缓存的 received_data 句柄,
                    // 不拿 conn 锁 —— 命令/对时持有 conn 时也不会再跳过整个 tick(A3)。
                    let mut got = Vec::new();
                    let handle = link.data_handle.read().unwrap().clone();
                    if let Some(h) = handle {
                        let rd = h.read().await;
                        let last = link.last_seq.load(Ordering::SeqCst);
                        if rd.current_seq() > last {
                            got = rd.changed_since(last)
                                .into_iter()
                                .map(|(ca, p)| (ca, p.clone()))
                                .collect();
                            link.last_seq.store(rd.current_seq(), Ordering::SeqCst);
                        }
                    }
                    if !got.is_empty() {
                        link.stats.write().unwrap().rx_points += got.len() as u64;
                        *link.last_data_at.write().unwrap() = Some(std::time::Instant::now());
                        if let Some(st) = station.upgrade() {
                            st.dispatch(&cfg.link_id, &got, &cfg.protocol);
                        }
                    }

                    // 数据陈旧判定: 按真实流逝秒数(此前用 500ms 轮询 tick 计数,
                    // 导致阈值提前一半触发)。基准取「最近数据时刻」,从未收到数据
                    // 则回退到「连接时刻」—— 连接成功但子站无任何上送同样应提示。
                    // 数据陈旧仅作健康指标,链路层是否断开由 state_rx(TCP/TESTFR)决定。
                    let last_data = link.last_data_at.read().unwrap().as_ref().copied();
                    let connected = link.connected_at.read().unwrap().as_ref().copied();
                    let stale = last_data
                        .or(connected)
                        .map(|t| t.elapsed() >= degrade_timeout)
                        .unwrap_or(false);
                    if stale && !degraded {
                        degraded = true;
                        link.set_state(LinkState::Degraded, "长时间无数据(心跳异常)");
                        emit_link_state(&link, &station, &station_id);
                        if let Some(st) = station.upgrade() { st.reevaluate_active(); }
                    } else if !stale && degraded {
                        degraded = false;
                        link.set_state(LinkState::Online, "在线");
                        emit_link_state(&link, &station, &station_id);
                        if let Some(st) = station.upgrade() { st.reevaluate_active(); }
                    }
                }
            }
        }

        // ---- 拆链 ----
        if let Some(mut c) = link.conn.lock().await.take() {
            let _ = c.disconnect().await;
        }
        *link.data_handle.write().unwrap() = None;
        *link.connected_at.write().unwrap() = None;
        *link.last_data_at.write().unwrap() = None;
        if link.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        // 重连退避: t0。
        let t0 = params.t0.max(1) as u64;
        link.set_state(LinkState::Failed, format!("等待 {}s 后重连", t0));
        emit_link_state(&link, &station, &station_id);
        if let Some(st) = station.upgrade() { st.reevaluate_active(); }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(t0)) => {}
            _ = link.stopped_signal() => break,
        }
    }

    // ---- 退出清理 ----
    if let Some(mut c) = link.conn.lock().await.take() {
        let _ = c.disconnect().await;
    }
    *link.connected_at.write().unwrap() = None;
    *link.last_data_at.write().unwrap() = None;
    link.set_state(LinkState::Stopped, "已停止");
    emit_link_state(&link, &station, &link.cfg().station_id.clone());
    if let Some(st) = station.upgrade() {
        st.reevaluate_active();
    }
}

fn emit_link_state(link: &Arc<LinkRuntime>, station: &Weak<StationRuntime>, station_id: &str) {
    if let Some(st) = station.upgrade() {
        if let Some(mgr) = st.mgr.upgrade() {
            mgr.emit(&ScadaEvent::LinkState {
                station_id: station_id.to_string(),
                link_id: link.link_id(),
                state: link.state().as_str().to_string(),
                detail: link.detail(),
                stats: link.stats(),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 工程变换
// ---------------------------------------------------------------------------

fn raw_value(dp: &DataPoint) -> (f64, String) {
    match &dp.value {
        DataPointValue::SinglePoint { value } => (*value as u8 as f64, if *value { "1".into() } else { "0".into() }),
        DataPointValue::DoublePoint { value } => (*value as f64, value.to_string()),
        DataPointValue::StepPosition { value, .. } => (*value as f64, value.to_string()),
        DataPointValue::Bitstring { value } => (*value as f64, format!("0x{value:08X}")),
        DataPointValue::Normalized { value } => (*value as f64, format!("{value:.4}")),
        DataPointValue::Scaled { value } => (*value as f64, value.to_string()),
        DataPointValue::ShortFloat { value } => (*value as f64, format!("{value:.3}")),
        DataPointValue::IntegratedTotal { value, .. } => (*value as f64, value.to_string()),
    }
}

fn quality_flags(dp: &DataPoint) -> (String, bool) {
    let q = &dp.quality;
    let mut flags = Vec::new();
    if q.ov { flags.push("OV"); }
    if q.bl { flags.push("BL"); }
    if q.sb { flags.push("SB"); }
    if q.nt { flags.push("NT"); }
    if q.iv { flags.push("IV"); }
    // COT test 位(bit7):测试模式数据显式标记,第三方可据此隔离。
    if dp.test { flags.push("TEST"); }
    if flags.is_empty() {
        ("OK".into(), false)
    } else {
        (flags.join(","), true)
    }
}

/// 已配置但尚未收到任何数据的测点的占位展示(区分「点没配」与「子站没上送」)。
fn placeholder_point(pt: &Point) -> EngineeredPoint {
    EngineeredPoint {
        point_id: pt.point_id,
        name: pt.target_name.clone(),
        category: pt.category.clone(),
        asdu_type_id: pt.asdu_type_id as u8,
        value: "--".into(),
        value_num: 0.0,
        raw: "--".into(),
        unit: pt.unit.clone(),
        quality: "未上送".into(),
        quality_bad: false,
        timestamp: None,
        link_id: String::new(),
        protocol: String::new(),
        transient: None,
        counter_carry: None,
        counter_sequence: None,
        counter_adjusted: None,
    }
}

fn engineer(dp: &DataPoint, pt: &Point, link_id: &str, protocol: &str) -> EngineeredPoint {
    let (mut v, raw) = raw_value(dp);
    if pt.invert && matches!(dp.value, DataPointValue::SinglePoint { .. }) {
        v = if v > 0.0 { 0.0 } else { 1.0 };
    }
    if let Some(s) = pt.scale {
        v *= s;
    }
    if let Some(o) = pt.offset {
        v += o;
    }
    let (quality, quality_bad) = quality_flags(dp);
    let ts = dp.timestamp.map(|t| t.to_rfc3339());
    // 协议保真度元数据:步位 transient、累计量 BCR 三标志。
    let (transient, counter_carry, counter_sequence, counter_adjusted) = match &dp.value {
        DataPointValue::StepPosition { transient, .. } => (Some(*transient), None, None, None),
        DataPointValue::IntegratedTotal { carry, sequence, adjusted, .. } => {
            (None, Some(*carry), Some(*sequence), Some(*adjusted))
        }
        _ => (None, None, None, None),
    };
    // 值格式化: 浮点保留 3 位有效小数,整数不带小数。
    let value = if (v - v.round()).abs() < 1e-9 {
        format!("{}", v as i64)
    } else {
        format!("{v:.3}")
    };
    EngineeredPoint {
        point_id: pt.point_id,
        name: pt.target_name.clone(),
        category: pt.category.clone(),
        asdu_type_id: dp.asdu_type.as_u8(),
        value,
        value_num: v,
        raw,
        unit: pt.unit.clone(),
        quality,
        quality_bad,
        timestamp: ts,
        link_id: link_id.to_string(),
        protocol: protocol.to_string(),
        transient,
        counter_carry,
        counter_sequence,
        counter_adjusted,
    }
}

impl StationParams {
    fn default_for(station_id: &str) -> Self {
        Self {
            station_id: station_id.to_string(),
            asdu_addr_len: 2,
            cot_len: 2,
            ioa_len: 3,
            t0: 30,
            t1: 15,
            t2: 10,
            t3: 20,
            k: 12,
            w: 8,
            gi_ioa: 1,
            gi_interval: 0,
            counter_interval: 0,
            clock_sync_interval: 0,
            norm_divisor: 32768,
            iec102_record: 1,
            iec102_link_addr_size: 0,
            iec102_read_type: 104,
            startdt_compat: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// 查询命令辅助
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatusDto {
    pub link_id: String,
    pub name: String,
    pub role: String,
    pub priority: i32,
    pub enabled: bool,
    pub state: String,
    pub detail: String,
    pub stats: LinkStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationStatusDto {
    pub station_id: String,
    pub name: String,
    pub enabled: bool,
    pub active_link: Option<String>,
    pub links: Vec<LinkStatusDto>,
    /// 有实时数据的点数(快照大小)。
    pub point_count: usize,
    /// 配置的测点数(点表条数)。区别于 point_count。
    #[serde(default)]
    pub configured_point_count: usize,
    /// 集群模式下该子站由哪个节点采集。
    #[serde(default)]
    pub owner_node: Option<String>,
}

impl RuntimeManager {
    /// 全站状态摘要(Dashboard 用)。
    pub fn all_status(&self) -> Vec<StationStatusDto> {
        let mut out = Vec::new();
        let stations = self.stations.read().unwrap();
        for (sid, st) in stations.iter() {
            let links_map = st.links.read().unwrap();
            let mut links: Vec<LinkStatusDto> = Vec::new();
            for (lid, lr) in links_map.iter() {
                let cfg = lr.cfg();
                links.push(LinkStatusDto {
                    link_id: lid.clone(),
                    name: cfg.name.clone(),
                    role: cfg.role.clone(),
                    priority: cfg.priority,
                    enabled: cfg.enabled,
                    state: lr.state().as_str().to_string(),
                    detail: lr.detail(),
                    stats: lr.stats(),
                });
            }
            links.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.link_id.cmp(&b.link_id)));
            let owner = self
                .cluster
                .read()
                .unwrap()
                .as_ref()
                .filter(|c| c.config().enabled)
                .map(|c| c.config().node_id.clone());
            out.push(StationStatusDto {
                station_id: sid.clone(),
                name: st.name.read().unwrap().clone(),
                enabled: st.desired.load(Ordering::SeqCst),
                active_link: st.active_link.read().unwrap().clone(),
                links,
                point_count: st.snapshot.read().unwrap().len(),
                configured_point_count: st.point_table.read().unwrap().len(),
                owner_node: owner,
            });
        }
        out.sort_by(|a, b| a.station_id.cmp(&b.station_id));
        out
    }

    /// 单站详情(实时数据 + 链路状态 + SOE 环形缓冲)。
    pub fn station_detail(
        &self,
        station_id: &str,
    ) -> Result<StationDetailDto, String> {
        let st = {
            let stations = self.stations.read().unwrap();
            stations
                .get(station_id)
                .cloned()
                .ok_or_else(|| format!("子站 {station_id} 未在运行"))?
        };
        // 合并点表全量: 有实时值的用快照,否则填「未上送」占位,前端可区分
        // 「点没配」与「子站没上送」。
        let snap = st.snapshot.read().unwrap();
        let table = st.point_table.read().unwrap();
        let mut points: Vec<EngineeredPoint> = table
            .iter()
            .map(|(key, pt)| {
                snap.get(key)
                    .cloned()
                    .unwrap_or_else(|| placeholder_point(pt))
            })
            .collect();
        drop(table);
        drop(snap);
        points.sort_by_key(|p| (p.category.clone(), p.point_id));
        let soe: Vec<SoeRecord> = st.soe_ring.read().unwrap().iter().rev().cloned().collect();
        let mut unmatched_ioas: Vec<String> = st
            .unmatched
            .read()
            .unwrap()
            .iter()
            .map(|(ioa, t)| {
                let n = AsduTypeId::from_u8(*t)
                    .map(|t| t.name().to_string())
                    .unwrap_or_else(|| format!("T{}", t));
                format!("{ioa}:{n}")
            })
            .collect();
        unmatched_ioas.sort();
        let name = st.name.read().unwrap().clone();
        let active_link = st.active_link.read().unwrap().clone();
        let params = st.params.read().unwrap().clone();
        Ok(StationDetailDto {
            station_id: st.station_id.clone(),
            name,
            active_link,
            params,
            points,
            soe,
            unmatched_ioas,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationDetailDto {
    pub station_id: String,
    pub name: String,
    pub active_link: Option<String>,
    pub params: StationParams,
    pub points: Vec<EngineeredPoint>,
    pub soe: Vec<SoeRecord>,
    /// 收到但未匹配点表的 IOA(形如 "123:M_SP_NA_1")。
    #[serde(default)]
    pub unmatched_ioas: Vec<String>,
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use iec104sim_core::slave::{SlaveServer, SlaveTransportConfig, Station};

    /// P1-10 回归: spawn_task 必须捕获后台任务 panic 并落日志,
    /// 不能让 JoinError 因 JoinHandle 被丢弃而无人观测(任务静默死亡)。
    #[tokio::test]
    async fn spawn_task_catches_panic_and_completes() {
        let handle = spawn_task(async move {
            panic!("boom: test panic visibility");
        })
        .expect("tokio 上下文应存在");
        // 若未包 catch_unwind,await 会返回 Err(JoinError);现在应 Ok。
        let res = handle.await;
        assert!(res.is_ok(), "panic 应被 catch_unwind 捕获而非冒泡为 JoinError: {res:?}");
    }

    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    pub(super) fn test_link(station_id: &str, link_id: &str, port: u16, priority: i32) -> Link {
        Link {
            id: 0,
            station_id: station_id.to_string(),
            link_id: link_id.to_string(),
            name: link_id.to_string(),
            ip: "127.0.0.1".into(),
            port,
            common_addr: 1,
            role: "primary".into(),
            priority,
            enabled: true,
            use_tls: false,
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            tls_version: "auto".into(),
            protocol: "iec104".into(),
            modbus_slave_id: 1,
            modbus_baud: 9600,
            modbus_data_bits: 8,
            modbus_stop_bits: 1,
            modbus_parity: "none".into(),
        }
    }

    pub(super) fn test_db() -> (Arc<Database>, String) {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let g = db.create_group("测试组", None).unwrap();
        let s = db.create_station(g.id, "RTU001", "测试站").unwrap();
        (db, s.station_id)
    }

    #[test]
    fn link_state_scoring_order() {
        assert!(LinkState::Online.score() > LinkState::Degraded.score());
        assert!(LinkState::Degraded.score() > LinkState::Connecting.score());
        assert!(LinkState::Connecting.score() > LinkState::Failed.score());
        assert!(LinkState::Failed.score() > LinkState::Stopped.score());
    }

    #[test]
    fn engineer_applies_scale_offset_invert() {
        let pt = Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id: 7,
            target_name: "有功".into(),
            category: "YC".into(),
            asdu_type_id: 13,
            unit: "MW".into(),
            scale: Some(0.5),
            offset: Some(10.0),
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        let dp = DataPoint {
            ioa: 7,
            asdu_type: iec104sim_core::types::AsduTypeId::MMeNc1,
            value: DataPointValue::ShortFloat { value: 100.0 },
            quality: Default::default(),
            timestamp: None,
            update_seq: 0,
            test: false,
                group: 0,
            };
        let e = engineer(&dp, &pt, "L1", "iec104");
        assert_eq!(e.value, "60"); // 100*0.5+10
        assert_eq!(e.quality, "OK");
        assert!(!e.quality_bad);

        // invert: YX 点 1→0
        let pt_yx = Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id: 1,
            target_name: "开关".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: true,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        let dp_yx = DataPoint {
            ioa: 1,
            asdu_type: iec104sim_core::types::AsduTypeId::MSpNa1,
            value: DataPointValue::SinglePoint { value: true },
            quality: Default::default(),
            timestamp: None,
            update_seq: 0,
            test: false,
                group: 0,
            };
        let e = engineer(&dp_yx, &pt_yx, "L1", "iec104");
        assert_eq!(e.value, "0");
        assert_eq!(e.raw, "1");
    }

    /// 端到端: 双链路站连接真实核心从站,GI 数据进入快照;
    /// 主链路停 → 备链路接管;主链路恢复 → 稳定期后抢占。
    #[tokio::test]
    async fn e2e_dual_link_data_flow_and_arbitration() {
        let port = free_port();
        let mut slave = SlaveServer::new(SlaveTransportConfig {
            bind_address: "127.0.0.1".into(),
            port,
            ..Default::default()
        });
        slave.add_station(Station::with_default_points(1, "rtu", 3)).await.unwrap();
        slave.start().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let (db, station_id) = test_db();
        // 点表: SP 建两条(IOA 1/2)。
        let mut p_sp = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 1,
            target_name: "开关".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&p_sp).unwrap();
        p_sp.point_id = 2;
        db.create_point(&p_sp).unwrap();

        let st = Arc::new(StationRuntime::new(
            station_id.clone(),
            db.clone(),
            Weak::new(),
        ));
        {
            // 直接灌入点表(等价于 reconcile 加载 DB)。
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1; // 快速重连
            pr.t3 = 20;
        }

        let l1 = test_link(&station_id, "L1", port, 100);
        let l2 = test_link(&station_id, "L2", port, 50);

        st.start_link(l1.clone());
        st.start_link(l2.clone());

        // 等待链路在线 + 活跃链路确定。
        let active = wait_active_online(&st, "L1", 10).await;
        assert_eq!(active.as_deref(), Some("L1"), "高优先级主链路应成为活跃链路");

        // 活跃链路上总召 → 数据入快照。
        let links = st.links.read().unwrap();
        let l1_rt = links.get("L1").unwrap().clone();
        drop(links);
        l1_rt.send_gi().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let snap_len = st.snapshot.read().unwrap().len();
        assert!(snap_len > 0, "GI 后快照应有数据,实际 {snap_len}");

        // 停主链路 → 备链路接管(失败链路的评分低于在线链路,立即切换)。
        st.stop_link("L1");
        let active = wait_active_online(&st, "L2", 10).await;
        assert_eq!(active.as_deref(), Some("L2"), "主链路停止后应切到备链路");

        // 备链路上总召也能进数据(新活跃链路)。
        let links = st.links.read().unwrap();
        let l2_rt = links.get("L2").unwrap().clone();
        drop(links);
        l2_rt.send_gi().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert!(st.snapshot.read().unwrap().len() > 0);

        // 主链路恢复 → 稳定期(PREEMPT_DELAY_SECS)后抢占。
        st.start_link(l1.clone());
        // 恢复后立刻不应抢占(稳定期未到)。
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let active_now = st.active_link.read().unwrap().clone();
        assert_eq!(active_now.as_deref(), Some("L2"), "稳定期内不应抢占");
        // 等过稳定期。
        tokio::time::sleep(std::time::Duration::from_secs(PREEMPT_DELAY_SECS + 1)).await;
        let active = wait_active_online(&st, "L1", 5).await;
        assert_eq!(active.as_deref(), Some("L1"), "高优先级链路稳定后应抢占");

        st.stop_all_links();
    }

    /// A3 回归: 数据拉取不得被 conn 锁阻塞。
    /// 模拟「命令/对时正持有 conn 锁」的场景(按 1.5s), 期间子站变位产生的数据
    /// 仍必须在 ~1s 内进入快照 —— 旧实现数据 tick 用 conn.try_lock(), 拿不到锁就
    /// 跳过整个 500ms tick, 若有人长时间持有 conn, 数据/在线判定会整体停摆。
    #[tokio::test]
    async fn data_flow_not_blocked_while_conn_lock_held() {
        let port = free_port();
        let mut slave = SlaveServer::new(SlaveTransportConfig {
            bind_address: "127.0.0.1".into(),
            port,
            ..Default::default()
        });
        slave.add_station(Station::with_default_points(1, "rtu", 3)).await.unwrap();
        slave.start().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let (db, station_id) = test_db();
        let mut p_sp = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 1,
            target_name: "开关".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&p_sp).unwrap();
        p_sp.point_id = 2;
        db.create_point(&p_sp).unwrap();

        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        {
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1;
            pr.t3 = 20;
        }
        let l1 = test_link(&station_id, "L1", port, 100);
        st.start_link(l1);

        let active = wait_active_online(&st, "L1", 10).await;
        assert_eq!(active.as_deref(), Some("L1"));

        let l1_rt = { st.links.read().unwrap().get("L1").unwrap().clone() };
        // 先总召一次, 建立基线快照。
        l1_rt.send_gi().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert!(!st.snapshot.read().unwrap().is_empty(), "GI 后应有快照");

        // 持有 conn 锁 1.5s(模拟长命令/对时), 期间制造一次变位。
        let lock_holder = l1_rt.clone();
        let holder = tokio::spawn(async move {
            let _g = lock_holder.conn.lock().await;
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // 子站点位变位 + 突发上送(COT=3)。
        {
            let mut stations = slave.stations.write().await;
            let stt = stations.get_mut(&1).unwrap();
            let pt = stt.data_points.get_mut(1, AsduTypeId::MSpNa1).unwrap();
            pt.value = DataPointValue::SinglePoint { value: true };
        }
        slave.queue_spontaneous(1, &[(1, AsduTypeId::MSpNa1)]).await;

        // 锁还没释放(锁持有 1.5s, 现在只过了 ~0.3s), 数据就必须已进快照。
        let mut seen = false;
        for _ in 0..8 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let snap = st.snapshot.read().unwrap();
            if let Some(p) = snap.values().find(|p| p.point_id == 1) {
                if p.value == "1" {
                    seen = true;
                    break;
                }
            }
        }
        assert!(seen, "持有 conn 锁期间变位数据应仍能进入快照(旧实现会跳过 tick)");
        holder.await.unwrap();
        st.stop_all_links();
    }

    /// 等待指定链路进入 Online 且成为活跃链路。
    async fn wait_active_online(
        st: &Arc<StationRuntime>,
        link_id: &str,
        max_iters: u32,
    ) -> Option<String> {
        for _ in 0..max_iters {
            let online = {
                let links = st.links.read().unwrap();
                links.get(link_id).map(|lr| lr.state() == LinkState::Online).unwrap_or(false)
            };
            if online {
                if let Some(a) = st.active_link.read().unwrap().clone() {
                    if a == link_id {
                        return Some(a);
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        st.active_link.read().unwrap().clone()
    }

    /// 非活跃链路的数据不进快照。
    #[tokio::test(start_paused = true)]
    async fn dispatch_drops_non_active_link_data() {
        let (db, station_id) = test_db();
        let st = Arc::new(StationRuntime::new(station_id.clone(), db, Weak::new()));
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 9,
            target_name: "P9".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        *st.point_table.write().unwrap() = std::collections::HashMap::from([((9, "YX"), pt)]);
        *st.active_link.write().unwrap() = Some("L1".into());

        let dp = DataPoint {
            ioa: 9,
            asdu_type: iec104sim_core::types::AsduTypeId::MSpNa1,
            value: DataPointValue::SinglePoint { value: true },
            quality: Default::default(),
            timestamp: None,
            update_seq: 0,
            test: false,
                group: 0,
            };
        // L2 的数据(非活跃)→ 丢弃。
        st.dispatch("L2", &[(1, dp.clone())], "iec104");
        assert!(st.snapshot.read().unwrap().is_empty());
        // L1 的数据(活跃)→ 进入快照。
        st.dispatch("L1", &[(1, dp)], "iec104");
        assert_eq!(st.snapshot.read().unwrap().len(), 1);
    }

    /// A1 回归: 数据帧的公共地址与链路配置不符时必须丢弃(并计数),不得覆盖同号点。
    #[test]
    fn dispatch_drops_data_with_mismatched_common_address() {
        let (db, station_id) = test_db();
        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 9,
            target_name: "P9".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        *st.point_table.write().unwrap() = std::collections::HashMap::from([((9, "YX"), pt)]);
        // 链路 L1 配置 CA=1,并把 L1 设为活跃链路。
        let mut l = test_link(&station_id, "L1", 0, 100);
        l.common_addr = 1;
        db.create_link(&l).unwrap();
        let lr = Arc::new(LinkRuntime::new(l));
        st.links.write().unwrap().insert("L1".into(), lr);
        *st.active_link.write().unwrap() = Some("L1".into());

        let dp = |v: bool| DataPoint {
            ioa: 9,
            asdu_type: iec104sim_core::types::AsduTypeId::MSpNa1,
            value: DataPointValue::SinglePoint { value: v },
            quality: Default::default(),
            timestamp: None,
            update_seq: 0,
            test: false,
                group: 0,
            };
        // CA=1(与链路一致)→ 进快照。
        st.dispatch("L1", &[(1, dp(true))], "iec104");
        assert_eq!(st.snapshot.read().unwrap().len(), 1);
        // CA=7(别的公共地址)→ 丢弃,不覆盖快照,并计数。
        st.dispatch("L1", &[(7, dp(false))], "iec104");
        assert_eq!(st.ca_mismatch_dropped.load(std::sync::atomic::Ordering::Relaxed), 1);
        let snap = st.snapshot.read().unwrap();
        let ep = snap.get(&(9, "YX")).unwrap();
        assert_eq!(ep.value, "1", "CA 不符的数据不得覆盖快照");
        assert_eq!(st.unmatched.read().unwrap().len(), 1, "应记入 unmatched 便于定位");
    }

    /// P1-1: YX/YC 同号段 —— 同一 IOA 不同分类的点共存,不互相覆盖。
    #[test]
    fn dispatch_supports_same_ioa_different_category() {
        let (db, station_id) = test_db();
        let st = Arc::new(StationRuntime::new(station_id.clone(), db, Weak::new()));
        let base = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 5,
            target_name: "开关".into(),
            category: "YX".into(),
            asdu_type_id: 1,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        let mut pt_yc = base.clone();
        pt_yc.target_name = "电压".into();
        pt_yc.category = "YC".into();
        pt_yc.asdu_type_id = 13;
        *st.point_table.write().unwrap() = std::collections::HashMap::from([
            ((5, "YX"), base),
            ((5, "YC"), pt_yc),
        ]);
        *st.active_link.write().unwrap() = Some("L1".into());

        let mk = |asdu_type: AsduTypeId, value: DataPointValue| DataPoint {
            ioa: 5,
            asdu_type,
            value,
            quality: Default::default(),
            timestamp: None,
            update_seq: 0,
            test: false,
                group: 0,
            };
        let dp_yx = mk(AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: true });
        let dp_yc = mk(AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value: 220.0 });
        st.dispatch("L1", &[(1, dp_yx), (1, dp_yc)], "iec104");

        let snap = st.snapshot.read().unwrap();
        assert_eq!(snap.len(), 2, "同号 YX/YC 应各自入快照");
        assert!(snap.contains_key(&(5, "YX")));
        assert!(snap.contains_key(&(5, "YC")));
        assert_eq!(snap.get(&(5, "YX")).unwrap().category, "YX");
        assert_eq!(snap.get(&(5, "YC")).unwrap().category, "YC");
        assert_eq!(snap.get(&(5, "YC")).unwrap().value_num, 220.0);
    }

    /// 端到端: modbus_tcp 链路经 link_supervisor 接入 ModbusMaster,轮询寄存器进入快照。
    #[tokio::test]
    async fn e2e_modbus_tcp_link_polls_snapshot() {
        use std::collections::HashMap;
        use std::future::{ready, Ready};
        use std::sync::Mutex as StdMutex;
        use tokio::net::TcpListener;
        use tokio_modbus::server::{self, Service};
        use tokio_modbus::{ExceptionCode, Request, Response};

        struct HoldingSvc {
            regs: StdMutex<HashMap<u16, u16>>,
        }
        impl Service for HoldingSvc {
            type Request = Request<'static>;
            type Response = Response;
            type Exception = ExceptionCode;
            type Future = Ready<Result<Response, ExceptionCode>>;
            fn call(&self, req: Self::Request) -> Self::Future {
                match req {
                    Request::ReadHoldingRegisters(addr, cnt) => {
                        let g = self.regs.lock().unwrap();
                        let v = (0..cnt).map(|i| *g.get(&(addr + i)).unwrap_or(&0)).collect();
                        ready(Ok(Response::ReadHoldingRegisters(v)))
                    }
                    _ => ready(Err(ExceptionCode::IllegalFunction)),
                }
            }
        }

        // 1) 起内存 Modbus 从站: 保持寄存器 100 = 1234。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = server::tcp::Server::new(listener);
        let mut regs = HashMap::new();
        regs.insert(100, 1234);
        let svc = Arc::new(HoldingSvc { regs: StdMutex::new(regs) });
        let svc2 = svc.clone();
        let on_connected = move |stream, addr| {
            let svc = svc2.clone();
            async move {
                server::tcp::accept_tcp_connection(stream, addr, move |_a| Ok(Some(svc.clone())))
            }
        };
        tokio::spawn(async move {
            let _ = server.serve(&on_connected, |_| {}).await;
        });

        // 2) DB 建站 + 点表(holding_reg 点 100 → YC)。
        let (db, station_id) = test_db();
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 100,
            target_name: "有功".into(),
            category: "YC".into(),
            asdu_type_id: 13,
            unit: "MW".into(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: "holding_reg".into(),
            modbus_data_type: "u16".into(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&pt).unwrap();

        // 3) modbus_tcp 链路。
        let mut l = test_link(&station_id, "L1", addr.port(), 100);
        l.protocol = "modbus_tcp".into();
        l.ip = "127.0.0.1".into();
        l.modbus_slave_id = 1;
        db.create_link(&l).unwrap();

        // 4) StationRuntime + 灌点表 + 快速参数。
        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        {
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1;
            pr.t3 = 20;
        }

        // 5) 启动链路(link_supervisor 按 modbus_tcp 构造 ModbusMaster,1s 轮询)。
        st.start_link(l.clone());

        // 6) 等轮询 → 快照有数据。
        let mut got = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if st.snapshot.read().unwrap().len() > 0 {
                got = true;
                break;
            }
        }
        assert!(got, "Modbus 轮询后快照应有数据");
        // 工程值: 寄存器 1234 → ShortFloat 1234(无 scale/offset)。
        let snap = st.snapshot.read().unwrap();
        let ep = snap.get(&(100, "YC")).expect("快照应含点 100/YC");
        assert_eq!(ep.value, "1234");

        st.stop_all_links();
    }

    /// 端到端: iec102 链路经 link_supervisor 接入 Iec102Master,累计量进入 KWH 快照。
    /// 验证 link_supervisor 的 iec102 分支构造驱动、缓存累计量并将 RRI 映射为 KWH 点。
    #[tokio::test]
    async fn e2e_iec102_link_summon_kwh_snapshot() {
        use iec104sim_core::iec102::{
            encode_iec102_frame, AccumulatedQuantity, Iec102Asdu, Iec102Object, Iec102TypeId,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
        const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];

        fn sum_frame(ca: u16, rri: u16, value: u32) -> Vec<u8> {
            let asdu = Iec102Asdu {
                type_id: Iec102TypeId::MItTa2,
                cause: 3,
                common_address: ca,
                sq: false,
                objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
                    rri, value, value_bytes: 4, iv: false, cy: false, ca_adj: false, sequence: 0, timestamp: None,
                })],
            };
            encode_iec102_frame(0, 0, &asdu)
        }

        // 1) 最小 102 从站: STARTDT 握手 → 应答 C_CI_NA_2 → 回送累计量(RRI=258)。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let mut h = [0u8; 6];
                if stream.read_exact(&mut h).await.is_err() { continue; }
                assert_eq!(h, STARTDT_ACT, "应收到 STARTDT ACT");
                stream.write_all(&STARTDT_CON).await.unwrap();
                let mut hdr = [0u8; 2];
                if stream.read_exact(&mut hdr).await.is_err() { continue; }
                let fl = hdr[1] as usize + 2;
                let mut cmd = hdr.to_vec();
                let mut rest = vec![0u8; fl - 2];
                stream.read_exact(&mut rest).await.unwrap();
                cmd.extend_from_slice(&rest);
                assert_eq!(cmd[6], Iec102TypeId::CCiNa2 as u8, "应收到 C_CI_NA_2 召唤");
                let resp = sum_frame(1, 258, 12345);
                stream.write_all(&resp).await.unwrap();
                // 保持连接供主站收包循环消费(持续到测试结束)。
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });

        // 2) DB 建站 + KWH 点(点号 258 = RRI)。
        let (db, station_id) = test_db();
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 258,
            target_name: "正向电度".into(),
            category: "KWH".into(),
            asdu_type_id: 2,
            unit: "kWh".into(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&pt).unwrap();

        // 3) iec102 链路。
        let mut l = test_link(&station_id, "MB102", addr.port(), 100);
        l.protocol = "iec102".into();
        l.ip = "127.0.0.1".into();
        l.common_addr = 1;
        db.create_link(&l).unwrap();

        // 4) StationRuntime + 灌点表 + 快速参数(触发周期累计量召唤)。
        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        {
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1;
            pr.t3 = 20;
            pr.gi_interval = 1; // 周期总召 → C_CI_NA_2
        }

        // 5) 启动链路(link_supervisor 按 iec102 构造 Iec102Master)。
        st.start_link(l.clone());

        // 6) 等累计量进入 KWH 快照。
        let mut got = false;
        for _ in 0..60 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if st.snapshot.read().unwrap().contains_key(&(258, "KWH")) {
                got = true;
                break;
            }
        }
        assert!(got, "IEC102 累计量召唤后快照应出现 KWH 点 (258)");
        let snap = st.snapshot.read().unwrap();
        let ep = snap.get(&(258, "KWH")).expect("快照应含点 258/KWH");
        assert_eq!(ep.category, "KWH");
        assert_eq!(ep.value, "12345");

        st.stop_all_links();
    }

    /// `ip` 字段识别: 设备路径 → 串口; 网络地址 → TCP。
    #[test]
    fn serial_device_path_detection() {
        for p in ["/dev/ttyUSB0", "/dev/ttyS1", "COM3", "com12", "ttyS0", "\\\\.\\COM5"] {
            assert!(is_serial_device_path(p), "{p} 应识别为串口设备路径");
        }
        for p in ["127.0.0.1", "10.0.0.5", "meter.local", "", "   "] {
            assert!(!is_serial_device_path(p), "{p} 不应识别为串口设备路径");
        }
    }

    /// 端到端(标准 FT1.2 链路层 + 标准 102 ASDU): 起 FT1.2 从站模拟器 →
    /// iec102_ft12 链路 → 复位链路 + 周期召唤 → KWH 快照出现点 1(值 12345)。
    #[tokio::test]
    async fn e2e_iec102_ft12_link_summon_kwh_snapshot() {
        use iec104sim_core::iec102_ft12_slave::{Iec102Ft12SlaveConfig, Iec102Ft12SlaveServer};

        // 1) FT1.2 从站模拟器:链路地址 5, 公共地址 5, 默认计费累计量 addr=1 → 12345。
        let mut slave = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
            bind_address: "127.0.0.1".into(),
            port: 0,
            common_address: 5,
            common_addr_size: 2,
            link_address: 5,
            link_addr_size: 1,
        });
        slave.start().await.unwrap();
        let port = slave.addr().await.unwrap().port();

        // 2) DB 建站 + KWH 点(点号 = 102 的信息对象地址 = 1)。
        let (db, station_id) = test_db();
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 1,
            target_name: "正向电度".into(),
            category: "KWH".into(),
            asdu_type_id: 2,
            unit: "kWh".into(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&pt).unwrap();

        // 3) iec102_ft12 链路(common_addr=5 → 同时当 FT1.2 链路地址与 ASDU 公共地址)。
        let mut l = test_link(&station_id, "FT12", port, 100);
        l.protocol = "iec102_ft12".into();
        l.ip = "127.0.0.1".into();
        l.common_addr = 5;
        db.create_link(&l).unwrap();

        // 4) StationRuntime + 灌点表 + 快速参数(触发周期召唤)。
        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        {
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1;
            pr.t3 = 20;
            pr.gi_interval = 1; // 周期召唤 → C_CI_NA_2
        }

        // 5) 启动链路(link_supervisor 按 iec102_ft12 构造 Iec102Ft12Master)。
        st.start_link(l.clone());

        // 6) 等累计量进入 KWH 快照。
        let mut got = false;
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            if st.snapshot.read().unwrap().contains_key(&(1, "KWH")) {
                got = true;
                break;
            }
        }
        assert!(got, "FT1.2 累计量召唤后快照应出现 KWH 点 (1)");
        {
            let snap = st.snapshot.read().unwrap();
            let ep = snap.get(&(1, "KWH")).expect("快照应含点 1/KWH");
            assert_eq!(ep.category, "KWH");
            assert_eq!(ep.value, "12345");
        }

        st.stop_all_links();
        let _ = slave.stop().await;
    }

    /// P0-1 回归: gi_interval=1 时周期总召必须重复触发(≥2 次 C_CI_NA_2/3s)。
    /// 修复前 last_gi 初值 None + unwrap_or(false) → due 恒 false → 永不周期总召。
    #[tokio::test]
    async fn periodic_gi_repeats_with_gi_interval_1() {
        use iec104sim_core::iec102::{
            encode_iec102_frame, AccumulatedQuantity, Iec102Asdu, Iec102Object, Iec102TypeId,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
        const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];

        fn sum_frame(ca: u16, rri: u16, value: u32) -> Vec<u8> {
            let asdu = Iec102Asdu {
                type_id: Iec102TypeId::MItTa2,
                cause: 3,
                common_address: ca,
                sq: false,
                objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
                    rri,
                    value,
                    value_bytes: 4,
                    iv: false,
                    cy: false,
                    ca_adj: false,
                    sequence: 0,
                    timestamp: None,
                })],
            };
            encode_iec102_frame(0, 0, &asdu)
        }

        // 1) 最小 102 从站: 计数收到的 C_CI_NA_2 召唤并逐个回送累计量。
        let gi_count = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let gc = gi_count.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let mut h = [0u8; 6];
                if stream.read_exact(&mut h).await.is_err() {
                    continue;
                }
                assert_eq!(h, STARTDT_ACT, "应收到 STARTDT ACT");
                stream.write_all(&STARTDT_CON).await.unwrap();
                loop {
                    let mut hdr = [0u8; 2];
                    if stream.read_exact(&mut hdr).await.is_err() {
                        break;
                    }
                    let fl = hdr[1] as usize + 2;
                    let mut cmd = hdr.to_vec();
                    let mut rest = vec![0u8; fl - 2];
                    if stream.read_exact(&mut rest).await.is_err() {
                        break;
                    }
                    cmd.extend_from_slice(&rest);
                    if cmd[6] == Iec102TypeId::CCiNa2 as u8 {
                        gc.fetch_add(1, Ordering::SeqCst);
                        let resp = sum_frame(1, 258, 12345);
                        let _ = stream.write_all(&resp).await;
                    }
                }
            }
        });

        // 2) DB 建站 + KWH 点(RRI=258)。
        let (db, station_id) = test_db();
        let pt = Point {
            id: 0,
            station_id: station_id.clone(),
            point_id: 258,
            target_name: "正向电度".into(),
            category: "KWH".into(),
            asdu_type_id: 2,
            unit: "kWh".into(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: String::new(),
            modbus_data_type: String::new(),
            modbus_byte_order: "big".into(),
        };
        db.create_point(&pt).unwrap();

        // 3) iec102 链路 + 快速参数(gi_interval=1 → 周期总召)。
        let mut l = test_link(&station_id, "MB102", addr.port(), 100);
        l.protocol = "iec102".into();
        l.ip = "127.0.0.1".into();
        l.common_addr = 1;
        db.create_link(&l).unwrap();

        let st = Arc::new(StationRuntime::new(station_id.clone(), db.clone(), Weak::new()));
        {
            let mut table = st.point_table.write().unwrap();
            for p in db.list_points(&station_id).unwrap() {
                table.insert((p.point_id, family_of_category(&p.category)), p);
            }
        }
        {
            let mut pr = st.params.write().unwrap();
            pr.t0 = 1;
            pr.t3 = 20;
            pr.gi_interval = 1;
        }

        // 4) 启动链路,3 秒内应收到 ≥2 次 C_CI_NA_2(首召 + 周期召)。
        st.start_link(l.clone());
        let mut got = false;
        for _ in 0..30 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if gi_count.load(Ordering::SeqCst) >= 2 {
                got = true;
                break;
            }
        }
        let actual = gi_count.load(Ordering::SeqCst);
        assert!(got, "gi_interval=1 时 3 秒内应收到 ≥2 次 C_CI_NA_2,实际 {actual}");

        st.stop_all_links();
    }
}

#[cfg(test)]
mod audit_c3_tests {
    use super::tests::{test_db, test_link};
    use super::*;

    /// 兼容项映射（2026-12 审计）：gi_ioa 默认=标准带 IOA；startdt_compat=1 关闭 STARTDT CON 等待。
    #[test]
    fn station_params_map_to_master_compat_flags() {
        let link = test_link("S", "L", 2404, 100);
        let mut p = StationParams::default_for("S");
        let c = build_master_config(&link, &p);
        assert!(c.gi_with_ioa, "default GI must include IOA=0 (standard)");
        assert!(c.require_startdt_con, "default STARTDT must wait for CON (standard)");
        p.startdt_compat = 1;
        assert!(!build_master_config(&link, &p).require_startdt_con, "startdt_compat=1 skips CON wait");
        p.gi_ioa = 0;
        assert!(!build_master_config(&link, &p).gi_with_ioa, "gi_ioa=0 omits IOA (vendor dialect)");
    }

    /// C3 回归：删除子站后，迟到的/并发的 reconcile 不得把已删除站重新注册成幽灵站；
    /// 同 id 子站重建后应可正常重新注册。
    #[tokio::test]
    async fn removed_station_is_not_reregistered_by_late_reconcile() {
        let (db, sid) = test_db();
        let rt = RuntimeManager::new(db.clone());
        rt.reconcile(&sid);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(rt.stations.read().unwrap().contains_key(&sid), "initial reconcile should register station");

        // 与 service::delete_station 相同顺序：先墓碑+移除运行时，再删 DB。
        let st = db.list_stations().unwrap().into_iter().find(|s| s.station_id == sid).unwrap();
        rt.remove_station(&sid);
        db.delete_station(st.id).unwrap();
        assert!(!rt.stations.read().unwrap().contains_key(&sid));

        // 多个迟到 reconcile（模拟配置写/集群/心跳）不得复活幽灵站。
        for _ in 0..10 {
            rt.reconcile(&sid);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        assert!(
            !rt.stations.read().unwrap().contains_key(&sid),
            "deleted station was re-registered as a ghost by a late reconcile"
        );

        // 关键窗口：remove_station 已标记墓碑但 DB 行尚未删除时，reconcile 也不得
        // 因“DB 里还有该站”而自动解除墓碑（旧实现会在该窗口复活幽灵站）。
        let s_gid = db.list_groups().unwrap()[0].id;
        let s_tmp = db.create_station(s_gid, "TMP_RACE", "临时").unwrap();
        rt.reconcile(&s_tmp.station_id);
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        rt.remove_station(&s_tmp.station_id); // 仅移除运行时+墓碑；DB 行仍在
        rt.reconcile(&s_tmp.station_id);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !rt.stations.read().unwrap().contains_key(&s_tmp.station_id),
            "tombstone must not be cleared merely because DB row still exists"
        );
        db.delete_station(s_tmp.id).unwrap();

        // 同 station_id 重建后（service 显式 clear_removed）可重新注册。
        let gid = db.list_groups().unwrap()[0].id;
        let s2 = db.create_station(gid, &sid, "重建站").unwrap();
        db.create_link(&test_link(&sid, "L1", 1, 100)).unwrap();
        rt.clear_removed(&sid);
        rt.reconcile(&s2.station_id);
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let map = rt.stations.read().unwrap();
        assert!(map.contains_key(&sid), "recreated station must register again");
        assert!(!map.get(&sid).unwrap().removed.load(Ordering::SeqCst));
    }
}

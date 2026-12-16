//! InfluxDB 1.x 时序存储对接。
//!
//! 设计:
//! - **行协议写入** (line protocol),HTTP POST `/write?db=<db>&precision=ms`;
//! - **独立写线程**: 批量聚合(1s 或 2000 行一冲),不阻塞协议路径;
//! - **有界缓冲**: Influx 不可用时丢弃并计数,网关内存有上界;
//! - **三类数据**:
//!   - 测点变位(实时值,按分类分 measurement 保持原生类型):
//!     `scada_yx`(遥信·整型) / `scada_yc`(遥测·浮点) / `scada_kwh`(电度·整型)
//!   - SOE 事件(measurement `scada_soe`)
//!   - 周期快照(每站定时全量上送,用于趋势曲线,间隔可配)
//! - 配置存 SQLite,运行时热更新(开关/地址/库名改动立即生效)。

use crate::scada_db::SoeRecord;
use crate::scada_runtime::EngineeredPoint;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

const BATCH_LINES: usize = 2000;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// P1-12: 失败重试缓冲上限。写失败保留 buf 下次重试,但持续失败时只保留最近 N 行,
/// 超限丢最旧行并计入 stats.dropped_lines,防内存无界增长。
const MAX_RETRY_LINES: usize = 20_000;
/// P1-12: 失败重试退避。距上次失败不足该间隔不重试,防紧循环轰击宕机后端。
const RETRY_BACKOFF: Duration = Duration::from_secs(5);
/// 行缓冲上限: Influx 宕机时超出即丢,避免内存膨胀。
const CHANNEL_CAP: usize = 20_000;
/// 队列溢出时一次切到落盘缓冲的最旧条数(批量落盘, 减少采集线程 I/O 次数并保持顺序)。
const SPILL_BATCH: usize = 2000;
/// 落盘缓冲: 单段 8MB 滚动, 总量上限 128MB(超限丢最旧段并计数)。
const SPOOL_SEG_BYTES: u64 = 8 * 1024 * 1024;
const SPOOL_MAX_BYTES: u64 = 128 * 1024 * 1024;

/// 落盘目录: 环境变量 `SCADA_INFLUX_SPOOL_DIR` 优先;否则平台数据目录下的
/// `iec104sim/influx_spool`(Linux $XDG_DATA_HOME 或 ~/.local/share,
/// macOS ~/Library/Application Support, Windows %LOCALAPPDATA%)。
fn default_spool_dir() -> std::path::PathBuf {
    if let Ok(d) = std::env::var("SCADA_INFLUX_SPOOL_DIR") {
        if !d.trim().is_empty() {
            return std::path::PathBuf::from(d);
        }
    }
    let base = if cfg!(target_os = "windows") {
        std::env::var("LOCALAPPDATA")
            .or_else(|_| std::env::var("APPDATA"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else if cfg!(target_os = "macos") {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Library/Application Support"))
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::env::var("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::env::var("HOME")
                    .map(|h| std::path::PathBuf::from(h).join(".local/share"))
                    .unwrap_or_else(|_| std::path::PathBuf::from("."))
            })
    };
    base.join("iec104sim").join("influx_spool")
}

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InfluxConfig {
    /// 存储后端: "influx" = InfluxDB 1.x; "victoria" = VictoriaMetrics。
    #[serde(default = "default_storage_type")]
    pub storage_type: String,
    /// 总开关。
    pub enabled: bool,
    /// 形如 http://127.0.0.1:8086 (InfluxDB 1.x HTTP API);
    /// VictoriaMetrics 集群时为 vminsert 地址(写入入口)。
    pub url: String,
    /// 查询地址(可选): VictoriaMetrics 集群时为 vmselect 地址(查询入口);
    /// 缺省与 url 相同(单机版)。
    #[serde(default)]
    pub query_url: Option<String>,
    /// VictoriaMetrics 集群模式(写/查走 /insert/0/、/select/0/ 租户路径)。
    #[serde(default)]
    pub vm_cluster: bool,
    /// 数据库名(需预先创建)。
    pub database: String,
    pub username: String,
    pub password: String,
    /// 周期快照间隔(秒): 0 = 仅写变位;>0 = 每隔 N 秒全量上送一次快照。
    pub snapshot_interval_s: u32,
    /// 是否随集群同步存储配置(含账号密码,经 AES-GCM 加密传输)。
    /// false = 节点独立数据库(各节点配置互不影响)。
    #[serde(default)]
    pub sync_storage: bool,
}

fn default_storage_type() -> String { "influx".into() }

impl Default for InfluxConfig {
    fn default() -> Self {
        Self {
            storage_type: "influx".into(),
            enabled: false,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 60,
            sync_storage: false,
        }
    }
}

impl InfluxConfig {
    pub fn validate(&self) -> Result<(), String> {
        let url = &self.url;
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("地址必须以 http:// 或 https:// 开头".into());
        }
        if self.database.trim().is_empty() {
            return Err("数据库名不能为空".into());
        }
        // P1-19: SSRF 目标校验 —— 拦截明显不合理的连接目标(见 reject_ssrf_host)。
        let host = url
            .split_once("://")
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(rest))
            .unwrap_or(url);
        reject_ssrf_host(host)?;
        Ok(())
    }

    pub fn auth_header(&self) -> Option<String> {
        if self.username.is_empty() {
            None
        } else {
            let cred = format!("{}:{}", self.username, self.password);
            use base64::Engine;
            Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(cred.as_bytes())
            ))
        }
    }
}

/// P1-19: SSRF 目标校验 —— 拒绝「明显不合理」的连接目标地址。
/// 本项目是内网采集网关,局域网直连(RFC1918/回环/公网)必须保留;
/// 仅拦截连过去毫无意义或专用于云元数据探测的地址:
///   - 0.0.0.0 / ::(未指定)与 255.255.255.255(广播)
///   - 169.254.0.0/16(链路本地,含云元数据 169.254.169.254)
///   - fe80::/10(IPv6 链路本地)
///   - 组播 224.0.0.0/4 与 ff00::/8
/// 主机名会先解析,任一解析结果命中黑名单即拒绝(防 DNS 重绑定绕过)。
/// 供 test 端点与配置校验共用: /api/influx/test、/api/mqtt/test 及
/// InfluxConfig::validate / MqttConfig::validate。
pub(crate) fn reject_ssrf_host(host: &str) -> Result<(), String> {
    let h = host.trim();
    if h.is_empty() {
        return Err("目标地址不能为空".into());
    }
    let is_blocked = |ip: std::net::IpAddr| match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_broadcast() || v4.is_link_local() || v4.is_multicast()
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_unspecified() || v6.is_unicast_link_local() || v6.is_multicast()
        }
    };
    let check = |s: &str| -> Result<(), String> {
        match s.parse::<std::net::IpAddr>() {
            Ok(ip) if is_blocked(ip) => Err(format!(
                "目标地址 {s} 属于不允许连接的地址段(未指定/广播/链路本地/组播)"
            )),
            Ok(_) => Ok(()),
            Err(_) => Err(format!("非 IP 字面量: {s}")),
        }
    };
    // 先整体当 IP 解析(含裸 IPv6 字面量 ::1 / fe80::1)。
    if h.parse::<std::net::IpAddr>().is_ok() {
        return check(h);
    }
    // 再剥 IPv6 括号与端口: [::1]:8086 → ::1;1.2.3.4:5678 → 1.2.3.4。
    let bare = if let Some(rest) = h.strip_prefix('[') {
        rest.split_once(']').map(|(a, _)| a).unwrap_or(rest)
    } else {
        match h.rsplit_once(':') {
            Some((left, port)) if port.parse::<u16>().is_ok() => left,
            _ => h,
        }
    };
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return check(bare);
    }
    // 主机名: 解析后逐 IP 校验。解析失败按不可达处理,给出清晰错误。
    use std::net::ToSocketAddrs;
    let addrs = (bare, 0u16)
        .to_socket_addrs()
        .map_err(|e| format!("目标主机名解析失败: {e}"))?;
    for addr in addrs {
        if is_blocked(addr.ip()) {
            return Err(format!("目标主机 {bare} 解析到不允许连接的地址 {addr}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 存储后端抽象(StorageBackend trait + 具体后端)
// ---------------------------------------------------------------------------

/// 存储后端抽象。行协议编码(line protocol)由上层负责,此处只管把一批行协议
/// body 写到目标后端,以及测试连通性。为未来 TimescaleDB/PostgreSQL 等留扩展点。
/// 后端由 `InfluxConfig.storage_type` 选择,运行时热切换(改配置即换后端对象)。
///
/// 说明: 配置仍沿用 `InfluxConfig`(其已包含 storage_type / vm_cluster / 维多利亚选项),
/// 作为全局存储配置传入后端,避免破坏前/后端既有 API 契约。
pub trait StorageBackend: Send + Sync {
    /// 后端标识: "influx" | "victoria" | ...
    fn kind(&self) -> &'static str;
    /// 写一批行协议 body。
    fn write(&self, agent: &ureq::Agent, cfg: &InfluxConfig, body: &str) -> Result<(), String>;
    /// 测试连通性,返回诊断串。
    fn test(&self, agent: &ureq::Agent, cfg: &InfluxConfig) -> Result<String, String>;
}

/// InfluxDB 1.x 后端: POST /write?db={db}&precision=ms;test 用 /ping 读版本串。
pub struct Influx1xBackend;

impl Influx1xBackend {
    pub fn write_url(&self, cfg: &InfluxConfig) -> String {
        format!("{}/write?db={}&precision=ms", cfg.url.trim_end_matches('/'), cfg.database)
    }
    pub fn test_url(&self, cfg: &InfluxConfig) -> String {
        format!("{}/ping", cfg.url.trim_end_matches('/'))
    }
}

impl StorageBackend for Influx1xBackend {
    fn kind(&self) -> &'static str {
        "influx"
    }
    fn write(&self, agent: &ureq::Agent, cfg: &InfluxConfig, body: &str) -> Result<(), String> {
        let mut req = agent.post(&self.write_url(cfg));
        if let Some(auth) = cfg.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req
            .set("Content-Type", "text/plain")
            .send_string(body)
            .map_err(|e| format!("写入失败: {e}"))?;
        let status = resp.status();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            let detail = resp
                .into_string()
                .unwrap_or_default()
                .chars()
                .take(300)
                .collect::<String>();
            Err(format!("InfluxDB 返回 HTTP {status}: {detail}"))
        }
    }
    fn test(&self, agent: &ureq::Agent, cfg: &InfluxConfig) -> Result<String, String> {
        let mut req = agent.get(&self.test_url(cfg));
        if let Some(auth) = cfg.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req.call().map_err(|e| format!("连接失败: {e}"))?;
        // 1.8 返回 X-Influxdb-Version;1.11+ 改返 X-Influxdb-Build。
        let version = resp
            .header("X-Influxdb-Version")
            .or_else(|| resp.header("X-Influxdb-Build"))
            .map(|v| v.to_string())
            .unwrap_or_else(|| "1.x".into());
        Ok(version)
    }
}

/// VictoriaMetrics 后端: 单机同 /write,集群走 /insert/0/influx/write;test 用 /health。
pub struct VictoriaBackend;

impl VictoriaBackend {
    pub fn write_url(&self, cfg: &InfluxConfig) -> String {
        let path = if cfg.vm_cluster { "/insert/0/influx/write" } else { "/write" };
        format!("{}{}?db={}&precision=ms", cfg.url.trim_end_matches('/'), path, cfg.database)
    }
    pub fn test_url(&self, cfg: &InfluxConfig) -> String {
        format!("{}/health", cfg.url.trim_end_matches('/'))
    }
}

impl StorageBackend for VictoriaBackend {
    fn kind(&self) -> &'static str {
        "victoria"
    }
    fn write(&self, agent: &ureq::Agent, cfg: &InfluxConfig, body: &str) -> Result<(), String> {
        let mut req = agent.post(&self.write_url(cfg));
        if let Some(auth) = cfg.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req
            .set("Content-Type", "text/plain")
            .send_string(body)
            .map_err(|e| format!("写入失败: {e}"))?;
        let status = resp.status();
        if (200..300).contains(&status) {
            Ok(())
        } else {
            let detail = resp
                .into_string()
                .unwrap_or_default()
                .chars()
                .take(300)
                .collect::<String>();
            Err(format!("VictoriaMetrics 返回 HTTP {status}: {detail}"))
        }
    }
    fn test(&self, agent: &ureq::Agent, cfg: &InfluxConfig) -> Result<String, String> {
        let mut req = agent.get(&self.test_url(cfg));
        if let Some(auth) = cfg.auth_header() {
            req = req.set("Authorization", &auth);
        }
        let resp = req.call().map_err(|e| format!("连接失败: {e}"))?;
        let body = resp.into_string().unwrap_or_default();
        if body.trim() == "OK" {
            Ok("VictoriaMetrics (OK)".into())
        } else {
            Err(format!("VictoriaMetrics 异常: {body}"))
        }
    }
}

/// 按 storage_type 选择后端对象(运行时热切换: 改配置即换后端)。
pub fn make_backend(cfg: &InfluxConfig) -> Box<dyn StorageBackend> {
    if cfg.storage_type == "victoria" {
        Box::new(VictoriaBackend)
    } else {
        Box::new(Influx1xBackend)
    }
}

// ---------------------------------------------------------------------------
// 待写条目
// ---------------------------------------------------------------------------

pub enum InfluxItem {
    Point {
        station_id: String,
        p: EngineeredPoint,
        ts_ms: i64,
    },
    Soe {
        station_id: String,
        rec: SoeRecord,
        ts_ms: i64,
    },
}

// ---------------------------------------------------------------------------
// 统计
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InfluxStats {
    /// 成功写入的批次数。
    pub ok_batches: u64,
    /// 成功写入的行数。
    pub ok_lines: u64,
    /// 失败批次数。
    pub err_batches: u64,
    /// 因缓冲满被丢弃的行数。
    pub dropped_lines: u64,
    /// 最后一次错误信息。
    pub last_error: String,
    /// 最后一次成功写入时间(Unix 秒)。
    pub last_ok_at: Option<u64>,
    /// 发送失败后落盘的行数(累计)。
    pub spooled_lines: u64,
    /// 从磁盘补发成功的行数(累计)。
    pub replayed_lines: u64,
    /// 超过落盘容量上限被淘汰的行数(累计)。
    pub spool_dropped_lines: u64,
    /// 当前磁盘上待发送的行数。
    pub spool_pending_lines: u64,
}

// ---------------------------------------------------------------------------
// Sink
// ---------------------------------------------------------------------------

/// 配置 + 存储后端(按 storage_type 选择)。两者必须在**同一把锁**里:
/// 旧实现分两个 RwLock,update_config 先写 cfg 再写 backend,中间窗口里
/// 冲批线程会拿"新 cfg + 旧 backend"发写请求(2026-12 审计 A3/G2)。
struct SinkConf {
    cfg: InfluxConfig,
    backend: Box<dyn StorageBackend>,
}

pub struct InfluxSink {
    conf: Arc<RwLock<SinkConf>>,
    /// 待写队列(Mutex<VecDeque> + Condvar 代替有界 channel):
    /// 旧实现 `try_send` 满即丢弃;2026-12 并发审计 R2 还指出"满时落盘最新一条、
    /// 通道里仍是更旧数据 → 恢复后顺序反转"。现在溢出时在锁内从**队首**切出最旧
    /// 一批(SPILL_BATCH)到落盘缓冲尾部: spool(更旧)→切出批→队列(更新) 顺序正确,
    /// 且只在溢出时做一次批量落盘(不是每条都同步写盘)。
    queue: Arc<(Mutex<VecDeque<InfluxItem>>, Condvar)>,
    stats: Arc<RwLock<InfluxStats>>,
    /// 落盘缓冲由采集线程(队列溢出)与 sink 线程共享 → 必须加锁。
    spool: Arc<Mutex<crate::influx_spool::InfluxSpool>>,
}

impl InfluxSink {
    pub fn new(cfg: InfluxConfig) -> Arc<Self> {
        let backend = make_backend(&cfg);
        Self::new_with_backend(cfg, backend)
    }

    fn new_with_backend(cfg: InfluxConfig, backend: Box<dyn StorageBackend>) -> Arc<Self> {
        Self::new_with_backend_in(cfg, backend, default_spool_dir())
    }

    /// 指定落盘目录(单测/运维用)。
    pub fn new_with_backend_in(
        cfg: InfluxConfig,
        backend: Box<dyn StorageBackend>,
        spool_dir: std::path::PathBuf,
    ) -> Arc<Self> {
        let conf = Arc::new(RwLock::new(SinkConf { cfg, backend }));
        let stats = Arc::new(RwLock::new(InfluxStats::default()));
        let spool = Arc::new(Mutex::new(crate::influx_spool::InfluxSpool::new(
            spool_dir,
            SPOOL_SEG_BYTES,
            SPOOL_MAX_BYTES,
        )));
        // 启动时把盘上积压/淘汰计数刷进统计(先于采集线程可用,避免竞态覆盖)。
        {
            let s = spool.lock().unwrap();
            let pending = s.pending().map(|(n, _)| n as u64).unwrap_or(0);
            let mut st = stats.write().unwrap();
            st.spool_pending_lines = pending;
            st.spool_dropped_lines = s.dropped_lines();
        }
        let queue: Arc<(Mutex<VecDeque<InfluxItem>>, Condvar)> =
            Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        let sink = Arc::new(Self {
            conf: conf.clone(),
            queue: queue.clone(),
            stats: stats.clone(),
            spool: spool.clone(),
        });

        let conf_t = conf.clone();
        let stats_t = stats.clone();
        let queue_t = queue.clone();
        std::thread::Builder::new()
            .name("scada-influx-sink".into())
            .spawn(move || sink_loop(queue_t, conf_t, stats_t, spool))
            .expect("failed to spawn influx sink thread");
        sink
    }

    /// 热更新配置;storage_type 变化时重建后端对象(运行时热切换)。
    /// 后端在锁外构造, 然后一次写锁内原子替换 cfg+backend。
    pub fn update_config(&self, cfg: InfluxConfig) {
        let backend = make_backend(&cfg);
        *self.conf.write().unwrap() = SinkConf { cfg, backend };
    }

    pub fn config(&self) -> InfluxConfig {
        self.conf.read().unwrap().cfg.clone()
    }

    pub fn stats(&self) -> InfluxStats {
        self.stats.read().unwrap().clone()
    }

    pub fn push_point(&self, station_id: &str, p: EngineeredPoint, ts_ms: i64) {
        if !self.conf.read().unwrap().cfg.enabled {
            return;
        }
        self.try_send(InfluxItem::Point { station_id: station_id.to_string(), p, ts_ms });
    }

    pub fn push_soe(&self, station_id: &str, rec: SoeRecord, ts_ms: i64) {
        if !self.conf.read().unwrap().cfg.enabled {
            return;
        }
        self.try_send(InfluxItem::Soe { station_id: station_id.to_string(), rec, ts_ms });
    }

    fn try_send(&self, item: InfluxItem) {
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap();
        q.push_back(item);
        cv.notify_one();
        if q.len() <= CHANNEL_CAP {
            return;
        }
        // 队列溢出(后端阻塞/积压): 从队首切出最旧一批 → 落盘(spool 尾部),保序且内存有界。
        let mut spill: Vec<InfluxItem> = Vec::with_capacity(SPILL_BATCH);
        while spill.len() < SPILL_BATCH {
            match q.pop_front() {
                Some(it) => spill.push(it),
                None => break,
            }
        }
        drop(q);
        let spill_len = spill.len();
        let mut lines: Vec<String> = spill.iter().filter_map(item_to_line).collect();
        let skipped = spill_len - lines.len();
        if skipped > 0 {
            // NaN/Inf 等不可写入行: 丢弃并计数。
            self.stats.write().unwrap().dropped_lines += skipped as u64;
        }
        if lines.is_empty() {
            return;
        }
        spill_to_spool(&self.spool, &self.stats, &mut lines);
        if !lines.is_empty() {
            // 落盘失败(磁盘满/只读): 退回丢弃(队首最旧批), 计数保内存有界。
            let n = lines.len() as u64;
            log::warn!("Influx 队列溢出且落盘失败, 丢弃最旧 {n} 行");
            self.stats.write().unwrap().dropped_lines += n;
        }
    }

    /// 测试连接: InfluxDB 返回版本串;VictoriaMetrics 返回健康状态。
    /// 按 storage_type 选择后端并调用其 test()。
    pub fn test(cfg: &InfluxConfig) -> Result<String, String> {
        cfg.validate()?;
        let agent = ureq::AgentBuilder::new().timeout(HTTP_TIMEOUT).build();
        make_backend(cfg).test(&agent, cfg)
    }
}

/// 待写条目 → 行协议(点/ SOE)。NaN/Inf 等返回 None。
fn item_to_line(item: &InfluxItem) -> Option<String> {
    match item {
        InfluxItem::Point { station_id, p, ts_ms } => point_line(station_id, p, *ts_ms),
        InfluxItem::Soe { station_id, rec, ts_ms } => soe_line(station_id, rec, *ts_ms),
    }
}

/// 从待写队列取一条;空则最多等 `timeout`。
fn pop_item(
    queue: &(Mutex<VecDeque<InfluxItem>>, Condvar),
    timeout: Duration,
) -> Option<InfluxItem> {
    let (lock, cv) = queue;
    let mut q = lock.lock().unwrap();
    if q.is_empty() {
        let (g, _) = cv.wait_timeout(q, timeout).unwrap();
        q = g;
    }
    q.pop_front()
}

fn sink_loop(
    queue: Arc<(Mutex<VecDeque<InfluxItem>>, Condvar)>,
    conf: Arc<RwLock<SinkConf>>,
    stats: Arc<RwLock<InfluxStats>>,
    spool: Arc<Mutex<crate::influx_spool::InfluxSpool>>,
) {
    let agent = ureq::AgentBuilder::new().timeout(HTTP_TIMEOUT).build();
    let mut buf: Vec<String> = Vec::with_capacity(BATCH_LINES);
    let mut last_flush = Instant::now();
    // P1-12: 上次失败时刻。距上次失败不足 RETRY_BACKOFF 不再尝试,防止轰击宕机后端。
    let mut last_fail_at: Option<Instant> = None;

    // 启动时盘上积压/淘汰计数已在 new_with_backend_in 初始化;这里再对账一次。
    refresh_pending(&spool, &stats);

    loop {
        let enabled = conf.read().unwrap().cfg.enabled;
        if !enabled {
            // 停用: 已采到的行不静默丢 —— 内存批 + 管道里剩余项落盘(重新启用后补发);
            // 盘上旧积压保留。旧实现 buf.clear()+排空通道直接扔且不计数(2026-12 审计 N-6)。
            let mut lines = std::mem::take(&mut buf);
            {
                let mut q = queue.0.lock().unwrap();
                while let Some(item) = q.pop_front() {
                    if let Some(l) = item_to_line(&item) {
                        lines.push(l);
                    }
                }
            }
            if !lines.is_empty() {
                spill_to_spool(&spool, &stats, &mut lines);
                if !lines.is_empty() {
                    let n = lines.len() as u64;
                    log::warn!("Influx 停用且落盘失败, 丢弃 {n} 行");
                    stats.write().unwrap().dropped_lines += n;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let in_backoff = last_fail_at.map(|t| t.elapsed() < RETRY_BACKOFF).unwrap_or(false);

        // (1) 磁盘积压优先补发(保证顺序: 旧的先发)。每轮最多一批。
        let has_spool = { !spool.lock().unwrap().is_empty() };
        if !in_backoff && has_spool {
            match replay_batch(&agent, &conf, &stats, &spool, &mut last_fail_at) {
                Replay::Sent => continue,
                Replay::Failed => {
                    refresh_pending(&spool, &stats);
                    continue;
                }
                Replay::Nothing => {}
            }
        }

        // (2) 收新数据。
        if let Some(item) = pop_item(queue.as_ref(), Duration::from_millis(200)) {
            if let Some(l) = item_to_line(&item) {
                buf.push(l);
            }
        }

        // (3) 内存护栏: 退避期(后端不可用)攒到一批就落盘, 而不是继续堆内存/丢弃。
        if in_backoff && buf.len() >= BATCH_LINES {
            spill_to_spool(&spool, &stats, &mut buf);
        }
        // 硬上限: 落盘也失败(磁盘满/只读)时退回"丢最旧", 保内存有界。
        if buf.len() > MAX_RETRY_LINES {
            spill_to_spool(&spool, &stats, &mut buf);
            if buf.len() > MAX_RETRY_LINES {
                let overflow = buf.len() - MAX_RETRY_LINES;
                stats.write().unwrap().dropped_lines += overflow as u64;
                buf.drain(..overflow);
            }
        }

        // (4) 冲批(时间/积压触发 + 失败退避)。
        let ready = buf.len() >= BATCH_LINES
            || (last_flush.elapsed() >= FLUSH_INTERVAL && !buf.is_empty());
        if ready && !last_fail_at.map(|t| t.elapsed() < RETRY_BACKOFF).unwrap_or(false) {
            flush_or_spool(&agent, &conf, &stats, &spool, &mut buf, &mut last_flush, &mut last_fail_at);
        }
    }
    // 退出前最后一冲(失败则落盘, 下次启动补发)。
    if !buf.is_empty() && conf.read().unwrap().cfg.enabled {
        flush_or_spool(&agent, &conf, &stats, &spool, &mut buf, &mut last_flush, &mut last_fail_at);
    }
    refresh_pending(&spool, &stats);
}

enum Replay {
    Sent,
    Failed,
    Nothing,
}

/// 从磁盘读一小批补发。
fn replay_batch(
    agent: &ureq::Agent,
    conf: &Arc<RwLock<SinkConf>>,
    stats: &Arc<RwLock<InfluxStats>>,
    spool: &Arc<Mutex<crate::influx_spool::InfluxSpool>>,
    last_fail_at: &mut Option<Instant>,
) -> Replay {
    let (lines, cursor) = {
        let s = spool.lock().unwrap();
        match s.peek_batch(BATCH_LINES) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("Influx 落盘缓冲读取失败: {e}");
                return Replay::Nothing;
            }
        }
    };
    let Some(cursor) = cursor else {
        return Replay::Nothing;
    };
    if lines.is_empty() {
        return Replay::Nothing;
    }
    let body = lines.join("\n");
    let n = lines.len();
    match send_body(agent, conf, &body) {
        Ok(()) => {
            let (ack_res, dropped_total) = {
                let s = spool.lock().unwrap();
                (s.ack(cursor), s.dropped_lines())
            };
            if let Err(e) = ack_res {
                log::warn!("Influx 落盘游标推进失败: {e}");
            }
            let mut st = stats.write().unwrap();
            st.ok_batches += 1;
            st.ok_lines += n as u64;
            st.replayed_lines += n as u64;
            // 增量维护待发条数(不再每批全盘扫描 → 旧实现大积压补发时 O(N^2) 读盘)。
            st.spool_pending_lines = st.spool_pending_lines.saturating_sub(n as u64);
            st.spool_dropped_lines = dropped_total;
            st.last_ok_at = Some(chrono::Utc::now().timestamp() as u64);
            st.last_error.clear();
            *last_fail_at = None;
            Replay::Sent
        }
        Err(e) => {
            let mut st = stats.write().unwrap();
            st.err_batches += 1;
            st.last_error = e;
            *last_fail_at = Some(Instant::now());
            Replay::Failed
        }
    }
}

/// 把内存批写到磁盘(失败时调用)。成功则清空 buf 并计数;失败则保持 buf(调用方兜底)。
fn spill_to_spool(
    spool: &Arc<Mutex<crate::influx_spool::InfluxSpool>>,
    stats: &Arc<RwLock<InfluxStats>>,
    buf: &mut Vec<String>,
) {
    if buf.is_empty() {
        return;
    }
    let n = buf.len() as u64;
    let (res, dropped_total, dir_display) = {
        let s = spool.lock().unwrap();
        (s.append(buf), s.dropped_lines(), s.dir().display().to_string())
    };
    match res {
        Ok(()) => {
            let mut st = stats.write().unwrap();
            st.spooled_lines += n;
            st.spool_pending_lines = st.spool_pending_lines.saturating_add(n);
            st.spool_dropped_lines = dropped_total;
            drop(st);
            buf.clear();
        }
        Err(e) => {
            log::warn!("Influx 落盘失败({dir_display}): {e}");
        }
    }
}

fn send_body(
    agent: &ureq::Agent,
    conf: &Arc<RwLock<SinkConf>>,
    body: &str,
) -> Result<(), String> {
    // 同一把读锁里取 cfg+backend, 保证写请求用的配置与后端是同一代(热切换不会半新半旧)。
    let c = conf.read().unwrap();
    c.backend.write(agent, &c.cfg, body)
}

fn refresh_pending(
    spool: &Arc<Mutex<crate::influx_spool::InfluxSpool>>,
    stats: &Arc<RwLock<InfluxStats>>,
) {
    let (lines, dropped_total) = {
        let s = spool.lock().unwrap();
        (s.pending().map(|(n, _)| n as u64).unwrap_or(0), s.dropped_lines())
    };
    let mut st = stats.write().unwrap();
    st.spool_pending_lines = lines;
    st.spool_dropped_lines = dropped_total;
}

fn flush_or_spool(
    agent: &ureq::Agent,
    conf: &Arc<RwLock<SinkConf>>,
    stats: &Arc<RwLock<InfluxStats>>,
    spool: &Arc<Mutex<crate::influx_spool::InfluxSpool>>,
    buf: &mut Vec<String>,
    last_flush: &mut Instant,
    last_fail_at: &mut Option<Instant>,
) {
    if buf.is_empty() {
        return;
    }
    let body = buf.join("\n");
    let result = send_body(agent, conf, &body);
    let n = buf.len();
    *last_flush = Instant::now();
    match result {
        Ok(()) => {
            let mut st = stats.write().unwrap();
            st.ok_batches += 1;
            st.ok_lines += n as u64;
            st.last_ok_at = Some(chrono::Utc::now().timestamp() as u64);
            st.last_error.clear();
            drop(st);
            *last_fail_at = None;
            buf.clear();
        }
        Err(e) => {
            {
                let mut st = stats.write().unwrap();
                st.err_batches += 1;
                st.last_error = e;
            }
            *last_fail_at = Some(Instant::now());
            // 失败即落盘(内存有界;后端恢复后按序补发)。
            spill_to_spool(spool, stats, buf);
            refresh_pending(spool, stats);
            if !buf.is_empty() {
                // 磁盘也写不进(满/只读): 退回旧行为, 丢最旧保内存有界。
                if buf.len() > MAX_RETRY_LINES {
                    let overflow = buf.len() - MAX_RETRY_LINES;
                    stats.write().unwrap().dropped_lines += overflow as u64;
                    buf.drain(..overflow);
                }
            }
        }
    }
}

fn escape_tag(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace('=', "\\=")
        .replace(' ', "\\ ")
        .replace('\n', "\\\\n")
        .replace('\r', "\\\\r")
}

/// 转义字符串字段值: 双引号、反斜杠与换行/回车(防拆行注入)。
fn escape_field_str(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\\\n")
        .replace('\r', "\\\\r")
}

/// 按测点分类选择 measurement 与 value 字段类型:
/// InfluxDB 1.x 字段类型由首次写入固定,不同分类混写同一字段会冲突。
/// YX/SOE 离散量 → 整型;YC 模拟量 → 浮点;KWH 累计量 → 整型。
pub fn category_measurement(category: &str) -> &'static str {
    match category {
        "YX" | "SOE" => "scada_yx",
        "KWH" => "scada_kwh",
        _ => "scada_yc", // YC 及未知分类按浮点
    }
}

fn point_line(station_id: &str, p: &EngineeredPoint, ts_ms: i64) -> Option<String> {
    let v = p.value_num;
    if !v.is_finite() {
        return None; // NaN/Inf 不写入时序库
    }
    let measurement = category_measurement(&p.category);
    let value_field = match measurement {
        "scada_yx" | "scada_kwh" => format!("{}i", v.round() as i64),
        _ => format!("{v}"),
    };
    // 空 tag 值用 "-" 占位(保持 tag 数量稳定,便于查询);含逗号/等号/空格转义。
    let nil = |s: &str| if s.is_empty() { "-".to_string() } else { escape_tag(s) };
    Some(format!(
        "{},station_id={},point_id={},protocol={},link_id={},name={},unit={} value={},raw=\"{}\",quality=\"{}\" {}",
        measurement,
        escape_tag(station_id),
        p.point_id,
        nil(&p.protocol),
        nil(&p.link_id),
        nil(&p.name),
        nil(&p.unit),
        value_field,
        escape_field_str(&p.raw),
        escape_field_str(&p.quality),
        ts_ms,
    ))
}

fn soe_line(station_id: &str, r: &SoeRecord, ts_ms: i64) -> Option<String> {
    // 空 tag 值用 "-" 占位;含逗号/等号/空格转义。name 用 target_name。
    let nil = |s: &str| if s.is_empty() { "-".to_string() } else { escape_tag(s) };
    Some(format!(
        "scada_soe,station_id={},point_id={},source_link={},protocol={},name={} old_value=\"{}\",new_value=\"{}\",quality=\"{}\" {}",
        escape_tag(station_id),
        r.point_id,
        escape_tag(&r.source_link),
        nil(&r.protocol),
        nil(&r.target_name),
        escape_field_str(&r.old_value),
        escape_field_str(&r.new_value),
        escape_field_str(&r.quality),
        ts_ms,
    ))
}

/// RFC3339 → Unix 毫秒;解析失败回退 0(由调用方用当前时间)。
pub fn rfc3339_to_ms(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|t| t.timestamp_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 单测专用落盘目录(每个用例独立, 结束即删)。
    fn tmp_spool(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("scada_influx_spool_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }


    fn sample_point() -> EngineeredPoint {
        EngineeredPoint {
            point_id: 1,
            name: "有功功率".into(),
            category: "YC".into(),
            asdu_type_id: 13,
            value: "50".into(),
            value_num: 50.0,
            raw: "100.000".into(),
            unit: "MW".into(),
            quality: "OK".into(),
            quality_bad: false,
            timestamp: None,
            link_id: "L1".into(),
            protocol: "iec104".into(),
            transient: None,
            counter_carry: None,
            counter_sequence: None,
            counter_adjusted: None,
        }
    }

    #[test]
    fn point_line_protocol_format() {
        let l = point_line("RTU001", &sample_point(), 1752300000000).unwrap();
        assert_eq!(
            l,
            "scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,raw=\"100.000\",quality=\"OK\" 1752300000000"
        );
    }

    #[test]
    fn point_line_float_value() {
        let mut p = sample_point();
        p.value_num = 50.123;
        let l = point_line("RTU001", &p, 1).unwrap();
        assert!(l.contains("value=50.123,"), "got {l}");
        let l2 = point_line("RTU001", &sample_point(), 1).unwrap();
        assert!(l2.contains("value=50,"), "整数值也写 float: got {l2}");
    }

    /// 分类分 measurement 且遥信/电度写整型字段。
    #[test]
    fn category_measurement_and_int_types() {
        let mut p = sample_point();
        p.category = "YX".into();
        p.value_num = 1.0;
        let l = point_line("RTU001", &p, 1).unwrap();
        assert!(l.starts_with("scada_yx,station_id=RTU001"), "got {l}");
        assert!(l.contains("value=1i,"), "遥信应写整型: got {l}");

        p.category = "KWH".into();
        let l = point_line("RTU001", &p, 1).unwrap();
        assert!(l.starts_with("scada_kwh,station_id=RTU001"), "got {l}");
        assert!(l.contains("value=1i,"), "电度应写整型: got {l}");

        p.category = "SOE".into();
        let l = point_line("RTU001", &p, 1).unwrap();
        assert!(l.starts_with("scada_yx,station_id=RTU001"), "SOE 归遥信: got {l}");
    }

    #[test]
    fn tag_escaping() {
        assert_eq!(escape_tag("a,b=c d"), "a\\,b\\=c\\ d");
        let mut p = sample_point();
        p.point_id = 7;
        let l = point_line("ST,1=2", &p, 1).unwrap();
        assert!(l.starts_with("scada_yc,station_id=ST\\,1\\=2,point_id=7,protocol=iec104"), "got {l}");
    }

    /// P2-20: tag 值含换行/回车必须转义(否则截断行协议、伪造后续数据行注入)。
    /// 转义结果与 escape_field_str 一致: 换行/回车替换为 \\n/\\r 字面量。
    #[test]
    fn tag_escaping_newline_and_cr() {
        assert_eq!(escape_tag("a\nb\rc"), "a\\\\nb\\\\rc", "换行/回车应转义为字面量");
        assert_eq!(
            escape_tag("线\r\n1,= "),
            "线\\\\r\\\\n1\\,\\=\\ ",
            "换行/回车按 escape_field_str 风格转义,逗号/等号/空格仍单反斜杠"
        );
        // 端到端: 含换行的点名/子站 ID 进入行协议后仍为单行。
        let mut p = sample_point();
        p.name = "有功\n注入行".into();
        p.point_id = 9;
        let l = point_line("RTU\r\n1", &p, 1752300000000).unwrap();
        assert!(!l.contains('\n'), "行协议不得含裸换行: {l:?}");
        assert!(!l.contains('\r'), "行协议不得含裸回车: {l:?}");
        assert_eq!(l.lines().count(), 1, "必须保持单行行协议");
        assert!(l.starts_with("scada_yc,station_id=RTU\\\\r\\\\n1,point_id=9"), "got {l}");
        assert!(l.contains("name=有功\\\\n注入行"), "got {l}");
    }

    /// 行协议 tag 转义: 中文点名含逗号/空格,protocol/link_id/name/unit 均作 tag 转义。
    #[test]
    fn point_line_tag_name_protocol_escaping() {
        let mut p = sample_point();
        p.name = "有功,功率 主".into();
        p.protocol = "iec104".into();
        p.link_id = "L1".into();
        p.unit = "MW".into();
        let l = point_line("RTU001", &p, 1752300000000).unwrap();
        // 含逗号 / 空格的 name 转义为 tag;protocol/link_id/unit 作 tag 照常输出。
        assert!(l.starts_with(
            "scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功\\,功率\\ 主,unit=MW "
        ), "got {l}");
    }

    /// 空 tag 值用 "-" 占位,避免出现空 tag 值。
    #[test]
    fn point_line_empty_tag_values_placeholder() {
        let mut p = sample_point();
        p.protocol = String::new();
        p.link_id = String::new();
        p.name = String::new();
        p.unit = String::new();
        let l = point_line("RTU001", &p, 1).unwrap();
        assert!(l.starts_with(
            "scada_yc,station_id=RTU001,point_id=1,protocol=-,link_id=-,name=-,unit=- "
        ), "got {l}");
    }

    #[test]
    fn field_string_escaping() {
        let mut p = sample_point();
        p.quality = "OV,\"IV\"".into();
        let l = point_line("S", &p, 1).unwrap();
        assert!(l.contains("quality=\"OV,\\\"IV\\\"\""), "got {l}");
    }

    #[test]
    fn soe_line_format() {
        let rec = SoeRecord {
            id: 9,
            station_id: "RTU001".into(),
            ts: "2026-01-01T00:00:00Z".into(),
            point_id: 1,
            target_name: "断路器".into(),
            category: "YX".into(),
            old_value: "0".into(),
            new_value: "1".into(),
            quality: "OK".into(),
            source_link: "L1".into(),
            protocol: "iec104".into(),
        };
        let l = soe_line("RTU001", &rec, 1752300000123).unwrap();
        assert_eq!(
            l,
            "scada_soe,station_id=RTU001,point_id=1,source_link=L1,protocol=iec104,name=断路器 old_value=\"0\",new_value=\"1\",quality=\"OK\" 1752300000123"
        );
    }

    #[test]
    fn nan_rejected() {
        let mut p = sample_point();
        p.value_num = f64::NAN;
        assert!(point_line("S", &p, 1).is_none());
    }

    #[test]
    fn rfc3339_parsing() {
        assert_eq!(rfc3339_to_ms("1970-01-01T00:00:01.250Z"), 1250);
        assert_eq!(rfc3339_to_ms("not-a-time"), 0);
    }

    #[test]
    fn config_validation() {
        assert!(InfluxConfig::default().validate().is_ok());
        let mut c = InfluxConfig::default();
        c.url = "127.0.0.1:8086".into();
        assert!(c.validate().is_err());
        c.url = "http://127.0.0.1:8086".into();
        c.database = "".into();
        assert!(c.validate().is_err());
    }

    /// P1-19: SSRF 目标校验 —— 拦截云元数据/未指定/链路本地/组播,放行局域网。
    #[test]
    fn reject_ssrf_host_blocks_cloud_metadata_and_bogus() {
        for bad in [
            "169.254.169.254",   // 云元数据
            "0.0.0.0",           // 未指定
            "169.254.0.1",       // 链路本地
            "224.0.0.1",         // 组播
            "255.255.255.255",   // 广播
            "[::]",              // IPv6 未指定
            "[fe80::1]",         // IPv6 链路本地
        ] {
            assert!(reject_ssrf_host(bad).is_err(), "{bad} 应被拒绝");
        }
        // 内网直连必须保留(本项目是内网采集网关)。
        for ok in [
            "127.0.0.1",
            "::1",
            "10.0.0.5",
            "192.168.1.10",
            "172.16.0.8",
            "localhost",
            "localhost:1883",
            "[::1]:8086",
        ] {
            assert!(reject_ssrf_host(ok).is_ok(), "{ok} 应放行");
        }
        assert!(reject_ssrf_host("").is_err(), "空地址应拒绝");
        // 无法解析的主机名按不可达处理(fail-closed: 无法校验则不连)。
        assert!(reject_ssrf_host("no-such-host.invalid").is_err(), "不可解析主机名应拒绝");
    }

    /// P1-19: InfluxConfig::validate 透传 SSRF 校验(配置保存与 test 端点共用)。
    #[test]
    fn config_validation_rejects_metadata_url() {
        let mut c = InfluxConfig::default();
        c.url = "http://169.254.169.254:8086".into();
        assert!(c.validate().is_err(), "元数据地址不应通过校验");
        c.url = "http://10.0.0.5:8086".into();
        assert!(c.validate().is_ok(), "局域网地址应通过校验");
    }

    /// 端到端: 本地起一个假 HTTP 服务,验证 sink 批量写入的行协议与
    /// 鉴权头、路径参数正确。
    #[test]
    fn sink_writes_batched_line_protocol() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            // 读完整请求头(直到空行),再按 Content-Length 读完 body。
            let header_end = loop {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_len = head
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().ok())
                })
                .flatten()
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let req = format!("{head}\n{}", String::from_utf8_lossy(&buf[header_end..]));
            // 简单响应
            conn.write_all(b"HTTP/1.1 204 No Content\r\nX-Influxdb-Version: 1.8.10\r\nContent-Length: 0\r\n\r\n").unwrap();
            req
        });

        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: format!("http://{addr}"),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: "admin".into(),
            password: "secret".into(),
            snapshot_interval_s: 0,
        };
        let sink = InfluxSink::new_with_backend_in(cfg.clone(), make_backend(&cfg), tmp_spool("auth"));
        sink.push_point("RTU001", sample_point(), 1752300000000);
        // 等 sink 线程 1s 冲一批。
        std::thread::sleep(Duration::from_millis(1500));
        let req = server.join().unwrap();

        assert!(req.starts_with("POST /write?db=scada&precision=ms HTTP/1.1"), "got {req}");
        assert!(req.contains("Authorization: Basic YWRtaW46c2VjcmV0"), "got {req}");
        assert!(req.contains("scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,"), "got {req}");

        let stats = sink.stats();
        assert_eq!(stats.ok_batches, 1);
        assert_eq!(stats.ok_lines, 1);
        assert!(stats.last_ok_at.is_some());
    }

    /// 后端切换: Influx(单机/集群)与 Victoria 的 write 端点拼接正确,
    /// 以及 storage_type 从 influx → victoria 时端点从 /write 切到 /insert/0/influx/write。
    #[test]
    fn backend_switch_endpoint() {
        let mut cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 0,
        };

        let influx = Influx1xBackend;
        assert_eq!(influx.kind(), "influx");
        // Influx 恒为 /write,不论 vm_cluster。
        assert_eq!(influx.write_url(&cfg), "http://127.0.0.1:8086/write?db=scada&precision=ms");

        // Victoria 单机 = /write。
        cfg.storage_type = "victoria".into();
        cfg.vm_cluster = false;
        let victoria = VictoriaBackend;
        assert_eq!(victoria.kind(), "victoria");
        assert_eq!(victoria.write_url(&cfg), "http://127.0.0.1:8086/write?db=scada&precision=ms");

        // Victoria 集群 = /insert/0/influx/write。
        cfg.vm_cluster = true;
        assert_eq!(victoria.write_url(&cfg), "http://127.0.0.1:8086/insert/0/influx/write?db=scada&precision=ms");

        // make_backend 按 storage_type 选择后端(热切换)。
        let b = make_backend(&cfg);
        assert_eq!(b.kind(), "victoria");
        cfg.storage_type = "influx".into();
        assert_eq!(make_backend(&cfg).kind(), "influx");
    }

    /// P1-12 回归: 写失败不再整批丢弃——先失败若干次(计数 err_batches),
    /// 恢复后同一批行应被重试写入(ok_lines 与最初行数一致),丢失为 0。
    #[test]
    fn sink_retries_batch_after_failure_and_counts_drops() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct FlakyBackend {
            writes: Arc<AtomicUsize>,
            ok_lines: Arc<AtomicUsize>,
            seen_bodies: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl StorageBackend for FlakyBackend {
            fn kind(&self) -> &'static str { "mock" }
            fn write(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig, body: &str) -> Result<(), String> {
                let w = self.writes.fetch_add(1, Ordering::SeqCst);
                if w < 2 {
                    return Err("backend down".into()); // 前两次失败
                }
                self.ok_lines.fetch_add(body.lines().count(), Ordering::SeqCst);
                self.seen_bodies.lock().unwrap().push(body.to_string());
                Ok(())
            }
            fn test(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig) -> Result<String, String> {
                Ok("mock (OK)".into())
            }
        }

        let writes = Arc::new(AtomicUsize::new(0));
        let ok_lines = Arc::new(AtomicUsize::new(0));
        let seen_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = Box::new(FlakyBackend { writes: writes.clone(), ok_lines: ok_lines.clone(), seen_bodies: seen_bodies.clone() });
        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 0,
        };
        let sink = InfluxSink::new_with_backend_in(cfg, backend, tmp_spool("retry"));
        sink.push_point("RTU001", sample_point(), 1752300000000);
        sink.push_point("RTU001", sample_point(), 1752300001000);
        // 等首冲(1s 间隔)+ 两次失败重试退避(5s)+ 成功冲批。
        std::thread::sleep(Duration::from_millis(13_000));

        let stats = sink.stats();
        assert!(stats.err_batches >= 2, "前两次写应失败计数: err_batches={}", stats.err_batches);
        assert_eq!(stats.ok_lines, 2, "失败的行必须保留并重试成功,不得整批丢弃");
        assert_eq!(stats.dropped_lines, 0, "无积压超限时不应丢行");
        let bodies = seen_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "两次失败后应恰好成功写入一次");
    }

    /// 落盘缓冲: 后端不可用时失败批落盘(dropped_lines 不再增长),
    /// 后端恢复后按序补发, spooled_lines/replayed_lines/spool_pending_lines 对得上。
    #[test]
    fn sink_spools_on_failure_and_replays_after_recovery() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct ToggleBackend {
            down: Arc<AtomicBool>,
            ok_lines: Arc<AtomicUsize>,
            seen: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl StorageBackend for ToggleBackend {
            fn kind(&self) -> &'static str { "toggle" }
            fn write(&self, _a: &ureq::Agent, _c: &InfluxConfig, body: &str) -> Result<(), String> {
                if self.down.load(Ordering::SeqCst) {
                    return Err("backend down".into());
                }
                self.ok_lines.fetch_add(body.lines().count(), Ordering::SeqCst);
                self.seen.lock().unwrap().push(body.to_string());
                Ok(())
            }
            fn test(&self, _a: &ureq::Agent, _c: &InfluxConfig) -> Result<String, String> {
                Ok("toggle (OK)".into())
            }
        }

        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 0,
        };
        let down = Arc::new(AtomicBool::new(true));
        let ok_lines = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = Box::new(ToggleBackend {
            down: down.clone(),
            ok_lines: ok_lines.clone(),
            seen: seen.clone(),
        });
        let dir = tmp_spool("spool_cycle");
        let sink = InfluxSink::new_with_backend_in(cfg, backend, dir.clone());
        sink.push_point("RTU001", sample_point(), 1752300000000);
        sink.push_point("RTU001", sample_point(), 1752300001000);

        // 等首冲失败(1s) → 应落到磁盘, dropped_lines 必须为 0
        std::thread::sleep(Duration::from_millis(1600));
        {
            let st = sink.stats();
            assert_eq!(st.spooled_lines, 2, "失败批应落盘 2 行: {st:?}");
            assert_eq!(st.dropped_lines, 0, "落盘后不应再丢行: {st:?}");
            assert_eq!(st.spool_pending_lines, 2, "磁盘上应待发 2 行: {st:?}");
            assert!(st.err_batches >= 1, "应记录一次失败: {st:?}");
        }
        // 后端恢复 → 退避(5s)后补发
        down.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(6500));
        let st = sink.stats();
        assert_eq!(st.replayed_lines, 2, "恢复后应补发 2 行: {st:?}");
        assert_eq!(st.spool_pending_lines, 0, "补发完磁盘应清空: {st:?}");
        assert_eq!(ok_lines.load(Ordering::SeqCst), 2, "后端应收到 2 行");
        assert_eq!(seen.lock().unwrap().len(), 1, "两行应在同一批补发");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 进程重启: 盘上已有积压 → 新建 sink 启动后自动补发。
    #[test]
    fn sink_replays_existing_spool_on_startup() {
        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 0,
        };
        let dir = tmp_spool("startup_replay");
        // 预置盘上积压(模拟上次进程失败后留下的)
        {
            let sp = crate::influx_spool::InfluxSpool::new(dir.clone(), SPOOL_SEG_BYTES, SPOOL_MAX_BYTES);
            sp.append(&[
                "scada_yc,station_id=A,point_id=1 value=1 1".to_string(),
                "scada_yc,station_id=A,point_id=2 value=2 2".to_string(),
            ])
            .unwrap();
        }
        let sink = InfluxSink::new_with_backend_in(cfg.clone(), make_backend(&cfg), dir.clone());
        std::thread::sleep(Duration::from_millis(1200));
        let st = sink.stats();
        assert_eq!(st.replayed_lines, 2, "启动后应补发盘上 2 行: {st:?}");
        assert_eq!(st.spool_pending_lines, 0, "补发完应清空: {st:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 注入 mock 后端验证 sink 循环把行协议 body 交给 trait.write(不再内联 HTTP)。
    #[test]
    fn sink_loop_calls_trait_write_mock_backend() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MockBackend {
            write_calls: Arc<AtomicUsize>,
            last_body: Arc<std::sync::Mutex<String>>,
        }
        impl StorageBackend for MockBackend {
            fn kind(&self) -> &'static str { "mock" }
            fn write(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig, body: &str) -> Result<(), String> {
                self.write_calls.fetch_add(1, Ordering::SeqCst);
                *self.last_body.lock().unwrap() = body.to_string();
                Ok(())
            }
            fn test(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig) -> Result<String, String> {
                Ok("mock (OK)".into())
            }
        }

        let write_calls = Arc::new(AtomicUsize::new(0));
        let last_body = Arc::new(std::sync::Mutex::new(String::new()));
        let backend = Box::new(MockBackend { write_calls: write_calls.clone(), last_body: last_body.clone() });
        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: false,
            sync_storage: false,
            database: "scada".into(),
            username: String::new(),
            password: String::new(),
            snapshot_interval_s: 0,
        };
        let sink = InfluxSink::new_with_backend_in(cfg, backend, tmp_spool("mock"));
        sink.push_point("RTU001", sample_point(), 1752300000000);
        // 等 sink 线程按 1s 间隔冲一批。
        std::thread::sleep(Duration::from_millis(1500));

        assert!(write_calls.load(Ordering::SeqCst) >= 1, "sink 应调用 trait.write 至少 1 次");
        let body = last_body.lock().unwrap().clone();
        assert!(body.contains("scada_yc,station_id=RTU001,point_id=1,protocol=iec104,link_id=L1,name=有功功率,unit=MW value=50,"), "got {body}");
        let stats = sink.stats();
        assert_eq!(stats.ok_batches, 1);
    }

    /// 单元测试: Influx1x / Victoria 后端测试端点 + 鉴权头拼接。
    #[test]
    fn backend_test_endpoint_and_auth() {
        let cfg = InfluxConfig {
            storage_type: "influx".into(),
            enabled: true,
            url: "http://127.0.0.1:8086".into(),
            query_url: None,
            vm_cluster: true,
            sync_storage: false,
            database: "scada".into(),
            username: "admin".into(),
            password: "secret".into(),
            snapshot_interval_s: 0,
        };
        let influx = Influx1xBackend;
        assert_eq!(influx.test_url(&cfg), "http://127.0.0.1:8086/ping");
        let victoria = VictoriaBackend;
        assert_eq!(victoria.test_url(&cfg), "http://127.0.0.1:8086/health");
        // auth 头: Basic base64(admin:secret)。
        use base64::Engine;
        let expect = base64::engine::general_purpose::STANDARD.encode("admin:secret");
        assert_eq!(cfg.auth_header(), Some(format!("Basic {expect}")));
    }
}

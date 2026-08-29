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
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, RwLock};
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
}

// ---------------------------------------------------------------------------
// Sink
// ---------------------------------------------------------------------------

pub struct InfluxSink {
    cfg: Arc<RwLock<InfluxConfig>>,
    /// 当前存储后端(按 storage_type 选择,热切换时重建)。
    backend: Arc<RwLock<Box<dyn StorageBackend>>>,
    tx: SyncSender<InfluxItem>,
    stats: Arc<RwLock<InfluxStats>>,
}

impl InfluxSink {
    pub fn new(cfg: InfluxConfig) -> Arc<Self> {
        let backend = make_backend(&cfg);
        Self::new_with_backend(cfg, backend)
    }

    fn new_with_backend(cfg: InfluxConfig, backend: Box<dyn StorageBackend>) -> Arc<Self> {
        let cfg = Arc::new(RwLock::new(cfg));
        let backend = Arc::new(RwLock::new(backend));
        let stats = Arc::new(RwLock::new(InfluxStats::default()));
        let (tx, rx) = sync_channel::<InfluxItem>(CHANNEL_CAP);
        let sink = Arc::new(Self { cfg: cfg.clone(), backend: backend.clone(), tx, stats: stats.clone() });

        let cfg_t = cfg.clone();
        let backend_t = backend.clone();
        let stats_t = stats.clone();
        std::thread::Builder::new()
            .name("scada-influx-sink".into())
            .spawn(move || sink_loop(rx, cfg_t, backend_t, stats_t))
            .expect("failed to spawn influx sink thread");
        sink
    }

    /// 热更新配置;storage_type 变化时重建后端对象(运行时热切换)。
    pub fn update_config(&self, cfg: InfluxConfig) {
        let backend = make_backend(&cfg);
        *self.cfg.write().unwrap() = cfg;
        *self.backend.write().unwrap() = backend;
    }

    pub fn config(&self) -> InfluxConfig {
        self.cfg.read().unwrap().clone()
    }

    pub fn stats(&self) -> InfluxStats {
        self.stats.read().unwrap().clone()
    }

    pub fn push_point(&self, station_id: &str, p: EngineeredPoint, ts_ms: i64) {
        if !self.cfg.read().unwrap().enabled {
            return;
        }
        self.try_send(InfluxItem::Point { station_id: station_id.to_string(), p, ts_ms });
    }

    pub fn push_soe(&self, station_id: &str, rec: SoeRecord, ts_ms: i64) {
        if !self.cfg.read().unwrap().enabled {
            return;
        }
        self.try_send(InfluxItem::Soe { station_id: station_id.to_string(), rec, ts_ms });
    }

    fn try_send(&self, item: InfluxItem) {
        match self.tx.try_send(item) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.stats.write().unwrap().dropped_lines += 1;
            }
            Err(TrySendError::Disconnected(_)) => {}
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

fn sink_loop(
    rx: Receiver<InfluxItem>,
    cfg: Arc<RwLock<InfluxConfig>>,
    backend: Arc<RwLock<Box<dyn StorageBackend>>>,
    stats: Arc<RwLock<InfluxStats>>,
) {
    let agent = ureq::AgentBuilder::new().timeout(HTTP_TIMEOUT).build();
    let mut buf: Vec<String> = Vec::with_capacity(BATCH_LINES);
    let mut last_flush = Instant::now();
    // P1-12: 上次失败时刻。失败后保留 buf 重试,但距上次失败不足 RETRY_BACKOFF
    // 不再尝试,防止紧循环轰击宕机后端。
    let mut last_fail_at: Option<Instant> = None;

    loop {
        let cfg_now = cfg.read().unwrap().clone();
        if !cfg_now.enabled {
            // 停用: 持续清空管道,不写库。
            buf.clear();
            while rx.try_recv().is_ok() {}
        }
        // P1-12: 是否可触发一次冲批(时间/积压触发 + 失败退避)。
        let ready = |buf_len: usize, last_flush: &Instant, last_fail_at: &Option<Instant>| -> bool {
            if buf_len == 0 { return false; }
            if last_flush.elapsed() < FLUSH_INTERVAL && buf_len < BATCH_LINES { return false; }
            if let Some(t) = last_fail_at {
                if t.elapsed() < RETRY_BACKOFF { return false; }
            }
            true
        };
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(item) => {
                let line = match &item {
                    InfluxItem::Point { station_id, p, ts_ms } =>
                        point_line(station_id, p, *ts_ms),
                    InfluxItem::Soe { station_id, rec, ts_ms } =>
                        soe_line(station_id, rec, *ts_ms),
                };
                if let Some(l) = line {
                    buf.push(l);
                }
                // P1-12: 严格上限——失败回退期内持续流入也超不过 MAX_RETRY_LINES,
                // 超限丢最旧行并计数(下次 flush 前的内存有界保证)。
                if buf.len() > MAX_RETRY_LINES {
                    let overflow = buf.len() - MAX_RETRY_LINES;
                    stats.write().unwrap().dropped_lines += overflow as u64;
                    buf.drain(..overflow);
                }
                if ready(buf.len(), &last_flush, &last_fail_at) {
                    flush(&agent, &cfg_now, &backend, &stats, &mut buf, &mut last_flush, &mut last_fail_at);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if ready(buf.len(), &last_flush, &last_fail_at) {
                    flush(&agent, &cfg_now, &backend, &stats, &mut buf, &mut last_flush, &mut last_fail_at);
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // 退出前最后一冲。
    let cfg_now = cfg.read().unwrap().clone();
    if !buf.is_empty() && cfg_now.enabled {
        flush(&agent, &cfg_now, &backend, &stats, &mut buf, &mut last_flush, &mut last_fail_at);
    }
}

fn flush(
    agent: &ureq::Agent,
    cfg: &InfluxConfig,
    backend: &Arc<RwLock<Box<dyn StorageBackend>>>,
    stats: &Arc<RwLock<InfluxStats>>,
    buf: &mut Vec<String>,
    last_flush: &mut Instant,
    last_fail_at: &mut Option<Instant>,
) {
    if buf.is_empty() {
        return;
    }
    let body = buf.join("\n");
    // 取当前后端(热切换后立即生效)。
    let result = backend.read().unwrap().write(agent, cfg, &body);

    let n = buf.len();
    *last_flush = Instant::now();
    let mut st = stats.write().unwrap();
    match result {
        Ok(()) => {
            buf.clear();
            st.ok_batches += 1;
            st.ok_lines += n as u64;
            st.last_ok_at = Some(chrono::Utc::now().timestamp() as u64);
            st.last_error.clear();
        }
        Err(e) => {
            st.err_batches += 1;
            st.last_error = e;
            *last_fail_at = Some(Instant::now());
            // P1-12: 失败保留 buf 下次重试,不整批丢弃;超上限丢最旧行并计数。
            if buf.len() > MAX_RETRY_LINES {
                let overflow = buf.len() - MAX_RETRY_LINES;
                st.dropped_lines += overflow as u64;
                buf.drain(..overflow);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 行协议编码
// ---------------------------------------------------------------------------

/// 转义 measurement/tag key 与 tag value: 逗号、等号、空格、换行、回车。
/// P2-20: 换行/回车不转义会截断行协议并伪造后续数据行(注入);与 escape_field_str 对齐。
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
        let sink = InfluxSink::new(cfg);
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
        let sink = InfluxSink::new_with_backend(cfg, backend);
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
        let sink = InfluxSink::new_with_backend(cfg, backend);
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

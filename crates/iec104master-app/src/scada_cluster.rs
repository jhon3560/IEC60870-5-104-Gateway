//! 集群高可用管理(节点级冗余)。
//!
//! 两种模式:
//! - `active_standby` 主备: 合格节点中 priority 最高者持有全部子站;
//! - `load_balance` 负载均衡: 子站按 hash(station_id) % 合格节点数 独占分配。
//!
//! 仲裁规则(跟节点数量走,不跟模式走):
//! - 2 节点 → 必须配置 witness_url(被动可达性),连不上仲裁的节点自我隔离;
//! - 3 节点及以上 → 多数派自我仲裁(能看到过半成员才合格)。
//!
//! 节点间鉴权复用网关 API 令牌(所有节点配置相同 SCADA_GATEWAY_TOKEN)。

use crate::scada_db::Database;
use crate::scada_runtime::RuntimeManager;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// 严格多数派判定(含本节点,共 total 个成员):
/// 本节点可见的健康成员数(含自身)必须**超过半数**才合格。
/// 偶数节点时 "(h+1) >= (total+1)/2" 会退化成「≥半数」,分区时两侧同时合格
/// → 脑裂双采集;这里改为乘法形式做严格大于: (h+1)*2 > total。
pub fn is_eligible(healthy_peers: usize, total: usize) -> bool {
    if total == 0 {
        return false;
    }
    (healthy_peers + 1) * 2 > total
}

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterConfig {
    pub enabled: bool,
    /// "active_standby" | "load_balance"
    pub mode: String,
    pub node_id: String,
    /// 主备模式选主用;数字越大越优先。
    pub priority: i32,
    /// 对端节点地址,如 ["http://10.0.0.2:9090"]
    pub peers: Vec<String>,
    /// 三方仲裁地址(2 节点必填): 任意两节点都可达的 HTTP 端点,
    /// 如路由器/InfluxDB。3 节点以上忽略。
    pub witness_url: Option<String>,
    pub heartbeat_interval_s: u32,
    /// 对端失联超过该秒数视为不健康。
    pub failover_timeout_s: u32,
    /// 主备: 原主恢复后的抢占稳定期(秒)。
    pub preempt_delay_s: u32,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: "active_standby".into(),
            node_id: "node-1".into(),
            priority: 100,
            peers: vec![],
            witness_url: None,
            heartbeat_interval_s: 2,
            failover_timeout_s: 10,
            preempt_delay_s: 30,
        }
    }
}

impl ClusterConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.node_id.trim().is_empty() {
            return Err("节点标识不能为空".into());
        }
        if !matches!(self.mode.as_str(), "active_standby" | "load_balance") {
            return Err("模式必须是 active_standby 或 load_balance".into());
        }
        for p in &self.peers {
            if !(p.starts_with("http://") || p.starts_with("https://")) {
                return Err(format!("对端地址必须以 http(s):// 开头: {p}"));
            }
        }
        // 2 节点(1 个 peer)必须配置仲裁地址。
        if self.peers.len() == 1 && self.witness_url.as_deref().unwrap_or("").is_empty() {
            return Err("两节点集群必须配置仲裁地址(witness_url),否则网络分区时无法防脑裂".into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 状态 DTO(对端心跳报告 / UI 展示共用)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterReport {
    pub enabled: bool,
    pub mode: String,
    pub node_id: String,
    pub priority: i32,
    /// 本节点是否合格(通过仲裁/多数派)。
    pub eligible: bool,
    /// active | standby | member | standalone
    pub role: String,
    /// 当前拥有的子站。
    pub owned_stations: Vec<String>,
    /// 本节点视角下的 peer 状态。
    pub peers: Vec<PeerStatusDto>,
    /// 最近集群事件(切换/隔离/同步)。
    pub events: Vec<ClusterEvent>,
    /// 本节点配置版本号(同步追赶用)。
    pub config_rev: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerStatusDto {
    pub node_id: String,
    pub url: String,
    pub priority: i32,
    pub healthy: bool,
    pub last_seen_ms: i64,
    pub role: String,
    pub eligible: bool,
    pub owned_stations: Vec<String>,
    pub config_rev: i64,
    /// 对端已退出高可用(单机运行)。
    pub left: bool,
}

// ---------------------------------------------------------------------------
// 管理器
// ---------------------------------------------------------------------------

struct PeerState {
    config_rev: i64,
    /// 对端已取消高可用(其报告 enabled=false): 视为已退出成员。
    left: bool,
    node_id: String,
    url: String,
    priority: i32,
    healthy: bool,
    last_seen_ms: i64,
    /// 最近一次从不健康转健康的时间戳(抢占稳定期判定用)。
    healthy_since_ms: i64,
    eligible: bool,
    role: String,
    owned_stations: Vec<String>,
}

/// 集群事件(切换/隔离/同步,环形缓冲供 UI 展示)。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterEvent {
    pub ts: String,
    pub kind: String,
    pub detail: String,
}

pub struct ClusterManager {
    cfg: RwLock<ClusterConfig>,
    peers: RwLock<Vec<PeerState>>,
    eligible: AtomicBool,
    /// 集群已解散(对端取消高可用,本节点解列)。
    dissolved: AtomicBool,
    /// 上一轮评估时的启用状态(启停转换触发全站 reconcile)。
    was_enabled: AtomicBool,
    /// 最近一次不合格→合格的时间戳。
    eligible_since: RwLock<i64>,
    role: RwLock<String>,
    owned: RwLock<HashSet<String>>,
    events: RwLock<std::collections::VecDeque<ClusterEvent>>,
    db: Arc<Database>,
    runtime: Arc<RuntimeManager>,
    /// 节点间互信令牌(复用网关 API 令牌)。
    api_token: String,
    stop_flag: AtomicBool,
    /// 串行化 evaluate（C2：update_config/loop_run/start 并发评估会互相踩配置追赶）。
    evaluate_lock: std::sync::Mutex<()>,
}

impl ClusterManager {
    pub fn new(
        cfg: ClusterConfig,
        db: Arc<Database>,
        runtime: Arc<RuntimeManager>,
        api_token: String,
    ) -> Arc<Self> {
        let cfg_enabled = cfg.enabled;
        Arc::new(Self {
            cfg: RwLock::new(cfg),
            peers: RwLock::new(Vec::new()),
            eligible: AtomicBool::new(true),
            dissolved: AtomicBool::new(false),
            was_enabled: AtomicBool::new(cfg_enabled),
            eligible_since: RwLock::new(0),
            role: RwLock::new("standalone".into()),
            owned: RwLock::new(HashSet::new()),
            events: RwLock::new(std::collections::VecDeque::with_capacity(100)),
            db,
            runtime,
            api_token,
            stop_flag: AtomicBool::new(false),
            evaluate_lock: std::sync::Mutex::new(()),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let cm = self.clone();
        crate::scada_runtime::spawn_task(async move {
            // 启动即评估: 备节点不应在首个心跳周期前短暂拉起链路(双连接)。
            cm.evaluate_async().await;
            cm.loop_run().await;
        });
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn update_config(self: &Arc<Self>, cfg: ClusterConfig) {
        *self.cfg.write().unwrap() = cfg;
        // 触发一轮即时评估(所有权变化立即生效,不等下个心跳)。
        let cm = self.clone();
        crate::scada_runtime::spawn_task(async move {
            cm.evaluate_async().await;
        });
    }

    pub fn config(&self) -> ClusterConfig {
        self.cfg.read().unwrap().clone()
    }

    /// 广播配置转储到全部对端(配置变更后由服务层调用)。
    pub fn broadcast_config(&self, dump: crate::scada_db::ConfigDump) {
        let cfg = self.config();
        if !cfg.enabled || cfg.peers.is_empty() {
            return;
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(5))
            .build();
        let plain = serde_json::to_string(&dump).unwrap_or_default();
        let body = match encrypt_sync_payload(&plain, &self.api_token) {
            Ok(b) => b,
            Err(e) => {
                log::error!("配置同步加密失败,放弃广播: {e}");
                return;
            }
        };
        let token = self.api_token.clone();
        let peers = cfg.peers.clone();
        std::thread::spawn(move || {
            for p in peers {
                let url = format!("{}/api/cluster/config-sync", p.trim_end_matches('/'));
                let mut req = agent.post(&url).set("Content-Type", "text/plain");
                if !token.is_empty() {
                    req = req.set("Authorization", &format!("Bearer {token}"));
                }
                if let Err(e) = req.send_string(&body) {
                    log::warn!("配置同步到 {p} 失败: {e}");
                }
            }
        });
    }

    /// 从对端拉取配置转储(追赶)。
    fn pull_config(&self, peer_url: &str) -> Option<crate::scada_db::ConfigDump> {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(5))
            .build();
        let url = format!("{}/api/cluster/config-dump", peer_url.trim_end_matches('/'));
        let mut req = agent.get(&url);
        if !self.api_token.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.api_token));
        }
        req.call()
            .ok()
            .and_then(|r| r.into_string().ok())
            // P1-13 fail-closed: 解密失败(令牌不符/被篡改)丢弃,不导入。
            .and_then(|b| decrypt_sync_payload(&b, &self.api_token).ok())
            .and_then(|b| serde_json::from_str(&b).ok())
    }

    /// 链路门控: 集群未启用 → 全部允许;启用 → 仅拥有的子站允许。
    pub fn owns(&self, station_id: &str) -> bool {
        let cfg = self.cfg.read().unwrap();
        if !cfg.enabled {
            return true;
        }
        if !self.eligible.load(Ordering::SeqCst) {
            return false;
        }
        if cfg.mode == "active_standby" {
            *self.role.read().unwrap() == "active"
        } else {
            self.owned.read().unwrap().contains(station_id)
        }
    }

    /// 应用对端报告(对端 /api/cluster/status 返回的 ClusterReport)。
    pub fn apply_peer_heartbeat(&self, url: &str, rep: ClusterReport) {
        let now = chrono::Utc::now().timestamp_millis();
        let mut peers = self.peers.write().unwrap();
        let mut found = false;
        let mut recovered = false;
        for p in peers.iter_mut() {
            if p.url == url {
                if !p.healthy {
                    recovered = true;
                }
                p.node_id = rep.node_id.clone();
                p.priority = rep.priority;
                p.healthy = true;
                p.last_seen_ms = now;
                if recovered {
                    p.healthy_since_ms = now;
                }
                p.eligible = rep.eligible;
                p.role = rep.role.clone();
                p.owned_stations = rep.owned_stations.clone();
                p.config_rev = rep.config_rev;
                p.left = !rep.enabled;
                found = true;
            }
        }
        if !found {
            peers.push(PeerState {
                config_rev: rep.config_rev,
                left: !rep.enabled,
                node_id: rep.node_id.clone(),
                url: url.to_string(),
                priority: rep.priority,
                healthy: true,
                last_seen_ms: now,
                healthy_since_ms: now,
                eligible: rep.eligible,
                role: rep.role,
                owned_stations: rep.owned_stations,
            });
        }
        if recovered {
            self.push_event("peer_recovered", &format!("对端 {} 恢复在线", rep.node_id.clone()));
        }
    }

    fn mark_unhealthy(&self, url: &str) {
        let mut peers = self.peers.write().unwrap();
        for p in peers.iter_mut() {
            if p.url == url && p.healthy {
                p.healthy = false;
                p.eligible = false;
                self.push_event("peer_lost", &format!("对端 {} 失联", p.node_id));
            }
        }
    }

    pub fn push_event(&self, kind: &str, detail: &str) {
        let mut evs = self.events.write().unwrap();
        if evs.len() >= 100 {
            evs.pop_front();
        }
        let ev = ClusterEvent {
            ts: chrono::Utc::now().to_rfc3339(),
            kind: kind.to_string(),
            detail: detail.to_string(),
        };
        log::info!("[cluster] {kind}: {}", ev.detail);
        evs.push_back(ev.clone());
        // 推送到 WS 事件流(前端实时展示)。
        let _ = self.runtime.emit_event(&crate::scada_runtime::ScadaEvent::ClusterEvent { ev });
    }

    /// 对端 HTTP GET(带令牌),用于状态聚合/详情代理。
    pub fn http_get(&self, peer_url: &str, path: &str) -> Result<String, String> {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(5))
            .build();
        let url = format!("{}{}", peer_url.trim_end_matches('/'), path);
        let mut req = agent.get(&url);
        if !self.api_token.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.api_token));
        }
        req.call()
            .map_err(|e| format!("对端请求失败: {e}"))?
            .into_string()
            .map_err(|e| e.to_string())
    }

    /// 对端 HTTP POST JSON(带令牌),用于遥控/总召等操作代理。
    pub fn http_post_json(&self, peer_url: &str, path: &str, body: &str) -> Result<String, String> {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(8))
            .build();
        let url = format!("{}{}", peer_url.trim_end_matches('/'), path);
        let mut req = agent.post(&url).set("Content-Type", "application/json");
        if !self.api_token.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.api_token));
        }
        req.send_string(body)
            .map_err(|e| format!("对端请求失败: {e}"))?
            .into_string()
            .map_err(|e| e.to_string())
    }

    /// 查找拥有指定子站的对端 URL(代理目标)。
    pub fn owner_peer_of(&self, station_id: &str) -> Option<String> {
        self.peers
            .read()
            .unwrap()
            .iter()
            .find(|p| p.healthy && p.owned_stations.iter().any(|s| s == station_id))
            .map(|p| p.url.clone())
    }

    /// 机器令牌(节点间互信)。
    pub fn api_token(&self) -> String {
        self.api_token.clone()
    }

    pub fn report(&self) -> ClusterReport {
        let cfg = self.cfg.read().unwrap().clone();
        let now = chrono::Utc::now().timestamp_millis();
        let peers = self
            .peers
            .read()
            .unwrap()
            .iter()
            .map(|p| PeerStatusDto {
                node_id: p.node_id.clone(),
                url: p.url.clone(),
                priority: p.priority,
                healthy: p.healthy,
                last_seen_ms: p.last_seen_ms,
                role: p.role.clone(),
                eligible: p.eligible,
                owned_stations: p.owned_stations.clone(),
                config_rev: p.config_rev,
                left: p.left,
            })
            .collect::<Vec<_>>();
        let _ = now;
        ClusterReport {
            enabled: cfg.enabled,
            mode: cfg.mode,
            node_id: cfg.node_id,
            priority: cfg.priority,
            eligible: self.eligible.load(Ordering::SeqCst),
            role: self.role.read().unwrap().clone(),
            owned_stations: self.owned.read().unwrap().iter().cloned().collect(),
            peers,
            events: self.events.read().unwrap().iter().cloned().collect(),
            config_rev: self.db.config_revision(),
        }
    }

    // -----------------------------------------------------------------------
    // 心跳主循环
    // -----------------------------------------------------------------------

    async fn loop_run(self: Arc<Self>) {
        loop {
            if self.stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let secs = self.cfg.read().unwrap().heartbeat_interval_s.max(1) as u64;
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            self.evaluate_async().await;
        }
    }

    /// 异步外壳:同步主体(心跳 HTTP/仲裁/配置拉取/SQLite 导入)整体移入
    /// `spawn_blocking`,避免占死 tokio worker 阻塞协议路径(P1-6)。
    async fn evaluate_async(self: &Arc<Self>) {
        let this = self.clone();
        let _ = tokio::task::spawn_blocking(move || this.evaluate()).await;
    }

    fn evaluate(self: &Arc<Self>) {
        // C2：同一时刻只允许一轮评估（拉取/导入/所有权切换），避免并发评估交错。
        let _eval_guard = match self.evaluate_lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let cfg = self.config();
        let enabled_now = cfg.enabled;
        let transition = enabled_now != self.was_enabled.load(Ordering::SeqCst);
        self.was_enabled.store(enabled_now, Ordering::SeqCst);
        if !cfg.enabled {
            self.eligible.store(true, Ordering::SeqCst);
            *self.role.write().unwrap() = "standalone".to_string();
            self.owned.write().unwrap().clear();
            // 启停转换: 门控放开/收紧,全站 reconcile 让链路按新门控启停。
            if transition {
                log::info!("高可用已取消: 本节点转单机,全站链路按单机模式恢复");
                if let Ok(list) = self.db.list_stations() {
                    for st in list {
                        self.runtime.reconcile(&st.station_id);
                    }
                }
            }
            return;
        }

        // ---- 1. 心跳对端 ----
        let interval = cfg.heartbeat_interval_s.max(1) as u64;
        let timeout = cfg.failover_timeout_s.max(3) as i64 * 1000;
        let now = chrono::Utc::now().timestamp_millis();
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(3))
            .build();
        let peer_urls = cfg.peers.clone();
        for url in &peer_urls {
            let hb_url = format!("{}/api/cluster/status", url.trim_end_matches('/'));
            let mut req = agent.get(&hb_url);
            if !self.api_token.is_empty() {
                req = req.set("Authorization", &format!("Bearer {}", self.api_token));
            }
            match req.call() {
                Ok(resp) => {
                    if let Ok(body) = resp.into_string() {
                        if let Ok(hb) = serde_json::from_str::<ClusterReport>(&body) {
                            self.apply_peer_heartbeat(url, hb);
                        } else {
                            log::warn!("心跳解析失败 {url}: {}", &body[..body.len().min(120)]);
                            self.mark_unhealthy(url);
                        }
                    } else {
                        log::warn!("心跳响应读取失败 {url}");
                        self.mark_unhealthy(url);
                    }
                }
                Err(e) => {
                    log::warn!("心跳请求失败 {url}: {e}");
                    self.mark_unhealthy(url);
                }
            }
        }
        // 超时判死。
        {
            let mut peers = self.peers.write().unwrap();
            for p in peers.iter_mut() {
                if p.healthy && now - p.last_seen_ms > timeout {
                    p.healthy = false;
                    p.eligible = false;
                }
            }
        }

        // ---- 2. 合格性(仲裁) ----
        // 解列判定: 任一健康对端已取消高可用(单机采集) → 本集群解散,
        // 全体成员解列停止采集,避免与单机节点双采集。
        let dissolved = {
            let peers = self.peers.read().unwrap();
            peers.iter().any(|p| p.healthy && p.left)
        };
        let was_dissolved = self.dissolved.load(Ordering::SeqCst);
        if dissolved && !was_dissolved {
            self.push_event("cluster_dissolved", "对端已取消高可用,本节点解列(停止采集)");
        } else if !dissolved && was_dissolved {
            self.push_event("unfenced", "高可用恢复,本节点重新参与选举");
        }
        self.dissolved.store(dissolved, Ordering::SeqCst);
        let healthy_peers = self.peers.read().unwrap().iter().filter(|p| p.healthy).count();
        let total = 1 + peer_urls.len();
        let eligible = if dissolved {
            false
        } else if total <= 2 {
            // 2 节点: 必须能到达仲裁地址。
            match cfg.witness_url.as_deref() {
                Some(w) if !w.is_empty() => {
                    let mut req = agent.get(w.trim_end_matches('/'));
                    if !self.api_token.is_empty() {
                        req = req.set("Authorization", &format!("Bearer {}", self.api_token));
                    }
                    req.call().is_ok()
                }
                _ => {
                    log::warn!("两节点集群未配置仲裁地址,按合格处理(存在脑裂风险)");
                    true
                }
            }
        } else {
            // 3+: 多数派(严格过半,偶数节点不脑裂)。
            is_eligible(healthy_peers, total)
        };
        let was_eligible = self.eligible.load(Ordering::SeqCst);
        if eligible && !was_eligible {
            *self.eligible_since.write().unwrap() = now;
            self.push_event("unfenced", "本节点恢复合格(仲裁通过)");
        } else if !eligible && was_eligible {
            *self.eligible_since.write().unwrap() = 0;
            self.push_event("fenced", "本节点被隔离(仲裁失败),停止采集");
        }
        self.eligible.store(eligible, Ordering::SeqCst);

        // ---- 3. 角色与所有权 ----
        let stations: Vec<String> = self
            .db
            .list_stations()
            .map(|v| v.into_iter().map(|s| s.station_id).collect())
            .unwrap_or_default();
        let prev_owned = self.owned.read().unwrap().clone();

        let new_owned: HashSet<String> = if !eligible {
            HashSet::new()
        } else if cfg.mode == "active_standby" {
            // 候选 = 本节点 + 健康且合格的对端,优先级最高者。
            let mut best_prio = cfg.priority;
            let mut best_id = cfg.node_id.clone();
            let mut best_is_self = true;
            for p in self
                .peers
                .read()
                .unwrap()
                .iter()
                .filter(|p| p.healthy && p.eligible)
            {
                if p.priority > best_prio || (p.priority == best_prio && p.node_id < best_id) {
                    best_prio = p.priority;
                    best_id = p.node_id.clone();
                    best_is_self = false;
                }
            }
            let i_am_active = *self.role.read().unwrap() == "active";
            // 现活跃者仍健康?(本节点活跃=真;否则看对端角色)
            let incumbent_alive = if i_am_active {
                true
            } else {
                self.peers
                    .read()
                    .unwrap()
                    .iter()
                    .any(|p| p.role == "active" && p.healthy)
            };
            let mut take_over = best_is_self;
            if take_over != i_am_active {
                // 现活跃者仍健康 → 新候选须满足稳定期(防抖动)。
                if incumbent_alive {
                    let stable_ms = if best_is_self {
                        *self.eligible_since.read().unwrap()
                    } else {
                        self.peers
                            .read()
                            .unwrap()
                            .iter()
                            .find(|p| p.node_id == best_id)
                            .map(|p| p.healthy_since_ms)
                            .unwrap_or(0)
                    };
                    let delay = cfg.preempt_delay_s.max(0) as i64 * 1000;
                    if stable_ms <= 0 || now - stable_ms < delay {
                        take_over = i_am_active; // 保持现状,等下一轮
                    }
                }
            }
            if take_over != i_am_active {
                self.push_event(
                    if take_over { "promoted_to_active" } else { "demoted_to_standby" },
                    &format!("角色切换: {}", if take_over { "升主,接管全部子站" } else { "退热备,停止链路" }),
                );
            }
            if take_over {
                *self.role.write().unwrap() = "active".to_string();
                stations.iter().cloned().collect()
            } else {
                *self.role.write().unwrap() = "standby".to_string();
                HashSet::new()
            }
        } else {
            // 负载均衡: hash(station_id) % 合格节点数。
            *self.role.write().unwrap() = "member".to_string();
            let mut members: Vec<String> = vec![cfg.node_id.clone()];
            members.extend(
                self.peers
                    .read()
                    .unwrap()
                    .iter()
                    .filter(|p| p.healthy && p.eligible)
                    .map(|p| p.node_id.clone()),
            );
            members.sort();
            let idx = members.iter().position(|m| *m == cfg.node_id).unwrap_or(0);
            let n = members.len().max(1);
            stations
                .iter()
                .filter(|s| (hash_station(s) % n as u64) as usize == idx)
                .cloned()
                .collect()
        };
        *self.owned.write().unwrap() = new_owned.clone();

        // ---- 3.5 配置追赶: 对端 revision 更高 → 拉取导入 ----
        let local_rev = self.db.config_revision();
        let best_peer = self
            .peers
            .read()
            .unwrap()
            .iter()
            .filter(|p| p.healthy && p.config_rev > local_rev)
            .max_by_key(|p| p.config_rev)
            .map(|p| (p.url.clone(), p.config_rev));
        if let Some((url, rev)) = best_peer {
            log::info!("配置落后(本地 {local_rev} < 对端 {rev}),从 {url} 追赶");
            if let Some(dump) = self.pull_config(&url) {
                // C2：比较与导入在 DB 同锁/同事务内完成；慢拉取返回旧 dump 时不会覆盖
                // 期间已同步的更新配置。
                match self.db.import_config_if_newer(&dump) {
                    Ok(true) => {
                        self.push_event("config_synced", &format!("配置同步自 {url} (rev {})", dump.revision));
                        // 全站 reconcile 应用新配置；导入可能恢复之前删除的同 id 子站，
                        // 先解除删除墓碑（C3）。
                        self.runtime.clear_removed_all();
                        if let Ok(list) = self.db.list_stations() {
                            for st in list {
                                self.runtime.reconcile(&st.station_id);
                            }
                        }
                    }
                    Ok(false) => {
                        log::info!(
                            "忽略过期配置 dump (rev {} <= 本地 {}；拉取期间可能已有更新同步)",
                            dump.revision, self.db.config_revision()
                        );
                    }
                    Err(e) => log::error!("导入配置失败: {e}"),
                }
            }
        }

        // ---- 4. 所有权变化 → 触发对应子站 reconcile ----
        let changed: Vec<String> = prev_owned
            .symmetric_difference(&new_owned)
            .cloned()
            .collect();
        if !changed.is_empty() {
            log::info!("集群所有权变化: {:?} (role={})", changed, self.role.read().unwrap());
            for sid in changed {
                self.runtime.reconcile(&sid);
            }
        }
        let _ = interval;
    }
}

// ---------------------------------------------------------------------------
// 同步负载加密: AES-256-GCM,密钥 = SHA256(SCADA_GATEWAY_TOKEN)。
// 节点间共享同一令牌,无需证书体系;令牌为空(未启用机器通道)时明文。
// ---------------------------------------------------------------------------

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use sha2::{Digest, Sha256};

fn sync_key(token: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"scada-cluster-sync-v1");
    h.update(token.as_bytes());
    h.finalize().into()
}

/// 加密同步负载 → base64(nonce || ciphertext)。令牌为空返回原文(不加密)。
/// P1-13: 加密失败不再回退明文,返回 Err(fail-closed)。
pub fn encrypt_sync_payload(plaintext: &str, token: &str) -> Result<String, String> {
    if token.is_empty() {
        return Ok(plaintext.to_string());
    }
    let cipher = Aes256Gcm::new_from_slice(&sync_key(token)).expect("key size");
    let nonce_bytes: [u8; 12] = rand::random();
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
        .map_err(|e| format!("同步负载加密失败: {e}"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

/// 解密同步负载。输入明文(令牌为空时)或 base64 密文。
/// P1-13: 解密失败/base64 失败/过短一律返回 Err,不再回退原文解析(fail-closed),
/// 防止被篡改或伪造的负载被当作合法配置导入。
pub fn decrypt_sync_payload(payload: &str, token: &str) -> Result<String, String> {
    if token.is_empty() {
        return Ok(payload.to_string());
    }
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|e| format!("同步负载 base64 解码失败: {e}"))?;
    if raw.len() < 12 {
        return Err(format!("同步负载过短({} 字节,需 ≥12)", raw.len()));
    }
    let cipher = Aes256Gcm::new_from_slice(&sync_key(token)).expect("key size");
    let (nonce_bytes, ct) = raw.split_at(12);
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ct)
        .map(|pt| String::from_utf8_lossy(&pt).to_string())
        .map_err(|e| format!("同步负载解密失败(令牌不一致或被篡改): {e}"))
}

/// 稳定哈希(FNV-1a),所有节点对同一 station_id 得出相同结果。
fn hash_station(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 从 DB 设置读取集群配置。
pub fn load_cluster_config(db: &Database) -> ClusterConfig {
    db.get_setting("cluster_config")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_distributes() {
        let h1 = hash_station("RTU001");
        let h2 = hash_station("RTU001");
        assert_eq!(h1, h2, "同站哈希应稳定");
        // 简单分布检查: 100 个站 hash % 3 应覆盖 0/1/2。
        let mut buckets = [0usize; 3];
        for i in 0..100 {
            buckets[(hash_station(&format!("ST{i:03}")) % 3) as usize] += 1;
        }
        assert!(buckets.iter().all(|&b| b > 0), "分布应覆盖全部桶: {buckets:?}");
    }

    #[test]
    fn two_node_cluster_requires_witness() {
        let mut cfg = ClusterConfig::default();
        cfg.enabled = true;
        cfg.peers = vec!["http://10.0.0.2:9090".into()];
        assert!(cfg.validate().is_err(), "2 节点无仲裁地址应拒绝");
        cfg.witness_url = Some("http://192.168.1.1".into());
        assert!(cfg.validate().is_ok());
        cfg.peers.push("http://10.0.0.3:9090".into());
        cfg.witness_url = None;
        assert!(cfg.validate().is_ok(), "3 节点无需仲裁地址");
    }

    #[test]
    fn ownership_gating_when_disabled_allows_all() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let rt = crate::scada_runtime::RuntimeManager::new(db.clone());
        let cm = ClusterManager::new(ClusterConfig::default(), db, rt, String::new());
        assert!(cm.owns("RTU001"), "集群未启用应全部放行");
        assert_eq!(cm.report().role, "standalone");
    }

    /// P0-2 回归: 严格多数派公式全矩阵(2..=6 节点)。
    /// 偶数节点必须"过半数"而非"≥半数",2|2 分区两侧均不合格。
    #[test]
    fn strict_majority_matrix_2_to_6_nodes() {
        // 合格所需最小健康对端数(含本节点后须 > total/2)。
        let required = [1usize, 1, 2, 2, 3]; // total = 2..=6
        for (i, total) in (2usize..=6).enumerate() {
            for h in 0..total {
                let expect = h >= required[i];
                assert_eq!(
                    is_eligible(h, total),
                    expect,
                    "total={total} healthy_peers={h} 应为 {expect}"
                );
            }
        }
        // 4 节点 2|2 分区: 两侧均只有 1 个健康对端 → 两侧都不合格(不脑裂)。
        assert!(!is_eligible(1, 4), "4 节点 2|2 分区,两侧均不应合格");
        // 6 节点 3|3 分区: 两侧均不合格。
        assert!(!is_eligible(2, 6), "6 节点 3|3 分区,两侧均不应合格");
        // 边界: 恰好过半 → 合格。
        assert!(is_eligible(1, 3), "3 节点自身+1 对端=2>1.5 应合格");
        assert!(is_eligible(2, 4), "4 节点自身+2 对端=3>2 应合格");
        assert!(!is_eligible(0, 2), "2 节点仅自身不应合格");
        assert!(!is_eligible(0, 0), "空集群不应合格");
    }
}

impl ClusterManager {
    /// 当前拥有的子站集合。
    pub fn owned_stations(&self) -> HashSet<String> {
        self.owned.read().unwrap().clone()
    }
}

    #[test]
    fn sync_payload_encrypt_roundtrip() {
        let plain = r#"{"revision":1,"influx_config":"{\"password\":\"secret\"}"}"#;
        // 有令牌: 密文往返
        let enc = encrypt_sync_payload(plain, "shared-token").unwrap();
        assert_ne!(enc, plain, "有令牌时应加密");
        assert!(!enc.contains("secret"), "密文不得含明文凭据");
        assert_eq!(decrypt_sync_payload(&enc, "shared-token").unwrap(), plain);
        // 令牌不一致: 解密失败返回 Err,不再回退原文(P1-13 fail-closed)。
        assert!(decrypt_sync_payload(&enc, "other-token").is_err(), "令牌不符必须拒绝");
        // base64 损坏 / 过短同样 Err。
        assert!(decrypt_sync_payload("!!!not-base64!!!", "shared-token").is_err());
        assert!(decrypt_sync_payload("AA==", "shared-token").is_err(), "过短负载必须拒绝");
        // 无令牌: 明文直通(空令牌本批保持兼容,路由层另行拒绝未启用集群)。
        assert_eq!(encrypt_sync_payload(plain, "").unwrap(), plain);
        assert_eq!(decrypt_sync_payload(plain, "").unwrap(), plain);
    }

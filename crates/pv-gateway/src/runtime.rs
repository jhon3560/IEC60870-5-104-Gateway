//! 运行时：采集轮询、状态聚合、命令执行、云端/Web 共享数据。
use crate::config::{Config, RegisterMap, TransportConfig};
use crate::control::*;
use crate::modbus::ModbusClient;
use crate::sim::{spawn_simulator, SimPlant};
use crate::state::*;
use crate::storage::Storage;
use chrono::Utc;
use rand::Rng;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub struct Runtime {
    pub config: Config,
    pub token: String,
    pub state: RwLock<StationState>,
    pub storage: Arc<Storage>,
    pub clients: HashMap<String, Arc<ModbusClient>>,
    pub sim: Option<Arc<SimPlant>>,
    sim_handles: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    pub dispatch_status: RwLock<DispatchStatus>,
    pub cloud_status: RwLock<CloudStatus>,
    pub command_busy: AtomicBool,
    dispatch_lock_until_ms: AtomicI64,
    last_history_ms: AtomicI64,
    last_prune_ms: AtomicI64,
    pub started_ms: i64,
    pub modbus_bus: tokio::sync::Mutex<()>,
    pub dispatch_notify: Notify,
    pub event_tx: broadcast::Sender<EventRecord>,
}

struct BusyGuard<'a>(&'a AtomicBool);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Runtime {
    pub async fn new(config: Config) -> Result<Arc<Self>, String> {
        let warns = config.validate()?;
        for w in &warns {
            log::warn!("{w}");
        }
        let storage = Arc::new(Storage::open(
            &config.storage.path,
            config.storage.retention_days,
        )?);
        let state = StationState::new(&config);
        let mut sim = None;
        let mut sim_handles = Vec::new();
        let mut sim_addr = None;
        if config.simulation.enabled {
            let specs: Vec<(String, u8, f64, RegisterMap)> = config
                .inverters
                .iter()
                .map(|i| {
                    (
                        i.id.clone(),
                        i.unit_id,
                        i.capacity_kw,
                        i.register_map.clone(),
                    )
                })
                .collect();
            let plant = SimPlant::new(&config.simulation, &specs);
            let (addr, srv, ticker) = spawn_simulator(
                plant.clone(),
                &config.simulation.bind,
                config.simulation.port,
            )
            .await?;
            log::info!("内置模拟器已启动: {addr} ({} 台逆变器)", specs.len());
            sim = Some(plant);
            sim_handles.push(srv);
            sim_handles.push(ticker);
            sim_addr = Some(addr);
        }
        let mut clients = HashMap::new();
        for inv in &config.inverters {
            let mut transport = inv.transport.clone();
            // 演示/联调安全网：模拟器启用且逆变器配本机 TCP 时，自动指向模拟器实际地址，
            // 避免端口改错时误连旧进程或真实设备。
            if let (Some(addr), TransportConfig::Tcp { address, .. }) = (sim_addr, &inv.transport) {
                if address == "127.0.0.1"
                    || address == "localhost"
                    || address == &config.simulation.bind
                {
                    transport = TransportConfig::Tcp {
                        address: addr.ip().to_string(),
                        port: addr.port(),
                    };
                }
            }
            clients.insert(
                inv.id.clone(),
                Arc::new(ModbusClient::new(
                    transport,
                    Duration::from_millis(config.polling.timeout_ms),
                )),
            );
        }
        let token = if config.web.auth_token.trim().is_empty() {
            let mut rng = rand::rng();
            let s: String = (0..32)
                .map(|_| {
                    let chars = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
                    chars[rng.random_range(0..chars.len())] as char
                })
                .collect();
            s
        } else {
            config.web.auth_token.clone()
        };
        let (event_tx, _) = broadcast::channel(256);
        let now = now_ms();
        let st = StationState::new(&config);
        let cap = st.capacity_kw;
        let rt = Arc::new(Self {
            dispatch_status: RwLock::new(DispatchStatus {
                enabled: config.dispatch.enabled,
                bind: config.dispatch.bind.clone(),
                port: config.dispatch.port,
                connections: 0,
                apn: config.dispatch.apn.clone(),
                last_sync_ms: now,
            }),
            cloud_status: RwLock::new(CloudStatus {
                mode: config.cloud.mode.clone(),
                connected: false,
                published: 0,
                last_publish_ms: 0,
                last_error: None,
                apn: config.cloud.apn.clone(),
                topic_prefix: config.cloud.topic_prefix.clone(),
            }),
            token,
            state: RwLock::new(state),
            storage,
            clients,
            sim,
            sim_handles: Mutex::new(sim_handles),
            config,
            command_busy: AtomicBool::new(false),
            dispatch_lock_until_ms: AtomicI64::new(0),
            last_history_ms: AtomicI64::new(0),
            last_prune_ms: AtomicI64::new(now),
            started_ms: now,
            modbus_bus: tokio::sync::Mutex::new(()),
            dispatch_notify: Notify::new(),
            event_tx,
        });
        let _ = cap;
        rt.record_event(
            "info",
            "startup",
            format!(
                "pv-gateway 启动：{}（{} 台逆变器）",
                rt.config.station.name,
                rt.config.inverters.len()
            ),
            None,
        );
        let _ = rt.storage.prune(now);
        Ok(rt)
    }

    pub fn record_event(
        &self,
        level: &str,
        kind: &str,
        message: impl Into<String>,
        data: Option<Value>,
    ) {
        let e = EventRecord {
            ts: now_ms(),
            level: level.into(),
            kind: kind.into(),
            message: message.into(),
            data,
        };
        let _ = self.storage.insert_event(&e);
        let _ = self.event_tx.send(e);
    }

    pub fn audit(
        &self,
        source: &str,
        actor: &str,
        action: &str,
        target: &str,
        detail: &str,
        result: &str,
    ) {
        let _ = self.storage.insert_audit(&AuditRecord {
            ts: now_ms(),
            source: source.into(),
            actor: actor.into(),
            action: action.into(),
            target: target.into(),
            detail: detail.into(),
            result: result.into(),
        });
    }

    pub fn dispatch_lock_active(&self) -> bool {
        self.dispatch_lock_until_ms.load(Ordering::SeqCst) > now_ms()
    }

    /// 遍历所有逆变器，读取 Modbus 并更新状态；返回本轮错误数。
    pub async fn poll_once(&self) -> usize {
        let _bus = self.modbus_bus.lock().await;
        let mut results: Vec<(String, Result<Vec<u16>, String>)> = Vec::new();
        for inv in &self.config.inverters {
            let client = match self.clients.get(&inv.id) {
                Some(c) => c.clone(),
                None => continue,
            };
            let (lo, span) = inv.register_map.read_span();
            let mut last_err = None;
            let mut regs = Vec::new();
            for attempt in 0..=(self.config.polling.retries) {
                match client
                    .read_registers(inv.unit_id, inv.register_map.read_fc, lo, span)
                    .await
                {
                    Ok(r) => {
                        regs = r;
                        last_err = None;
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e.to_string());
                        if attempt < self.config.polling.retries {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
            match last_err {
                None => results.push((inv.id.clone(), Ok(regs))),
                Some(e) => results.push((inv.id.clone(), Err(e))),
            }
        }
        let now = now_ms();
        let mut events: Vec<EventRecord> = Vec::new();
        {
            let mut st = self.state.write().unwrap();
            let mut any_error = None;
            let offline_after = self.config.polling.offline_after_failures.max(1);
            for (id, res) in results {
                let cfg = match self.config.inverters.iter().find(|i| i.id == id) {
                    Some(c) => c,
                    None => continue,
                };
                let inv = match st.inv_mut(&id) {
                    Some(i) => i,
                    None => continue,
                };
                let prev_status = inv.status.clone();
                match res {
                    Ok(regs) => {
                        let prev_online = inv.online;
                        match parse_readings(&cfg.register_map, &regs, inv) {
                            Ok(()) => {
                                inv.online = true;
                                inv.comm_failures = 0;
                                inv.last_seen_ms = now;
                                inv.last_error = None;
                                if !prev_online {
                                    events.push(EventRecord {
                                        ts: now,
                                        level: "info".into(),
                                        kind: "comm".into(),
                                        message: format!("{} 通信恢复", id),
                                        data: None,
                                    });
                                }
                                if inv.status != prev_status {
                                    let lvl = if inv.status == "fault" {
                                        "alarm"
                                    } else {
                                        "info"
                                    };
                                    events.push(EventRecord {
                                        ts: now,
                                        level: lvl.into(),
                                        kind: "status".into(),
                                        message: format!("{} 状态变为 {}", id, inv.status),
                                        data: None,
                                    });
                                }
                            }
                            Err(e) => {
                                inv.comm_failures += 1;
                                inv.last_error = Some(e.clone());
                                if inv.comm_failures >= offline_after {
                                    inv.online = false;
                                    inv.status = "offline".into();
                                }
                                any_error = Some(e);
                            }
                        }
                    }
                    Err(e) => {
                        inv.comm_failures += 1;
                        inv.last_error = Some(e.clone());
                        if inv.last_seen_ms == 0 {
                            inv.status = "offline".into();
                        }
                        if inv.comm_failures >= offline_after
                            && (inv.online || inv.status != "offline")
                        {
                            inv.online = false;
                            inv.status = "offline".into();
                            events.push(EventRecord {
                                ts: now,
                                level: "alarm".into(),
                                kind: "comm".into(),
                                message: format!(
                                    "{} 通信失败（{} 次）: {e}",
                                    id, inv.comm_failures
                                ),
                                data: None,
                            });
                        }
                        any_error = Some(e);
                    }
                }
            }
            st.last_poll_ms = now;
            st.poll_count += 1;
            st.last_comm_error = any_error;
            if st.poll_count == 1 || st.last_poll_ms == 0 {
                // no-op
            }
        }
        for e in events {
            let _ = self.storage.insert_event(&e);
            let _ = self.event_tx.send(e);
        }
        // 历史落库（聚合 + 每台逆变器）
        let hist_due = now - self.last_history_ms.load(Ordering::SeqCst)
            >= self.config.polling.history_interval_ms as i64;
        if hist_due {
            let st = self.state.read().unwrap();
            let totals = st.totals();
            let agg = HistoryRow {
                ts: now,
                active_power_kw: totals.total_active_kw,
                reactive_power_kvar: totals.total_reactive_kvar,
                voltage_v: if !st.inverters.is_empty() {
                    st.inverters.iter().map(|i| i.voltage_v).sum::<f64>()
                        / st.inverters.len() as f64
                } else {
                    0.0
                },
                current_a: st.inverters.iter().map(|i| i.current_a).sum(),
                power_factor: totals.total_power_factor,
                energy_total_kwh: totals.total_energy_kwh,
            };
            let _ = self.storage.insert_history(now, "station", &agg);
            for i in &st.inverters {
                let row = HistoryRow {
                    ts: now,
                    active_power_kw: i.active_power_kw,
                    reactive_power_kvar: i.reactive_power_kvar,
                    voltage_v: i.voltage_v,
                    current_a: i.current_a,
                    power_factor: i.power_factor,
                    energy_total_kwh: i.energy_total_kwh,
                };
                let _ = self.storage.insert_history(now, &i.id, &row);
            }
            self.last_history_ms.store(now, Ordering::SeqCst);
        }
        if now - self.last_prune_ms.load(Ordering::SeqCst) >= 3_600_000 {
            let _ = self.storage.prune(now);
            self.last_prune_ms.store(now, Ordering::SeqCst);
        }
        self.dispatch_notify.notify_one();
        self.state.read().unwrap().last_comm_error.is_some() as usize
    }

    /// 控制预检（同步；供 104 守卫与命令执行前调用）。
    pub fn precheck_control(
        &self,
        source: &CommandSource,
        action: &ControlAction,
        target: &Target,
        is_select: bool,
    ) -> Result<(), String> {
        let st = self.state.read().unwrap();
        if st.maintenance {
            return Err("终端处于维护状态，禁止控制".into());
        }
        if self.command_busy.load(Ordering::SeqCst) {
            return Err("已有控制命令正在执行".into());
        }
        match source {
            CommandSource::Dispatch => {
                if st.mode != "remote" {
                    return Err("终端处于就地模式，拒绝调度控制".into());
                }
                if !self.config.dispatch.enabled {
                    return Err("调度通道未启用".into());
                }
            }
            CommandSource::Local => {
                if !self.config.control.local_enabled {
                    return Err("本地面板控制已禁用".into());
                }
                if st.mode == "remote" && self.dispatch_lock_active() {
                    return Err("调度控制锁定中（可切换就地模式或稍后重试）".into());
                }
            }
            CommandSource::Cloud => {
                if !self.config.control.cloud_enabled || !self.config.cloud.control_enabled {
                    return Err("云端远控未启用".into());
                }
                if st.mode != "remote" {
                    return Err("终端处于就地模式，拒绝云端控制".into());
                }
                if self.dispatch_lock_active() {
                    return Err("调度控制锁定中，云端控制暂不可用".into());
                }
            }
        }
        let target_cap = match target {
            Target::Station => {
                let eligible: Vec<&InverterState> = st
                    .inverters
                    .iter()
                    .filter(|i| i.online && !i.fault)
                    .collect();
                if eligible.is_empty() {
                    return Err("无在线且无故障的逆变器".into());
                }
                eligible.iter().map(|i| i.capacity_kw).sum::<f64>()
            }
            Target::Inverter(id) => {
                let i = st.inv(id).ok_or_else(|| format!("逆变器不存在: {id}"))?;
                if !i.online {
                    return Err(format!("{id} 离线，禁止控制"));
                }
                if i.fault {
                    return Err(format!("{id} 故障，禁止控制"));
                }
                i.capacity_kw
            }
        };
        if matches!(action, ControlAction::Start | ControlAction::Stop) {
            let _ = is_select;
            return Ok(());
        }
        validate_value(action, target_cap, target_cap * 0.6, 0.8)?;
        Ok(())
    }

    /// 执行一条控制命令（本地/云/调度统一入口；串行化，含防误、回读、审计、事件）。
    pub async fn execute_command(
        self: &Arc<Self>,
        req: CommandRequest,
    ) -> Result<CommandRecord, String> {
        let id = if req.id.trim().is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            req.id.clone()
        };
        let priority = match req.source {
            CommandSource::Dispatch => self.config.control.dispatch_priority,
            CommandSource::Local => self.config.control.local_priority,
            CommandSource::Cloud => self.config.control.cloud_priority,
        };
        let mut rec = CommandRecord {
            id: id.clone(),
            ts: now_ms(),
            finished_ts: None,
            source: req.source.as_str().into(),
            action: req.action.name().into(),
            target: req.target.label(),
            value: req.action.value(),
            priority,
            state: "pending".into(),
            message: String::new(),
        };
        let _ = self.storage.upsert_command(&rec);
        if let Err(e) = self.precheck_control(&req.source, &req.action, &req.target, false) {
            rec.state = "rejected".into();
            rec.finished_ts = Some(now_ms());
            rec.message = e.clone();
            let _ = self.storage.upsert_command(&rec);
            self.audit(
                req.source.as_str(),
                &req.actor,
                req.action.name(),
                &req.target.label(),
                &format!("rejected: {e}"),
                "rejected",
            );
            self.record_event(
                "warn",
                "command",
                format!(
                    "命令被拒绝（{} {}）: {e}",
                    req.source.as_str(),
                    req.action.name()
                ),
                None,
            );
            return Err(e);
        }
        if self
            .command_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            rec.state = "rejected".into();
            rec.finished_ts = Some(now_ms());
            rec.message = "已有控制命令正在执行".into();
            let _ = self.storage.upsert_command(&rec);
            return Err(rec.message);
        }
        let _guard = BusyGuard(&self.command_busy);
        rec.state = "executing".into();
        let _ = self.storage.upsert_command(&rec);
        let timeout = Duration::from_millis(self.config.control.command_timeout_ms.max(1000));
        let res = tokio::time::timeout(timeout, self.execute_action_inner(&req)).await;
        let outcome = match res {
            Ok(Ok(msg)) => Ok(msg),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(format!("命令执行超时（{}ms）", timeout.as_millis())),
        };
        let now = now_ms();
        rec.finished_ts = Some(now);
        match outcome {
            Ok(msg) => {
                rec.state = "succeeded".into();
                rec.message = msg.clone();
                {
                    let mut st = self.state.write().unwrap();
                    st.last_command_failed = false;
                    st.last_command_message = Some(msg.clone());
                }
                if req.source == CommandSource::Dispatch
                    && self.config.control.dispatch_lock_seconds > 0
                {
                    self.dispatch_lock_until_ms.store(
                        now + self.config.control.dispatch_lock_seconds as i64 * 1000,
                        Ordering::SeqCst,
                    );
                }
                let _ = self.storage.upsert_command(&rec);
                self.audit(
                    req.source.as_str(),
                    &req.actor,
                    req.action.name(),
                    &req.target.label(),
                    &msg,
                    "succeeded",
                );
                self.record_event(
                    "info",
                    "command",
                    format!(
                        "控制成功（{} {}）: {msg}",
                        req.source.as_str(),
                        req.action.name()
                    ),
                    None,
                );
                self.dispatch_notify.notify_one();
                Ok(rec)
            }
            Err(e) => {
                rec.state = "failed".into();
                rec.message = e.clone();
                {
                    let mut st = self.state.write().unwrap();
                    st.last_command_failed = true;
                    st.last_command_message = Some(e.clone());
                }
                let _ = self.storage.upsert_command(&rec);
                self.audit(
                    req.source.as_str(),
                    &req.actor,
                    req.action.name(),
                    &req.target.label(),
                    &format!("failed: {e}"),
                    "failed",
                );
                self.record_event(
                    "alarm",
                    "command",
                    format!(
                        "控制失败（{} {}）: {e}",
                        req.source.as_str(),
                        req.action.name()
                    ),
                    None,
                );
                self.dispatch_notify.notify_one();
                Err(e)
            }
        }
    }

    async fn execute_action_inner(
        self: &Arc<Self>,
        req: &CommandRequest,
    ) -> Result<String, String> {
        let now_start = tokio::time::Instant::now();
        let deadline =
            now_start + Duration::from_millis(self.config.control.command_timeout_ms.max(1000));
        let targets: Vec<(String, f64, f64)> = {
            let st = self.state.read().unwrap();
            match &req.target {
                Target::Station => st
                    .inverters
                    .iter()
                    .filter(|i| i.online && !i.fault)
                    .map(|i| (i.id.clone(), i.capacity_kw, i.active_limit_kw))
                    .collect(),
                Target::Inverter(id) => {
                    let i = st.inv(id).ok_or_else(|| format!("逆变器不存在: {id}"))?;
                    vec![(i.id.clone(), i.capacity_kw, i.active_limit_kw)]
                }
            }
        };
        let bus = &self.modbus_bus;
        match &req.action {
            ControlAction::Start | ControlAction::Stop => {
                let starting = matches!(req.action, ControlAction::Start);
                let mut done = Vec::new();
                for (id, _, _) in &targets {
                    let cfg = self.inv_cfg(id)?;
                    let client = self
                        .clients
                        .get(id)
                        .ok_or_else(|| format!("缺少通信客户端: {id}"))?;
                    let val = if starting {
                        cfg.register_map.start_value
                    } else {
                        cfg.register_map.stop_value
                    };
                    {
                        let _g = bus.lock().await;
                        client
                            .write_single_register(cfg.unit_id, cfg.register_map.start_stop, val)
                            .await
                            .map_err(|e| format!("{id} 写启停失败: {e}"))?;
                    }
                    done.push(id.clone());
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
                for (id, _, _) in &targets {
                    let cfg = self.inv_cfg(id)?;
                    let client = self
                        .clients
                        .get(id)
                        .ok_or_else(|| format!("缺少通信客户端: {id}"))?;
                    let regs = {
                        let _g = bus.lock().await;
                        client
                            .read_registers(
                                cfg.unit_id,
                                cfg.register_map.read_fc,
                                cfg.register_map.status,
                                1,
                            )
                            .await
                            .map_err(|e| format!("{id} 回读状态失败: {e}"))?
                    };
                    let raw = *regs.first().ok_or("空状态响应")?;
                    let ok = if starting { raw == 1 } else { raw == 0 };
                    if !ok {
                        let msg = if raw == 2 {
                            "逆变器故障，启动/停止未生效".to_string()
                        } else {
                            format!("启停回读不符: 状态={raw}")
                        };
                        self.record_event("alarm", "command", format!("{id} {msg}"), None);
                        return Err(msg);
                    }
                    let mut st = self.state.write().unwrap();
                    if let Some(i) = st.inv_mut(id) {
                        i.status = if starting {
                            "running".into()
                        } else {
                            "stopped".into()
                        };
                        i.online = true;
                        i.last_seen_ms = now_ms();
                        if !starting {
                            i.active_power_kw = 0.0;
                            i.reactive_power_kvar = 0.0;
                            i.current_a = 0.0;
                        }
                    }
                }
                self.record_event(
                    "info",
                    "control",
                    format!("{} 执行成功：{} 台逆变器", req.action.name(), done.len()),
                    None,
                );
                self.dispatch_notify.notify_one();
                return Ok(format!(
                    "{} 台逆变器{}",
                    done.len(),
                    if starting { "已启动" } else { "已停止" }
                ));
            }
            ControlAction::SetActiveTarget { value } | ControlAction::SetActiveLimit { value } => {
                let target_total = (*value).max(0.0);
                // 每台目标
                let mut desired: Vec<(String, f64, f64)> = Vec::new(); // id, cap, target limit
                if let Target::Inverter(id) = &req.target {
                    let cfg = self.inv_cfg(id)?;
                    desired.push((
                        id.clone(),
                        cfg.capacity_kw,
                        target_total.min(cfg.capacity_kw),
                    ));
                } else {
                    let specs: Vec<(String, f64, bool, bool)> = {
                        let st = self.state.read().unwrap();
                        st.inverters
                            .iter()
                            .map(|i| (i.id.clone(), i.capacity_kw, i.online, i.fault))
                            .collect()
                    };
                    let alloc =
                        allocate_active(&specs, target_total, self.config.total_capacity_kw())?;
                    for a in alloc {
                        let cfg = self.inv_cfg(&a.inverter_id)?;
                        desired.push((
                            a.inverter_id.clone(),
                            cfg.capacity_kw,
                            a.target_kw.min(cfg.capacity_kw),
                        ));
                    }
                }
                let cur_total: f64 = if matches!(req.target, Target::Station) {
                    self.state
                        .read()
                        .unwrap()
                        .inverters
                        .iter()
                        .filter(|i| i.online && !i.fault)
                        .map(|i| i.active_limit_kw)
                        .sum()
                } else {
                    desired
                        .first()
                        .map(|(id, _, _)| {
                            self.state
                                .read()
                                .unwrap()
                                .inv(id)
                                .map(|i| i.active_limit_kw)
                                .unwrap_or(0.0)
                        })
                        .unwrap_or(0.0)
                };
                let target_sum: f64 = desired.iter().map(|(_, _, v)| *v).sum();
                let cap_sum: f64 = desired.iter().map(|(_, c, _)| *c).sum();
                let seq = ramp_sequence(
                    cur_total,
                    target_sum,
                    cap_sum,
                    self.config.control.ramp_percent_per_second,
                );
                for (idx, step_total) in seq.iter().enumerate() {
                    if tokio::time::Instant::now() > deadline {
                        return Err("爬坡执行超时".into());
                    }
                    // 按容量比例分配当前步
                    let step_alloc: Vec<(String, f64)> = if matches!(req.target, Target::Station) {
                        let sum_cap: f64 = desired.iter().map(|(_, c, _)| *c).sum();
                        desired
                            .iter()
                            .map(|(id, c, _)| {
                                (
                                    id.clone(),
                                    if sum_cap > 0.0 {
                                        (*step_total * *c / sum_cap).min(*c).max(0.0)
                                    } else {
                                        0.0
                                    },
                                )
                            })
                            .collect()
                    } else {
                        vec![(desired[0].0.clone(), (*step_total).min(desired[0].1))]
                    };
                    for (id, lim) in &step_alloc {
                        let cfg = self.inv_cfg(id)?;
                        let client = self
                            .clients
                            .get(id)
                            .ok_or_else(|| format!("缺少通信客户端: {id}"))?;
                        let raw = (lim.clamp(0.0, cfg.capacity_kw) * 10.0).round() as u16;
                        {
                            let _g = bus.lock().await;
                            client
                                .write_multiple_registers(
                                    cfg.unit_id,
                                    cfg.register_map.write_active_limit,
                                    &[raw],
                                )
                                .await
                                .map_err(|e| format!("{id} 写有功限值失败: {e}"))?;
                            let rb = client
                                .read_registers(
                                    cfg.unit_id,
                                    cfg.register_map.read_fc,
                                    cfg.register_map.active_limit,
                                    1,
                                )
                                .await
                                .map_err(|e| format!("{id} 回读限值失败: {e}"))?;
                            let got = *rb.first().ok_or("空限值响应")?;
                            if (got as i32 - raw as i32).abs() > 1 {
                                return Err(format!("{id} 限值回读不符: 写 {raw} 读 {got}"));
                            }
                        }
                        let mut st = self.state.write().unwrap();
                        if let Some(i) = st.inv_mut(id) {
                            i.active_limit_kw = *lim;
                        }
                    }
                    if idx + 1 < seq.len() {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
                {
                    let mut st = self.state.write().unwrap();
                    st.active_target_return_kw = target_sum;
                }
                self.record_event(
                    "info",
                    "control",
                    format!(
                        "有功设定执行成功：目标 {:.1} kW（{} 步爬坡）",
                        target_sum,
                        seq.len()
                    ),
                    None,
                );
                self.dispatch_notify.notify_one();
                return Ok(format!(
                    "总有功目标 {:.1} kW 已写入（{} 台逆变器）",
                    target_sum,
                    desired.len()
                ));
            }
            ControlAction::SetReactive { value } => {
                let total = *value;
                let specs: Vec<(String, f64)> = if let Target::Inverter(id) = &req.target {
                    let cfg = self.inv_cfg(id)?;
                    vec![(id.clone(), cfg.capacity_kw)]
                } else {
                    let st = self.state.read().unwrap();
                    st.inverters
                        .iter()
                        .filter(|i| i.online && !i.fault)
                        .map(|i| (i.id.clone(), i.capacity_kw))
                        .collect()
                };
                let cap_sum: f64 = specs.iter().map(|(_, c)| *c).sum();
                let max_q = cap_sum * 0.6;
                let clamped = total.clamp(-max_q, max_q);
                for (id, cap) in &specs {
                    let cfg = self.inv_cfg(id)?;
                    let share = if cap_sum > 0.0 {
                        clamped * (*cap / cap_sum)
                    } else {
                        0.0
                    };
                    let raw = (share * 10.0).round() as i16 as u16;
                    let client = self
                        .clients
                        .get(id)
                        .ok_or_else(|| format!("缺少通信客户端: {id}"))?;
                    {
                        let _g = bus.lock().await;
                        client
                            .write_multiple_registers(
                                cfg.unit_id,
                                cfg.register_map.write_reactive_setpoint,
                                &[raw],
                            )
                            .await
                            .map_err(|e| format!("{id} 写无功设定失败: {e}"))?;
                        let rb = client
                            .read_registers(
                                cfg.unit_id,
                                cfg.register_map.read_fc,
                                cfg.register_map.reactive_setpoint,
                                1,
                            )
                            .await
                            .map_err(|e| format!("{id} 回读无功失败: {e}"))?;
                        let got = *rb.first().ok_or("空无功响应")? as i16;
                        if (got - raw as i16).abs() > 1 {
                            return Err(format!("{id} 无功回读不符"));
                        }
                    }
                    let mut st = self.state.write().unwrap();
                    if let Some(i) = st.inv_mut(id) {
                        i.reactive_setpoint_kvar = share;
                    }
                }
                let mut st = self.state.write().unwrap();
                st.reactive_target_return_kvar = clamped;
                drop(st);
                self.record_event(
                    "info",
                    "control",
                    format!("无功设定执行成功：{:.1} kvar", clamped),
                    None,
                );
                self.dispatch_notify.notify_one();
                return Ok(format!("总无功目标 {:.1} kvar 已写入", clamped));
            }
            ControlAction::SetPf { value } => {
                let pf = (*value).clamp(0.8, 1.0);
                let ids: Vec<String> = if let Target::Inverter(id) = &req.target {
                    vec![id.clone()]
                } else {
                    self.state
                        .read()
                        .unwrap()
                        .inverters
                        .iter()
                        .filter(|i| i.online && !i.fault)
                        .map(|i| i.id.clone())
                        .collect()
                };
                if ids.is_empty() {
                    return Err("无在线可设 PF 的逆变器".into());
                }
                for id in &ids {
                    let cfg = self.inv_cfg(id)?;
                    let raw = (pf * 1000.0).round() as i16 as u16;
                    let client = self
                        .clients
                        .get(id)
                        .ok_or_else(|| format!("缺少通信客户端: {id}"))?;
                    {
                        let _g = bus.lock().await;
                        client
                            .write_single_register(
                                cfg.unit_id,
                                cfg.register_map.write_pf_setpoint,
                                raw,
                            )
                            .await
                            .map_err(|e| format!("{id} 写 PF 设定失败: {e}"))?;
                        let rb = client
                            .read_registers(
                                cfg.unit_id,
                                cfg.register_map.read_fc,
                                cfg.register_map.pf_setpoint,
                                1,
                            )
                            .await
                            .map_err(|e| format!("{id} 回读 PF 失败: {e}"))?;
                        let got = *rb.first().ok_or("空 PF 响应")? as i16;
                        if (got - raw as i16).abs() > 1 {
                            return Err(format!("{id} PF 回读不符"));
                        }
                    }
                    let mut st = self.state.write().unwrap();
                    if let Some(i) = st.inv_mut(id) {
                        i.pf_setpoint = pf;
                    }
                }
                let mut st = self.state.write().unwrap();
                st.pf_setpoint_return = pf;
                drop(st);
                self.record_event(
                    "info",
                    "control",
                    format!("功率因数设定执行成功：{:.3}", pf),
                    None,
                );
                self.dispatch_notify.notify_one();
                return Ok(format!("功率因数设定 {:.3} 已写入（{} 台）", pf, ids.len()));
            }
        }
        #[allow(unreachable_code)]
        {
            Err("未知控制动作".into())
        }
    }

    fn inv_cfg(&self, id: &str) -> Result<&crate::config::InverterConfig, String> {
        self.config
            .inverters
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("未知逆变器 {id}"))
    }

    pub fn set_mode(&self, mode: &str, actor: &str) -> Result<(), String> {
        if mode != "remote" && mode != "local" {
            return Err("mode 必须 remote/local".into());
        }
        {
            let mut st = self.state.write().unwrap();
            st.mode = mode.into();
        }
        self.audit("local", actor, "set_mode", "station", mode, "ok");
        self.record_event(
            "info",
            "mode",
            format!("控制模式切换为 {}（{actor}）", mode),
            None,
        );
        self.dispatch_notify.notify_one();
        Ok(())
    }

    pub fn sim_set_fault(&self, inverter_id: &str, fault: bool) -> Result<(), String> {
        match &self.sim {
            Some(plant) => {
                if !plant.set_fault(inverter_id, fault) {
                    return Err(format!("模拟器无逆变器 {inverter_id}"));
                }
                self.record_event(
                    "warn",
                    "sim",
                    format!("模拟故障注入: {inverter_id} fault={fault}"),
                    None,
                );
                self.dispatch_notify.notify_one();
                Ok(())
            }
            None => Err("当前未启用模拟器".into()),
        }
    }

    pub fn telemetry_payload(&self) -> Value {
        let st = self.state.read().unwrap();
        let t = st.totals();
        let ds = self.dispatch_status.read().unwrap();
        let cs = self.cloud_status.read().unwrap();
        json!({
            "schema": "pv.telemetry.v1",
            "ts": now_ms(),
            "station": {
                "id": st.station_id, "name": st.station_name,
                "mode": st.mode, "maintenance": st.maintenance,
                "capacityKw": t.total_capacity_kw,
                "totalActiveKw": round2(t.total_active_kw),
                "totalReactiveKvar": round2(t.total_reactive_kvar),
                "powerFactor": round3(t.total_power_factor),
                "energyTotalKwh": round2(t.total_energy_kwh),
                "energyYearKwh": round2(t.year_energy_kwh),
                "energyMonthKwh": round2(t.month_energy_kwh),
                "energyWeekKwh": round2(t.week_energy_kwh),
                "energyDayKwh": round2(t.day_energy_kwh),
                "activeLimitKw": round2(t.active_limit_kw),
                "activeTargetReturnKw": round2(st.active_target_return_kw),
                "reactiveSetpointKvar": round2(t.reactive_setpoint_kvar),
                "reactiveTargetReturnKvar": round2(st.reactive_target_return_kvar),
                "pfSetpoint": round3(st.pf_setpoint_return),
                "inverterCount": t.inverter_count, "onlineCount": t.online_count,
                "runningCount": t.running_count, "faultCount": t.fault_count,
                "pollCount": st.poll_count, "lastPollMs": st.last_poll_ms,
                "lastCommandFailed": st.last_command_failed,
                "lastCommandMessage": st.last_command_message,
            },
            "inverters": st.inverters.iter().map(|i| json!({
                "id": i.id, "name": i.name, "capacityKw": i.capacity_kw,
                "online": i.online, "status": i.status, "fault": i.fault,
                "activePowerKw": round2(i.active_power_kw), "reactivePowerKvar": round2(i.reactive_power_kvar),
                "voltageV": round1(i.voltage_v), "currentA": round2(i.current_a),
                "powerFactor": round3(i.power_factor),
                "energyTotalKwh": round2(i.energy_total_kwh), "energyDayKwh": round2(i.energy_day_kwh),
                "activeLimitKw": round2(i.active_limit_kw),
                "reactiveSetpointKvar": round2(i.reactive_setpoint_kvar),
                "pfSetpoint": round3(i.pf_setpoint),
                "lastSeenMs": i.last_seen_ms, "lastError": i.last_error,
            })).collect::<Vec<_>>(),
            "links": {
                "dispatch": { "enabled": ds.enabled, "connections": ds.connections, "apn": ds.apn },
                "cloud": { "mode": cs.mode, "connected": cs.connected, "apn": cs.apn, "topicPrefix": cs.topic_prefix },
                "simulation": self.sim.is_some(),
            }
        })
    }

    pub fn overview_json(&self) -> Value {
        let st = self.state.read().unwrap();
        let t = st.totals();
        let now = now_ms();
        let ds = self.dispatch_status.read().unwrap().clone();
        let cs = self.cloud_status.read().unwrap().clone();
        let events = self.storage.recent_events(30);
        let commands = self.storage.recent_commands(30);
        let audit = self.storage.recent_audit(20);
        json!({
            "ts": now,
            "version": crate::VERSION,
            "station": {
                "id": st.station_id, "name": st.station_name, "capacityKw": st.capacity_kw,
                "mode": st.mode, "maintenance": st.maintenance,
                "dispatchLockActive": self.dispatch_lock_active(),
                "dispatchLockUntilMs": self.dispatch_lock_until_ms.load(Ordering::SeqCst),
                "pollCount": st.poll_count, "lastPollMs": st.last_poll_ms,
                "lastPollAgeMs": if st.last_poll_ms > 0 { now - st.last_poll_ms } else { -1 },
                "lastCommError": st.last_comm_error,
                "startedMs": self.started_ms,
            },
            "totals": t,
            "activeTargetReturnKw": round2(st.active_target_return_kw),
            "reactiveTargetReturnKvar": round2(st.reactive_target_return_kvar),
            "pfSetpointReturn": round3(st.pf_setpoint_return),
            "lastCommandFailed": st.last_command_failed,
            "lastCommandMessage": st.last_command_message,
            "inverters": st.inverters.clone(),
            "links": {
                "dispatch": ds,
                "cloud": cs,
                "simulation": self.sim.is_some(),
                "cloud_file": self.config.cloud.file_path,
            },
            "events": events,
            "commands": commands,
            "audit": audit,
            "config": {
                "dispatch": { "enabled": self.config.dispatch.enabled, "bind": self.config.dispatch.bind, "port": self.config.dispatch.port, "sboEnforce": self.config.dispatch.sbo_enforce },
                "cloud": { "mode": self.config.cloud.mode, "controlEnabled": self.config.cloud.control_enabled },
                "polling": { "intervalMs": self.config.polling.interval_ms, "historyIntervalMs": self.config.polling.history_interval_ms },
                "control": { "localEnabled": self.config.control.local_enabled, "cloudEnabled": self.config.control.cloud_enabled, "rampPercentPerSecond": self.config.control.ramp_percent_per_second, "dispatchLockSeconds": self.config.control.dispatch_lock_seconds },
                "storage": { "path": self.config.storage.path, "retentionDays": self.config.storage.retention_days },
            }
        })
    }

    pub async fn shutdown(&self) {
        let handles: Vec<_> = { self.sim_handles.lock().unwrap().drain(..).collect() };
        for h in handles {
            h.abort();
        }
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// 解析一次读取块为逆变器状态（地址相对 register_map；固定缩放）。
pub fn parse_readings(
    map: &RegisterMap,
    regs: &[u16],
    inv: &mut InverterState,
) -> Result<(), String> {
    let (lo, span) = map.read_span();
    if regs.len() < span as usize {
        return Err(format!("读取寄存器数量不足: {} < {}", regs.len(), span));
    }
    let get = |addr: u16| -> Result<u16, String> {
        let off = addr
            .checked_sub(lo)
            .ok_or_else(|| format!("地址 0x{addr:04X} 低于读取基址 0x{lo:04X}"))?
            as usize;
        regs.get(off)
            .copied()
            .ok_or_else(|| format!("地址 0x{addr:04X} 超出读取块"))
    };
    let get_u32 = |addr: u16| -> Result<u32, String> {
        Ok(((get(addr)? as u32) << 16) | get(addr + 1)? as u32)
    };
    let status = get(map.status)?;
    inv.fault = status == 2;
    inv.status = match status {
        0 => "stopped".into(),
        1 => "running".into(),
        2 => "fault".into(),
        _ => "unknown".into(),
    };
    let p_raw = get_u32(map.active_power)? as i32;
    let q_raw = get_u32(map.reactive_power)? as i32;
    inv.active_power_kw = (p_raw as f64 / 10.0).max(0.0);
    inv.reactive_power_kvar = q_raw as f64 / 10.0;
    inv.voltage_v = get(map.voltage)? as f64 / 10.0;
    inv.current_a = get(map.current)? as f64 / 100.0;
    inv.power_factor = (get(map.power_factor)? as i16) as f64 / 1000.0;
    inv.energy_total_kwh = get_u32(map.energy_total)? as f64 / 10.0;
    inv.energy_year_kwh = get_u32(map.energy_year)? as f64 / 10.0;
    inv.energy_month_kwh = get_u32(map.energy_month)? as f64 / 10.0;
    inv.energy_week_kwh = get_u32(map.energy_week)? as f64 / 10.0;
    inv.energy_day_kwh = get_u32(map.energy_day)? as f64 / 10.0;
    inv.active_limit_kw = get(map.active_limit)? as f64 / 10.0;
    inv.reactive_setpoint_kvar = (get(map.reactive_setpoint)? as i16) as f64 / 10.0;
    inv.pf_setpoint = (get(map.pf_setpoint)? as i16) as f64 / 1000.0;
    Ok(())
}

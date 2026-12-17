//! IEC 60870-5-104 调度从站映射：四可点表、控制守卫与执行回调、遥测/遥信同步。
use crate::config::Config;
use crate::control::{CommandRequest, CommandSource, ControlAction, Target};
use crate::runtime::{now_ms, Runtime};
use crate::state::{InverterState, StationState};
use chrono::Utc;
use iec104sim_core::data_point::{DataPointValue, InformationObjectDef};
use iec104sim_core::slave::{
    CommandValue, ControlExecuted, ControlValidationRequest, RemoteOperationConfig, SlaveServer,
    SlaveTransportConfig, Station,
};
use iec104sim_core::types::AsduTypeId;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum DispatchAction {
    Start(usize),
    Stop(usize),
    SetActiveTarget,
    SetActiveLimit,
    SetReactiveTarget,
    SetPf,
    Breaker(bool),
}

#[derive(Clone, Debug)]
pub enum Field {
    TotalActive,
    TotalReactive,
    TotalEnergy,
    EnergyYear,
    EnergyMonth,
    EnergyWeek,
    EnergyDay,
    TotalPf,
    PccActive,
    PccVoltage,
    PccCurrent,
    Frequency,
    ActiveLimit,
    ReactiveSetpoint,
    PfSetpoint,
    ActiveTargetReturn,
    ReactiveTargetReturn,
    InvCount,
    RunningCount,
    SignalStrength,
    InvActive(usize),
    InvReactive(usize),
    InvVoltage(usize),
    InvCurrent(usize),
    InvPf(usize),
    InvEnergyTotal(usize),
    InvEnergyDay(usize),
    InvStatus(usize),
    InvFault(usize),
    BreakerPos,
    RemoteMode,
    AgcAvcLock,
    CommStatus,
    LastCmdFailed,
    Noop,
}

#[derive(Clone, Debug)]
pub struct PointDef {
    pub ioa: u32,
    pub asdu_type: AsduTypeId,
    pub name: String,
    pub field: Field,
    pub control: bool,
}

#[derive(Clone, Debug)]
pub struct ControlDef {
    pub ioa: u32,
    pub asdu_type: AsduTypeId,
    pub name: String,
    pub action: DispatchAction,
}

#[derive(Clone, Debug)]
pub struct DispatchMap {
    pub ca: u16,
    pub points: Vec<PointDef>,
    pub controls: Vec<ControlDef>,
    pub inverter_ids: Vec<String>,
}

pub fn inv_telemetry_base(idx: usize) -> u32 {
    if idx == 0 {
        1101
    } else {
        1101 + idx as u32 * 20
    }
}
pub fn inv_status_ioa(idx: usize) -> u32 {
    if idx == 0 {
        2001
    } else {
        2040 + idx as u32
    }
}
pub fn inv_fault_ioa(idx: usize) -> u32 {
    if idx == 0 {
        2005
    } else {
        2140 + idx as u32
    }
}
pub fn inv_start_ioa(idx: usize) -> u32 {
    4001 + idx as u32 * 10
}
pub fn inv_stop_ioa(idx: usize) -> u32 {
    4002 + idx as u32 * 10
}

impl DispatchMap {
    pub fn build(config: &Config) -> Self {
        let mut points = Vec::new();
        let mut controls = Vec::new();
        let mut add = |ioa: u32, ty: AsduTypeId, name: &str, field: Field| {
            points.push(PointDef {
                ioa,
                asdu_type: ty,
                name: name.into(),
                field,
                control: false,
            });
        };
        let f = AsduTypeId::MMeNc1;
        let s = AsduTypeId::MSpNa1;
        // 聚合遥测（与 deploy-templates/pv/iec104_point_map.example.csv 对齐）
        add(1001, f, "总有功功率", Field::TotalActive);
        add(1002, f, "总无功功率", Field::TotalReactive);
        add(1003, f, "总发电量", Field::TotalEnergy);
        add(1004, f, "年发电量", Field::EnergyYear);
        add(1005, f, "月发电量", Field::EnergyMonth);
        add(1006, f, "周发电量", Field::EnergyWeek);
        add(1007, f, "日发电量", Field::EnergyDay);
        add(1008, f, "总功率因数", Field::TotalPf);
        add(1009, f, "并网点总有功功率", Field::PccActive);
        add(1010, f, "并网点A相电压", Field::PccVoltage);
        add(1011, f, "并网点A相电流", Field::PccCurrent);
        add(1012, f, "并网点频率", Field::Frequency);
        add(1013, f, "有功功率限值", Field::ActiveLimit);
        add(1014, f, "无功功率设定值", Field::ReactiveSetpoint);
        add(1015, f, "功率因数设定值", Field::PfSetpoint);
        add(1016, f, "总有功功率目标值返回", Field::ActiveTargetReturn);
        add(1017, f, "总无功功率目标值返回", Field::ReactiveTargetReturn);
        add(1018, f, "逆变器总数量", Field::InvCount);
        add(1019, f, "逆变器开机数量", Field::RunningCount);
        add(1020, f, "无线信号强度", Field::SignalStrength);
        // 个体遥测
        for (idx, inv) in config.inverters.iter().enumerate() {
            let base = inv_telemetry_base(idx);
            let label = if idx == 0 {
                "逆变器1".to_string()
            } else {
                inv.id.clone()
            };
            add(base, f, &format!("{label}-有功功率"), Field::InvActive(idx));
            add(
                base + 1,
                f,
                &format!("{label}-无功功率"),
                Field::InvReactive(idx),
            );
            add(
                base + 2,
                f,
                &format!("{label}-电压"),
                Field::InvVoltage(idx),
            );
            add(
                base + 3,
                f,
                &format!("{label}-电流"),
                Field::InvCurrent(idx),
            );
            add(base + 4, f, &format!("{label}-功率因数"), Field::InvPf(idx));
            add(
                base + 5,
                f,
                &format!("{label}-总发电量"),
                Field::InvEnergyTotal(idx),
            );
            add(
                base + 6,
                f,
                &format!("{label}-日发电量"),
                Field::InvEnergyDay(idx),
            );
        }
        // 遥信
        for (idx, inv) in config.inverters.iter().enumerate() {
            let label = if idx == 0 {
                "逆变器1".to_string()
            } else {
                inv.id.clone()
            };
            add(
                inv_status_ioa(idx),
                s,
                &format!("{label}-运行状态"),
                Field::InvStatus(idx),
            );
            add(
                inv_fault_ioa(idx),
                s,
                &format!("{label}-故障"),
                Field::InvFault(idx),
            );
        }
        add(2002, s, "并网开关位置", Field::BreakerPos);
        add(2003, s, "远方就地状态", Field::RemoteMode);
        add(2004, s, "AGC/AVC闭锁", Field::AgcAvcLock);
        add(2006, s, "终端通信状态", Field::CommStatus);
        add(2007, s, "最近控制命令失败", Field::LastCmdFailed);
        // 遥调（站级目标/限值）
        let se = AsduTypeId::CSeNc1;
        let mut ctrl = |ioa: u32, ty: AsduTypeId, name: &str, action: DispatchAction| {
            controls.push(ControlDef {
                ioa,
                asdu_type: ty,
                name: name.into(),
                action,
            });
        };
        ctrl(
            3001,
            se,
            "总有功功率目标值",
            DispatchAction::SetActiveTarget,
        );
        ctrl(
            3002,
            se,
            "总无功功率目标值",
            DispatchAction::SetReactiveTarget,
        );
        ctrl(3003, se, "功率因数设定值", DispatchAction::SetPf);
        ctrl(3004, se, "有功功率限值", DispatchAction::SetActiveLimit);
        // 遥控（每台逆变器启停；并网开关可选，v1 未接硬件）
        let sc = AsduTypeId::CScNa1;
        for (idx, inv) in config.inverters.iter().enumerate() {
            let label = if idx == 0 {
                "逆变器1".to_string()
            } else {
                inv.id.clone()
            };
            ctrl(
                inv_start_ioa(idx),
                sc,
                &format!("{label}开机"),
                DispatchAction::Start(idx),
            );
            ctrl(
                inv_stop_ioa(idx),
                sc,
                &format!("{label}关机"),
                DispatchAction::Stop(idx),
            );
        }
        ctrl(
            4003,
            AsduTypeId::CDcNa1,
            "并网开关分合闸",
            DispatchAction::Breaker(false),
        );
        Self {
            ca: config.station.common_address,
            points,
            controls,
            inverter_ids: config.inverters.iter().map(|i| i.id.clone()).collect(),
        }
    }

    pub fn control_by_ioa(&self, ioa: u32, ty: AsduTypeId) -> Option<&ControlDef> {
        self.controls
            .iter()
            .find(|c| c.ioa == ioa && c.asdu_type == ty)
    }
}

fn decode_value(cmd: &CommandValue) -> Result<f64, String> {
    match cmd {
        CommandValue::Float(v) => Ok(*v as f64),
        CommandValue::Scaled(v) => Ok(*v as f64),
        CommandValue::Single(b) => Ok(if *b { 1.0 } else { 0.0 }),
        CommandValue::Double(v) => Ok(*v as f64),
        CommandValue::Normalized(_) => Err("归一化设定值未映射（请使用短浮点 C_SE_NC_1）".into()),
        CommandValue::Step(_) => Err("步调节命令不支持".into()),
        CommandValue::Bitstring(_) => Err("位串命令不支持".into()),
    }
}

/// 将调度控制请求映射为内部动作；不支持的返回明确错误。
pub fn map_request(
    map: &DispatchMap,
    req: &ControlValidationRequest,
) -> Result<(ControlAction, Target, Option<f64>, bool), String> {
    let def = map.control_by_ioa(req.ioa, req.asdu_type).ok_or_else(|| {
        format!(
            "未定义调度控制点 IOA={} 类型={}",
            req.ioa,
            req.asdu_type.name()
        )
    })?;
    let raw = decode_value(&req.value)?;
    match &def.action {
        DispatchAction::Start(idx) => {
            if raw < 0.5 {
                return Err("开机命令值应为 1/ON".into());
            }
            let id = map.inverter_ids.get(*idx).ok_or("逆变器索引越界")?;
            Ok((
                ControlAction::Start,
                Target::Inverter(id.clone()),
                None,
                false,
            ))
        }
        DispatchAction::Stop(idx) => {
            if raw < 0.5 {
                return Err("关机命令值应为 1/ON".into());
            }
            let id = map.inverter_ids.get(*idx).ok_or("逆变器索引越界")?;
            Ok((
                ControlAction::Stop,
                Target::Inverter(id.clone()),
                None,
                false,
            ))
        }
        DispatchAction::SetActiveTarget => Ok((
            ControlAction::SetActiveTarget { value: raw },
            Target::Station,
            Some(raw),
            false,
        )),
        DispatchAction::SetActiveLimit => Ok((
            ControlAction::SetActiveLimit { value: raw },
            Target::Station,
            Some(raw),
            false,
        )),
        DispatchAction::SetReactiveTarget => Ok((
            ControlAction::SetReactive { value: raw },
            Target::Station,
            Some(raw),
            false,
        )),
        DispatchAction::SetPf => Ok((
            ControlAction::SetPf { value: raw },
            Target::Station,
            Some(raw),
            false,
        )),
        DispatchAction::Breaker(closed) => Err(format!(
            "并网开关控制未接入硬件（请求{}），软件 v1 暂不支持",
            if *closed { "合闸" } else { "分闸" }
        )),
    }
}

/// 104 守卫：在 select/execute ACK 前校验防误/越限/远方/在线/并发。
pub fn validate_dispatch(
    rt: &Runtime,
    map: &DispatchMap,
    req: &ControlValidationRequest,
) -> Result<(), String> {
    let (action, target, _, _) = map_request(map, req)?;
    rt.precheck_control(&CommandSource::Dispatch, &action, &target, req.is_select)?;
    if req.is_select {
        log::debug!(
            "调度选择命令通过预检: IOA={} type={}",
            req.ioa,
            req.asdu_type.name()
        );
    }
    Ok(())
}

/// 104 执行后钩子：异步执行下游写/分配/审计；不阻塞读循环。
pub fn on_dispatch_executed(rt: &Arc<Runtime>, map: &Arc<DispatchMap>, ev: ControlExecuted) {
    let req = ControlValidationRequest {
        common_address: ev.common_address,
        ioa: ev.ioa,
        asdu_type: ev.asdu_type,
        value: ev.value,
        is_select: false,
        qu: ev.qu,
    };
    let (action, target, _, _) = match map_request(map, &req) {
        Ok(v) => v,
        Err(e) => {
            rt.record_event("warn", "dispatch", format!("调度命令无法映射: {e}"), None);
            return;
        }
    };
    let cmd = CommandRequest {
        id: uuid::Uuid::new_v4().to_string(),
        source: CommandSource::Dispatch,
        action,
        target,
        actor: "dispatch".into(),
    };
    let rt2 = rt.clone();
    tokio::spawn(async move {
        if let Err(e) = rt2.execute_command(cmd).await {
            log::warn!("调度命令执行失败: {e}");
        }
    });
}

/// 构建并配置（未 start）104 从站。
pub async fn build_slave(
    config: &Config,
    rt: Arc<Runtime>,
) -> Result<(SlaveServer, Arc<DispatchMap>), String> {
    let map = Arc::new(DispatchMap::build(config));
    let transport = SlaveTransportConfig {
        bind_address: config.dispatch.bind.clone(),
        port: config.dispatch.port,
        tls: Default::default(),
        layout: Default::default(),
    };
    let mut station = Station::new(config.station.common_address, config.station.name.clone());
    for p in &map.points {
        let def = InformationObjectDef {
            ioa: p.ioa,
            asdu_type: p.asdu_type,
            category: p.asdu_type.category(),
            name: p.name.clone(),
            comment: String::new(),
            mapping: None,
            command_qualifier: None,
            select_before_operate: None,
            group: None,
        };
        station
            .add_point(def)
            .map_err(|e| format!("添加遥测/遥信点失败 IOA={}: {e}", p.ioa))?;
    }
    for c in &map.controls {
        let def = InformationObjectDef {
            ioa: c.ioa,
            asdu_type: c.asdu_type,
            category: c.asdu_type.category(),
            name: c.name.clone(),
            comment: "调度控制点（SBO/防误由业务守卫校验）".into(),
            mapping: None,
            command_qualifier: None,
            select_before_operate: if config.dispatch.sbo_enforce {
                Some(true)
            } else {
                None
            },
            group: None,
        };
        station
            .add_point(def)
            .map_err(|e| format!("添加控制点失败 IOA={}: {e}", c.ioa))?;
    }
    let ops = RemoteOperationConfig {
        auto_map_commands: false,
        ack_unmapped_commands: true,
        sbo_enforce: config.dispatch.sbo_enforce,
        sbo_timeout_ms: config.dispatch.sbo_timeout_ms,
        answer_commands: true,
        answer_general_interrogation: true,
        answer_counter_interrogation: true,
        send_end_of_initialization: true,
        ..Default::default()
    };
    {
        let state = rt.state.read().unwrap().clone();
        seed_station_values(&mut station, &map, &state, rt.dispatch_lock_active());
    }
    let rt_v = rt.clone();
    let map_v = map.clone();
    let validator: iec104sim_core::slave::ControlValidator =
        Arc::new(move |req: &ControlValidationRequest| validate_dispatch(&rt_v, &map_v, req));
    let rt_e = rt.clone();
    let map_e = map.clone();
    let executed: iec104sim_core::slave::ControlExecutedHook =
        Arc::new(move |ev: ControlExecuted| on_dispatch_executed(&rt_e, &map_e, ev));
    let server = SlaveServer::new(transport).with_control_hooks(Some(validator), Some(executed));
    server.set_remote_ops(ops).await;
    server
        .add_station(station)
        .await
        .map_err(|e| format!("添加站点失败: {e}"))?;
    Ok((server, map))
}

fn seed_station_values(
    station: &mut Station,
    map: &DispatchMap,
    st: &StationState,
    lock_active: bool,
) {
    for p in &map.points {
        if let Some(dp) = station.data_points.get_mut(p.ioa, p.asdu_type) {
            if let Some(v) = value_for_field(&p.field, st, lock_active) {
                dp.value = v;
                dp.timestamp = Some(Utc::now());
            }
        }
    }
}

/// 由当前状态计算所有点值。
pub fn compute_values(
    map: &DispatchMap,
    st: &StationState,
    lock_active: bool,
) -> Vec<(u32, AsduTypeId, DataPointValue)> {
    let mut out = Vec::with_capacity(map.points.len());
    for p in &map.points {
        if let Some(v) = value_for_field(&p.field, st, lock_active) {
            out.push((p.ioa, p.asdu_type, v));
        }
    }
    out
}

fn short_float(v: f64) -> DataPointValue {
    DataPointValue::ShortFloat { value: v as f32 }
}
fn single(v: bool) -> DataPointValue {
    DataPointValue::SinglePoint { value: v }
}
fn inv(st: &StationState, idx: usize) -> Option<&InverterState> {
    st.inverters.get(idx)
}

fn value_for_field(f: &Field, st: &StationState, lock_active: bool) -> Option<DataPointValue> {
    let t = st.totals();
    Some(match f {
        Field::TotalActive => short_float(t.total_active_kw),
        Field::TotalReactive => short_float(t.total_reactive_kvar),
        Field::TotalEnergy => short_float(t.total_energy_kwh),
        Field::EnergyYear => short_float(t.year_energy_kwh),
        Field::EnergyMonth => short_float(t.month_energy_kwh),
        Field::EnergyWeek => short_float(t.week_energy_kwh),
        Field::EnergyDay => short_float(t.day_energy_kwh),
        Field::TotalPf => short_float(t.total_power_factor),
        Field::PccActive => short_float(t.total_active_kw),
        Field::PccVoltage => short_float(if st.inverters.is_empty() {
            0.0
        } else {
            st.inverters.iter().map(|i| i.voltage_v).sum::<f64>() / st.inverters.len() as f64
        }),
        Field::PccCurrent => short_float(st.inverters.iter().map(|i| i.current_a).sum()),
        Field::Frequency => short_float(50.0),
        Field::ActiveLimit => short_float(t.active_limit_kw),
        Field::ReactiveSetpoint => short_float(t.reactive_setpoint_kvar),
        Field::PfSetpoint => short_float(st.pf_setpoint_return),
        Field::ActiveTargetReturn => short_float(st.active_target_return_kw),
        Field::ReactiveTargetReturn => short_float(st.reactive_target_return_kvar),
        Field::InvCount => short_float(t.inverter_count as f64),
        Field::RunningCount => short_float(t.running_count as f64),
        Field::SignalStrength => short_float(-70.0),
        Field::InvActive(i) => short_float(inv(st, *i)?.active_power_kw),
        Field::InvReactive(i) => short_float(inv(st, *i)?.reactive_power_kvar),
        Field::InvVoltage(i) => short_float(inv(st, *i)?.voltage_v),
        Field::InvCurrent(i) => short_float(inv(st, *i)?.current_a),
        Field::InvPf(i) => short_float(inv(st, *i)?.power_factor),
        Field::InvEnergyTotal(i) => short_float(inv(st, *i)?.energy_total_kwh),
        Field::InvEnergyDay(i) => short_float(inv(st, *i)?.energy_day_kwh),
        Field::InvStatus(i) => single(inv(st, *i)?.status == "running"),
        Field::InvFault(i) => single(inv(st, *i)?.fault),
        Field::BreakerPos => single(false), // v1 未接并网开关硬件
        Field::RemoteMode => single(st.mode == "remote"),
        Field::AgcAvcLock => single(lock_active),
        Field::CommStatus => single(t.online_count == t.inverter_count && t.inverter_count > 0),
        Field::LastCmdFailed => single(st.last_command_failed),
        Field::Noop => return None,
    })
}

/// 同步任务：收到通知或每 500ms 把状态写入 104 点位并对变化点突发上送。
pub fn spawn_sync(
    server: Arc<SlaveServer>,
    rt: Arc<Runtime>,
    map: Arc<DispatchMap>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last: HashMap<(u32, AsduTypeId), DataPointValue> = HashMap::new();
        let ca = map.ca;
        loop {
            tokio::select! {
                _ = rt.dispatch_notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            let (vals, conns, lock_active, now) = {
                let st = rt.state.read().unwrap().clone();
                let lock = rt.dispatch_lock_active();
                (
                    compute_values(&map, &st, lock),
                    server.connection_count().await,
                    lock,
                    now_ms(),
                )
            };
            let mut changed = Vec::new();
            {
                let mut stations = server.stations.write().await;
                if let Some(station) = stations.get_mut(&ca) {
                    for (ioa, ty, val) in vals {
                        if let Some(dp) = station.data_points.get_mut(ioa, ty) {
                            let is_changed =
                                last.get(&(ioa, ty)).map(|old| old != &val).unwrap_or(true);
                            dp.value = val.clone();
                            dp.timestamp = Some(Utc::now());
                            if is_changed {
                                last.insert((ioa, ty), val);
                                changed.push((ioa, ty));
                            }
                        }
                    }
                }
            }
            if !changed.is_empty() {
                server.queue_spontaneous(ca, &changed).await;
            }
            {
                let mut ds = rt.dispatch_status.write().unwrap();
                ds.connections = conns;
                ds.last_sync_ms = now;
                ds.enabled = rt.config.dispatch.enabled;
                ds.bind = rt.config.dispatch.bind.clone();
                ds.port = rt.config.dispatch.port;
                ds.apn = rt.config.dispatch.apn.clone();
            }
            let _ = lock_active;
        }
    })
}

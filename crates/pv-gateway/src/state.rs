//! PV 运行状态、聚合、命令/事件/审计记录。
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InverterState {
    pub id: String,
    pub name: String,
    pub capacity_kw: f64,
    pub unit_id: u8,
    pub online: bool,
    pub status: String, // stopped / running / fault / offline
    pub fault: bool,
    pub active_power_kw: f64,
    pub reactive_power_kvar: f64,
    pub voltage_v: f64,
    pub current_a: f64,
    pub power_factor: f64,
    pub energy_total_kwh: f64,
    pub energy_year_kwh: f64,
    pub energy_month_kwh: f64,
    pub energy_week_kwh: f64,
    pub energy_day_kwh: f64,
    pub active_limit_kw: f64,
    pub reactive_setpoint_kvar: f64,
    pub pf_setpoint: f64,
    pub comm_failures: u32,
    pub last_seen_ms: i64,
    pub last_error: Option<String>,
}

impl InverterState {
    pub fn new(id: &str, name: &str, capacity_kw: f64, unit_id: u8) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            capacity_kw,
            unit_id,
            online: false,
            status: "offline".into(),
            fault: false,
            active_power_kw: 0.0,
            reactive_power_kvar: 0.0,
            voltage_v: 0.0,
            current_a: 0.0,
            power_factor: 1.0,
            energy_total_kwh: 0.0,
            energy_year_kwh: 0.0,
            energy_month_kwh: 0.0,
            energy_week_kwh: 0.0,
            energy_day_kwh: 0.0,
            active_limit_kw: capacity_kw,
            reactive_setpoint_kvar: 0.0,
            pf_setpoint: 0.98,
            comm_failures: 0,
            last_seen_ms: 0,
            last_error: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct StationTotals {
    pub total_capacity_kw: f64,
    pub total_active_kw: f64,
    pub total_reactive_kvar: f64,
    pub total_power_factor: f64,
    pub total_energy_kwh: f64,
    pub year_energy_kwh: f64,
    pub month_energy_kwh: f64,
    pub week_energy_kwh: f64,
    pub day_energy_kwh: f64,
    pub active_limit_kw: f64,
    pub reactive_setpoint_kvar: f64,
    pub pf_setpoint: f64,
    pub inverter_count: usize,
    pub online_count: usize,
    pub running_count: usize,
    pub fault_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct StationState {
    pub station_id: String,
    pub station_name: String,
    pub capacity_kw: f64,
    pub mode: String, // remote / local
    pub maintenance: bool,
    pub inverters: Vec<InverterState>,
    pub last_poll_ms: i64,
    pub poll_count: u64,
    pub last_comm_error: Option<String>,
    pub dispatch_lock_until_ms: i64,
    pub active_target_return_kw: f64,
    pub reactive_target_return_kvar: f64,
    pub pf_setpoint_return: f64,
    pub last_command_failed: bool,
    pub last_command_message: Option<String>,
}

impl StationState {
    pub fn new(config: &crate::config::Config) -> Self {
        let inverters = config
            .inverters
            .iter()
            .map(|i| {
                let name = if i.name.trim().is_empty() {
                    i.id.clone()
                } else {
                    i.name.clone()
                };
                InverterState::new(&i.id, &name, i.capacity_kw, i.unit_id)
            })
            .collect();
        let cap = config.total_capacity_kw();
        Self {
            station_id: config.station.id.clone(),
            station_name: config.station.name.clone(),
            capacity_kw: if config.station.capacity_kw > 0.0 {
                config.station.capacity_kw
            } else {
                cap
            },
            mode: config.control.initial_mode.clone(),
            maintenance: false,
            inverters,
            last_poll_ms: 0,
            poll_count: 0,
            last_comm_error: None,
            dispatch_lock_until_ms: 0,
            active_target_return_kw: 0.0,
            reactive_target_return_kvar: 0.0,
            pf_setpoint_return: 0.98,
            last_command_failed: false,
            last_command_message: None,
        }
    }

    pub fn inv(&self, id: &str) -> Option<&InverterState> {
        self.inverters.iter().find(|i| i.id == id)
    }

    pub fn inv_mut(&mut self, id: &str) -> Option<&mut InverterState> {
        self.inverters.iter_mut().find(|i| i.id == id)
    }

    pub fn totals(&self) -> StationTotals {
        let mut t = StationTotals {
            total_capacity_kw: 0.0,
            total_active_kw: 0.0,
            total_reactive_kvar: 0.0,
            total_power_factor: 1.0,
            total_energy_kwh: 0.0,
            year_energy_kwh: 0.0,
            month_energy_kwh: 0.0,
            week_energy_kwh: 0.0,
            day_energy_kwh: 0.0,
            active_limit_kw: 0.0,
            reactive_setpoint_kvar: 0.0,
            pf_setpoint: 0.98,
            inverter_count: self.inverters.len(),
            online_count: 0,
            running_count: 0,
            fault_count: 0,
        };
        for i in &self.inverters {
            t.total_capacity_kw += i.capacity_kw;
            t.total_active_kw += i.active_power_kw.max(0.0);
            t.total_reactive_kvar += i.reactive_power_kvar;
            t.total_energy_kwh += i.energy_total_kwh;
            t.year_energy_kwh += i.energy_year_kwh;
            t.month_energy_kwh += i.energy_month_kwh;
            t.week_energy_kwh += i.energy_week_kwh;
            t.day_energy_kwh += i.energy_day_kwh;
            t.active_limit_kw += i.active_limit_kw;
            t.reactive_setpoint_kvar += i.reactive_setpoint_kvar;
            if i.online {
                t.online_count += 1;
            }
            if i.status == "running" {
                t.running_count += 1;
            }
            if i.fault {
                t.fault_count += 1;
            }
        }
        let s = (t.total_active_kw * t.total_active_kw
            + t.total_reactive_kvar * t.total_reactive_kvar)
            .sqrt();
        t.total_power_factor = if s > 0.001 {
            t.total_active_kw / s
        } else {
            1.0
        };
        t
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventRecord {
    pub ts: i64,
    pub level: String, // info / warn / alarm
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandRecord {
    pub id: String,
    pub ts: i64,
    #[serde(default)]
    pub finished_ts: Option<i64>,
    pub source: String, // dispatch / cloud / local
    pub action: String,
    pub target: String,
    #[serde(default)]
    pub value: Option<f64>,
    pub priority: u32,
    pub state: String, // pending / executing / succeeded / failed / rejected
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditRecord {
    pub ts: i64,
    pub source: String,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    pub result: String,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct DispatchStatus {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub connections: usize,
    pub apn: String,
    pub last_sync_ms: i64,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct CloudStatus {
    pub mode: String,
    pub connected: bool,
    pub published: u64,
    pub last_publish_ms: i64,
    pub last_error: Option<String>,
    pub apn: String,
    pub topic_prefix: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryRow {
    pub ts: i64,
    pub active_power_kw: f64,
    pub reactive_power_kvar: f64,
    pub voltage_v: f64,
    pub current_a: f64,
    pub power_factor: f64,
    pub energy_total_kwh: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimFaultRequest {
    pub inverter_id: String,
    pub fault: bool,
}

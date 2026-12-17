//! 配置模型与校验（pv-gateway）。
use serde::{Deserialize, Serialize};
use std::path::Path;

fn d_true() -> bool {
    true
}
fn d_poll_ms() -> u64 {
    1000
}
fn d_timeout_ms() -> u64 {
    600
}
fn d_retries() -> u32 {
    1
}
fn d_history_interval_ms() -> u64 {
    60_000
}
fn d_dispatch_port() -> u16 {
    2404
}
fn d_web_port() -> u16 {
    8080
}
fn d_sim_port() -> u16 {
    15020
}
fn d_ramp() -> f64 {
    20.0
}
fn d_tolerance() -> f64 {
    5.0
}
fn d_cmd_timeout_ms() -> u64 {
    15_000
}
fn d_dispatch_lock_secs() -> u64 {
    60
}
fn d_cloud_interval_ms() -> u64 {
    1000
}
fn d_retention_days() -> u32 {
    365
}
fn d_dispatch_priority() -> u32 {
    100
}
fn d_local_priority() -> u32 {
    60
}
fn d_cloud_priority() -> u32 {
    50
}
fn d_keepalive() -> u16 {
    30
}
fn d_baud() -> u32 {
    9600
}
fn d_parity() -> String {
    "none".into()
}
fn d_data_bits() -> u8 {
    8
}
fn d_stop_bits() -> u8 {
    1
}
fn d_read_fc() -> u8 {
    3
}
fn d_irradiance() -> f64 {
    75.0
}
fn d_cloud_mode() -> String {
    "file".into()
}
fn d_cloud_file() -> String {
    "data/cloud-telemetry.jsonl".into()
}
fn d_dispatch_bind() -> String {
    "127.0.0.1".into()
}
fn d_web_bind() -> String {
    "127.0.0.1".into()
}
fn d_sim_bind() -> String {
    "127.0.0.1".into()
}
fn d_sim_mode() -> String {
    "demo".into()
}
fn d_db_path() -> String {
    "data/pv-gateway.db".into()
}
fn d_topic_prefix() -> String {
    "pv/v1/station".into()
}
fn d_client_id() -> String {
    "pv-gateway".into()
}
fn d_control_mode() -> String {
    "remote".into()
}
fn d_apn() -> String {
    "待配置".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub station: StationConfig,
    pub inverters: Vec<InverterConfig>,
    #[serde(default)]
    pub polling: PollingConfig,
    #[serde(default)]
    pub dispatch: DispatchConfig,
    #[serde(default)]
    pub control: ControlConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub cloud: CloudConfig,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub simulation: SimulationConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StationConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_ca")]
    pub common_address: u16,
    #[serde(default)]
    pub grid_region: String,
    #[serde(default)]
    pub capacity_kw: f64,
}

fn default_ca() -> u16 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InverterConfig {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub transport: TransportConfig,
    #[serde(default = "default_unit_id")]
    pub unit_id: u8,
    pub capacity_kw: f64,
    #[serde(default)]
    pub register_map: RegisterMap,
}

fn default_unit_id() -> u8 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TransportConfig {
    Tcp {
        address: String,
        #[serde(default = "default_modbus_port")]
        port: u16,
    },
    Rtu {
        path: String,
        #[serde(default = "d_baud")]
        baud: u32,
        #[serde(default = "d_parity")]
        parity: String,
        #[serde(default = "d_data_bits")]
        data_bits: u8,
        #[serde(default = "d_stop_bits")]
        stop_bits: u8,
    },
}

fn default_modbus_port() -> u16 {
    502
}

/// 逆变器寄存器映射（默认值与内置模拟器一致；现场按逆变器手册修改地址/顺序）。
/// 约定缩放：有功/无功/限值/设定 ×0.1；电压 ×0.1V；电流 ×0.01A；PF ×0.001；电量 ×0.1kWh。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterMap {
    #[serde(default = "rm_status")]
    pub status: u16,
    #[serde(default = "rm_active")]
    pub active_power: u16,
    #[serde(default = "rm_reactive")]
    pub reactive_power: u16,
    #[serde(default = "rm_voltage")]
    pub voltage: u16,
    #[serde(default = "rm_current")]
    pub current: u16,
    #[serde(default = "rm_pf")]
    pub power_factor: u16,
    #[serde(default = "rm_energy_total")]
    pub energy_total: u16,
    #[serde(default = "rm_energy_year")]
    pub energy_year: u16,
    #[serde(default = "rm_energy_month")]
    pub energy_month: u16,
    #[serde(default = "rm_energy_week")]
    pub energy_week: u16,
    #[serde(default = "rm_energy_day")]
    pub energy_day: u16,
    #[serde(default = "rm_active_limit")]
    pub active_limit: u16,
    #[serde(default = "rm_reactive_setpoint")]
    pub reactive_setpoint: u16,
    #[serde(default = "rm_pf_setpoint")]
    pub pf_setpoint: u16,
    #[serde(default = "rm_start_stop")]
    pub start_stop: u16,
    #[serde(default = "rm_start_value")]
    pub start_value: u16,
    #[serde(default = "rm_stop_value")]
    pub stop_value: u16,
    #[serde(default = "rm_w_active_limit")]
    pub write_active_limit: u16,
    #[serde(default = "rm_w_reactive")]
    pub write_reactive_setpoint: u16,
    #[serde(default = "rm_w_pf")]
    pub write_pf_setpoint: u16,
    #[serde(default = "d_read_fc")]
    pub read_fc: u8,
}
fn rm_status() -> u16 {
    0x1000
}
fn rm_active() -> u16 {
    0x1001
}
fn rm_reactive() -> u16 {
    0x1003
}
fn rm_voltage() -> u16 {
    0x1005
}
fn rm_current() -> u16 {
    0x1006
}
fn rm_pf() -> u16 {
    0x1007
}
fn rm_energy_total() -> u16 {
    0x1008
}
fn rm_energy_year() -> u16 {
    0x100A
}
fn rm_energy_month() -> u16 {
    0x100C
}
fn rm_energy_week() -> u16 {
    0x100E
}
fn rm_energy_day() -> u16 {
    0x1010
}
fn rm_active_limit() -> u16 {
    0x1012
}
fn rm_reactive_setpoint() -> u16 {
    0x1013
}
fn rm_pf_setpoint() -> u16 {
    0x1014
}
fn rm_start_stop() -> u16 {
    0x2000
}
fn rm_start_value() -> u16 {
    1
}
fn rm_stop_value() -> u16 {
    0
}
fn rm_w_active_limit() -> u16 {
    0x2002
}
fn rm_w_reactive() -> u16 {
    0x2004
}
fn rm_w_pf() -> u16 {
    0x2006
}

impl Default for RegisterMap {
    fn default() -> Self {
        Self {
            status: rm_status(),
            active_power: rm_active(),
            reactive_power: rm_reactive(),
            voltage: rm_voltage(),
            current: rm_current(),
            power_factor: rm_pf(),
            energy_total: rm_energy_total(),
            energy_year: rm_energy_year(),
            energy_month: rm_energy_month(),
            energy_week: rm_energy_week(),
            energy_day: rm_energy_day(),
            active_limit: rm_active_limit(),
            reactive_setpoint: rm_reactive_setpoint(),
            pf_setpoint: rm_pf_setpoint(),
            start_stop: rm_start_stop(),
            start_value: rm_start_value(),
            stop_value: rm_stop_value(),
            write_active_limit: rm_w_active_limit(),
            write_reactive_setpoint: rm_w_reactive(),
            write_pf_setpoint: rm_w_pf(),
            read_fc: d_read_fc(),
        }
    }
}

impl RegisterMap {
    pub fn read_span(&self) -> (u16, u16) {
        let mut lo = u16::MAX;
        let mut hi = 0u16;
        for (addr, qty) in [
            (self.status, 1),
            (self.active_power, 2),
            (self.reactive_power, 2),
            (self.voltage, 1),
            (self.current, 1),
            (self.power_factor, 1),
            (self.energy_total, 2),
            (self.energy_year, 2),
            (self.energy_month, 2),
            (self.energy_week, 2),
            (self.energy_day, 2),
            (self.active_limit, 1),
            (self.reactive_setpoint, 1),
            (self.pf_setpoint, 1),
        ] {
            lo = lo.min(addr);
            hi = hi.max(addr.saturating_add(qty));
        }
        (lo, hi.saturating_sub(lo))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PollingConfig {
    #[serde(default = "d_poll_ms")]
    pub interval_ms: u64,
    #[serde(default = "d_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "d_retries")]
    pub retries: u32,
    #[serde(default = "d_history_interval_ms")]
    pub history_interval_ms: u64,
    #[serde(default = "default_offline_after")]
    pub offline_after_failures: u32,
}
fn default_offline_after() -> u32 {
    3
}
impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            interval_ms: d_poll_ms(),
            timeout_ms: d_timeout_ms(),
            retries: d_retries(),
            history_interval_ms: d_history_interval_ms(),
            offline_after_failures: default_offline_after(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DispatchConfig {
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default = "d_dispatch_bind")]
    pub bind: String,
    #[serde(default = "d_dispatch_port")]
    pub port: u16,
    #[serde(default = "d_apn")]
    pub apn: String,
    #[serde(default = "d_true")]
    pub sbo_enforce: bool,
    #[serde(default = "default_sbo_timeout")]
    pub sbo_timeout_ms: u64,
    #[serde(default)]
    pub point_map_note: String,
}
fn default_sbo_timeout() -> u64 {
    5000
}
impl Default for DispatchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: d_dispatch_bind(),
            port: d_dispatch_port(),
            apn: d_apn(),
            sbo_enforce: true,
            sbo_timeout_ms: default_sbo_timeout(),
            point_map_note: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlConfig {
    #[serde(default = "d_true")]
    pub local_enabled: bool,
    #[serde(default = "d_true")]
    pub cloud_enabled: bool,
    #[serde(default = "d_dispatch_priority")]
    pub dispatch_priority: u32,
    #[serde(default = "d_local_priority")]
    pub local_priority: u32,
    #[serde(default = "d_cloud_priority")]
    pub cloud_priority: u32,
    #[serde(default = "d_ramp")]
    pub ramp_percent_per_second: f64,
    #[serde(default = "d_tolerance")]
    pub target_tolerance_percent: f64,
    #[serde(default = "d_cmd_timeout_ms")]
    pub command_timeout_ms: u64,
    #[serde(default = "d_dispatch_lock_secs")]
    pub dispatch_lock_seconds: u64,
    #[serde(default = "d_control_mode")]
    pub initial_mode: String,
}
impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            local_enabled: true,
            cloud_enabled: true,
            dispatch_priority: d_dispatch_priority(),
            local_priority: d_local_priority(),
            cloud_priority: d_cloud_priority(),
            ramp_percent_per_second: d_ramp(),
            target_tolerance_percent: d_tolerance(),
            command_timeout_ms: d_cmd_timeout_ms(),
            dispatch_lock_seconds: d_dispatch_lock_secs(),
            initial_mode: d_control_mode(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageConfig {
    #[serde(default = "d_db_path")]
    pub path: String,
    #[serde(default = "d_retention_days")]
    pub retention_days: u32,
}
impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            path: d_db_path(),
            retention_days: d_retention_days(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CloudConfig {
    #[serde(default = "d_cloud_mode")]
    pub mode: String,
    #[serde(default = "d_cloud_file")]
    pub file_path: String,
    #[serde(default = "d_cloud_interval_ms")]
    pub interval_ms: u64,
    #[serde(default = "d_topic_prefix")]
    pub topic_prefix: String,
    #[serde(default = "d_true")]
    pub control_enabled: bool,
    #[serde(default = "d_apn")]
    pub apn: String,
    #[serde(default)]
    pub mqtt: MqttConfig,
}
impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            mode: d_cloud_mode(),
            file_path: d_cloud_file(),
            interval_ms: d_cloud_interval_ms(),
            topic_prefix: d_topic_prefix(),
            control_enabled: true,
            apn: d_apn(),
            mqtt: MqttConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MqttConfig {
    #[serde(default = "default_mqtt_host")]
    pub host: String,
    #[serde(default = "default_mqtt_port")]
    pub port: u16,
    #[serde(default = "d_client_id")]
    pub client_id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub tls: bool,
    #[serde(default)]
    pub ca_file: String,
    #[serde(default)]
    pub cert_file: String,
    #[serde(default)]
    pub key_file: String,
    #[serde(default = "d_keepalive")]
    pub keep_alive_secs: u16,
}
fn default_mqtt_host() -> String {
    "127.0.0.1".into()
}
fn default_mqtt_port() -> u16 {
    1883
}
impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            host: default_mqtt_host(),
            port: default_mqtt_port(),
            client_id: d_client_id(),
            username: String::new(),
            password: String::new(),
            tls: false,
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            keep_alive_secs: d_keepalive(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebConfig {
    #[serde(default = "d_web_bind")]
    pub bind: String,
    #[serde(default = "d_web_port")]
    pub port: u16,
    #[serde(default)]
    pub auth_token: String,
}
impl Default for WebConfig {
    fn default() -> Self {
        Self {
            bind: d_web_bind(),
            port: d_web_port(),
            auth_token: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulationConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "d_sim_bind")]
    pub bind: String,
    #[serde(default = "d_sim_port")]
    pub port: u16,
    #[serde(default = "d_sim_mode")]
    pub mode: String,
    #[serde(default = "d_irradiance")]
    pub irradiance_percent: f64,
    #[serde(default)]
    pub fault_inverter: String,
}
impl Default for SimulationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: d_sim_bind(),
            port: d_sim_port(),
            mode: d_sim_mode(),
            irradiance_percent: d_irradiance(),
            fault_inverter: String::new(),
        }
    }
}

impl Config {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取配置失败 {}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("解析配置失败 {}: {e}", path.display()))
    }

    /// 校验并返回告警（不阻断启动的配置问题）。错误返回 Err。
    pub fn validate(&self) -> Result<Vec<String>, String> {
        let mut errs: Vec<String> = Vec::new();
        let mut warns: Vec<String> = Vec::new();
        if self.station.id.trim().is_empty() {
            errs.push("station.id 不能为空".into());
        }
        if self.inverters.is_empty() {
            errs.push("inverters 至少需要 1 台逆变器".into());
        }
        let mut ids = std::collections::HashSet::new();
        for inv in &self.inverters {
            if inv.id.trim().is_empty() {
                errs.push("inverter.id 不能为空".into());
            }
            if !ids.insert(inv.id.clone()) {
                errs.push(format!("逆变器 id 重复: {}", inv.id));
            }
            if inv.capacity_kw <= 0.0 {
                errs.push(format!("{} capacity_kw 必须 >0", inv.id));
            }
            if !(1..=247).contains(&inv.unit_id) {
                errs.push(format!("{} unit_id 必须在 1..=247", inv.id));
            }
            match &inv.transport {
                TransportConfig::Tcp { address, port } => {
                    if address.trim().is_empty() {
                        errs.push(format!("{} TCP address 为空", inv.id));
                    }
                    if *port == 0 {
                        errs.push(format!("{} TCP port 为 0", inv.id));
                    }
                }
                TransportConfig::Rtu { path, .. } => {
                    if path.trim().is_empty() {
                        errs.push(format!("{} RTU path 为空", inv.id));
                    }
                }
            }
            if inv.register_map.read_fc != 3 && inv.register_map.read_fc != 4 {
                errs.push(format!("{} register_map.read_fc 仅支持 3/4", inv.id));
            }
            let (lo, span) = inv.register_map.read_span();
            if lo == 0 || span == 0 || span > 125 {
                errs.push(format!(
                    "{} 读取寄存器跨度非法: base=0x{:04X} span={} (需 1..=125)",
                    inv.id, lo, span
                ));
            }
            // 写地址不得落在读取跨度内（避免命令覆盖遥测寄存器）
            let hi = lo.saturating_add(span);
            for (name, addr) in [
                ("start_stop", inv.register_map.start_stop),
                ("write_active_limit", inv.register_map.write_active_limit),
                (
                    "write_reactive_setpoint",
                    inv.register_map.write_reactive_setpoint,
                ),
                ("write_pf_setpoint", inv.register_map.write_pf_setpoint),
            ] {
                if addr >= lo && addr < hi {
                    errs.push(format!(
                        "{} {} 写地址 0x{:04X} 与读取区 0x{:04X}..0x{:04X} 重叠",
                        inv.id, name, addr, lo, hi
                    ));
                }
            }
        }
        if self.station.capacity_kw < 0.0 {
            errs.push("station.capacity_kw 不能为负".into());
        }
        let total_cap: f64 = self.inverters.iter().map(|i| i.capacity_kw).sum();
        if self.station.capacity_kw > 0.0 && (self.station.capacity_kw - total_cap).abs() > 0.5 {
            warns.push(format!(
                "station.capacity_kw={} 与逆变器容量之和 {} 不一致（将按逆变器之和运行）",
                self.station.capacity_kw, total_cap
            ));
        }
        if self.polling.interval_ms < 100 || self.polling.interval_ms > 1000 {
            errs.push(format!(
                "polling.interval_ms={} 超出 100..=1000ms（四可秒级采集基线）",
                self.polling.interval_ms
            ));
        }
        if self.polling.timeout_ms == 0 || self.polling.interval_ms < 2 * self.polling.timeout_ms {
            warns.push(format!(
                "polling.timeout_ms={} 建议 <= interval/2（{}ms）",
                self.polling.timeout_ms,
                self.polling.interval_ms / 2
            ));
        }
        if self.polling.history_interval_ms < 1000 {
            errs.push("polling.history_interval_ms 至少 1000ms".into());
        }
        if self.storage.retention_days < 365 {
            warns.push(format!(
                "storage.retention_days={} < 365（四可关键历史≥1年基线；仅演示/测试可缩短）",
                self.storage.retention_days
            ));
        }
        if self.control.initial_mode != "remote" && self.control.initial_mode != "local" {
            errs.push("control.initial_mode 必须 remote/local".into());
        }
        if self.control.ramp_percent_per_second < 0.0 {
            errs.push("control.ramp_percent_per_second 不能为负".into());
        }
        if self.control.command_timeout_ms < 1000 {
            errs.push("control.command_timeout_ms 至少 1000".into());
        }
        if !self.control.local_enabled && !self.control.cloud_enabled {
            warns.push("local_enabled 与 cloud_enabled 均为 false：仅调度通道可控制".into());
        }
        if !self.dispatch.enabled && !self.cloud.control_enabled {
            warns.push("调度与云端控制均禁用：仅本地面板可控制".into());
        }
        if self.web.auth_token.is_empty() {
            warns.push("web.auth_token 为空：启动时将生成随机令牌（重启会变化）".into());
        } else if self.web.auth_token.len() < 12
            || self.web.auth_token.contains("demo")
            || self.web.auth_token.contains("change")
        {
            warns.push("web.auth_token 较弱/含 demo/change：生产环境请改为 16+ 位随机值".into());
        }
        if self.web.bind != "127.0.0.1" && self.web.bind != "::1" && self.web.bind != "localhost" {
            warns.push(format!(
                "web.bind={} 非回环地址：请确保有防火墙/反代/TLS 保护",
                self.web.bind
            ));
        }
        if self.dispatch.enabled
            && self.dispatch.bind != "127.0.0.1"
            && self.dispatch.bind != "0.0.0.0"
        {
            warns.push(format!("dispatch.bind={} 非预期地址", self.dispatch.bind));
        }
        if self.dispatch.bind == "0.0.0.0" {
            warns.push("dispatch 绑定 0.0.0.0：应仅监听调度专网/APN 接口或防火墙白名单（生产建议指定 APN 网卡 IP）".into());
        }
        if self.cloud.mode == "mqtt" && !self.cloud.mqtt.tls {
            warns.push("cloud.mqtt.tls=false：公网/客户云建议启用 TLS/mTLS".into());
        }
        if self.cloud.mode == "mqtt" && self.cloud.mqtt.tls && self.cloud.mqtt.ca_file.is_empty() {
            errs.push("cloud.mode=mqtt 且 tls=true 时必须配置 cloud.mqtt.ca_file".into());
        }
        if self.simulation.enabled {
            warns.push(
                "simulation.enabled=true：使用内置模拟逆变器，仅用于演示/联调；生产请置 false"
                    .into(),
            );
        }
        if self.cloud.mode != "off" && self.cloud.mode != "file" && self.cloud.mode != "mqtt" {
            errs.push("cloud.mode 必须 off/file/mqtt".into());
        }
        if self.inverters.iter().any(|i| i.name.contains("待填写") || matches!(&i.transport, TransportConfig::Tcp{address,..} if address.contains("待填写"))) {
            warns.push("配置含待填写占位符，不能直接用于现场".into());
        }
        if !errs.is_empty() {
            return Err(format!(
                "配置校验失败:
- {}",
                errs.join(
                    "
- "
                )
            ));
        }
        Ok(warns)
    }

    pub fn total_capacity_kw(&self) -> f64 {
        self.inverters.iter().map(|i| i.capacity_kw).sum()
    }
}

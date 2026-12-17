//! 内置光伏逆变器模拟器：真实 Modbus TCP 从站 + 简化发电物理（演示/联调/自动化测试用）。
use crate::config::{RegisterMap, SimulationConfig};
use crate::modbus::ModbusError;
use chrono::{Datelike, Local, Timelike};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Debug)]
pub struct SimUnit {
    pub id: String,
    pub capacity_kw: f64,
    pub map: RegisterMap,
    pub unit_id: u8,
    pub running: bool,
    pub fault: bool,
    pub active_limit_kw: f64,
    pub reactive_setpoint_kvar: f64,
    pub pf_setpoint: f64,
    pub active_kw: f64,
    pub reactive_kvar: f64,
    pub voltage_v: f64,
    pub current_a: f64,
    pub pf: f64,
    pub energy_total_kwh: f64,
    pub energy_year_kwh: f64,
    pub energy_month_kwh: f64,
    pub energy_week_kwh: f64,
    pub energy_day_kwh: f64,
    last_day: String,
    last_week: String,
    last_month: String,
    last_year: String,
}

struct Inner {
    units: HashMap<u8, SimUnit>,
    mode: String,
    irradiance_percent: f64,
    started: Instant,
    tick_count: u64,
}

pub struct SimPlant {
    inner: Mutex<Inner>,
}

#[derive(Debug, Clone)]
pub enum SimError {
    Modbus(ModbusError),
    UnknownUnit(u8),
    IllegalAddress(u16),
    IllegalValue(String),
}
impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Modbus(e) => write!(f, "{e}"),
            Self::UnknownUnit(u) => write!(f, "未知 UnitID {u}"),
            Self::IllegalAddress(a) => write!(f, "非法寄存器地址 0x{a:04X}"),
            Self::IllegalValue(s) => write!(f, "非法值: {s}"),
        }
    }
}

impl SimPlant {
    pub fn new(cfg: &SimulationConfig, inverters: &[(String, u8, f64, RegisterMap)]) -> Arc<Self> {
        let mut units = HashMap::new();
        for (idx, (id, unit_id, cap, map)) in inverters.iter().enumerate() {
            let total = 12_000.0 + idx as f64 * 800.0 + cap * 18.0;
            let year = total * 0.72;
            let month = total * 0.11;
            let week = total * 0.025;
            let day = (cap * 4.2).max(12.0);
            let fault = cfg.fault_inverter == *id;
            let u = SimUnit {
                id: id.clone(),
                capacity_kw: *cap,
                map: map.clone(),
                unit_id: *unit_id,
                running: false,
                fault,
                active_limit_kw: *cap,
                reactive_setpoint_kvar: 0.0,
                pf_setpoint: 0.98,
                active_kw: 0.0,
                reactive_kvar: 0.0,
                voltage_v: 230.0,
                current_a: 0.0,
                pf: 1.0,
                energy_total_kwh: total,
                energy_year_kwh: year,
                energy_month_kwh: month,
                energy_week_kwh: week,
                energy_day_kwh: day,
                last_day: String::new(),
                last_week: String::new(),
                last_month: String::new(),
                last_year: String::new(),
            };
            units.insert(*unit_id, u);
        }
        let now = Local::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let week_key = format!("{}-W{:02}", now.iso_week().year(), now.iso_week().week());
        let month_key = now.format("%Y-%m").to_string();
        let year_key = now.format("%Y").to_string();
        for u in units.values_mut() {
            u.last_day = day_key.clone();
            u.last_week = week_key.clone();
            u.last_month = month_key.clone();
            u.last_year = year_key.clone();
        }
        let plant = Arc::new(Self {
            inner: Mutex::new(Inner {
                units,
                mode: cfg.mode.clone(),
                irradiance_percent: cfg.irradiance_percent,
                started: Instant::now(),
                tick_count: 0,
            }),
        });
        plant.tick(Duration::from_secs(1));
        plant
    }

    pub fn irradiance_now(&self) -> f64 {
        let g = self.inner.lock().unwrap();
        let raw = match g.mode.as_str() {
            "solar" => {
                let h = Local::now().hour() as f64 + Local::now().minute() as f64 / 60.0;
                if (6.0..18.0).contains(&h) {
                    let phase = (h - 6.0) / 12.0 * std::f64::consts::PI;
                    (phase.sin() * 95.0).max(0.0)
                } else {
                    0.0
                }
            }
            "fixed" => g.irradiance_percent,
            _ => {
                let t = g.started.elapsed().as_secs_f64();
                (g.irradiance_percent + 18.0 * (t / 13.0).sin()).clamp(0.0, 100.0)
            }
        };
        raw.clamp(0.0, 100.0)
    }

    pub fn tick(&self, dt: Duration) {
        let irr = {
            let g = self.inner.lock().unwrap();
            let raw = match g.mode.as_str() {
                "solar" => {
                    let h = Local::now().hour() as f64 + Local::now().minute() as f64 / 60.0;
                    if (6.0..18.0).contains(&h) {
                        let phase = (h - 6.0) / 12.0 * std::f64::consts::PI;
                        (phase.sin() * 95.0).max(0.0)
                    } else {
                        0.0
                    }
                }
                "fixed" => g.irradiance_percent,
                _ => {
                    let t = g.started.elapsed().as_secs_f64();
                    (g.irradiance_percent + 18.0 * (t / 13.0).sin()).clamp(0.0, 100.0)
                }
            };
            raw.clamp(0.0, 100.0)
        };
        let now = Local::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let week_key = format!("{}-W{:02}", now.iso_week().year(), now.iso_week().week());
        let month_key = now.format("%Y-%m").to_string();
        let year_key = now.format("%Y").to_string();
        let mut g = self.inner.lock().unwrap();
        g.tick_count += 1;
        let tick_no = g.tick_count;
        let dt_h = dt.as_secs_f64() / 3600.0;
        for u in g.units.values_mut() {
            if u.last_day != day_key {
                u.last_day = day_key.clone();
                u.energy_day_kwh = 0.0;
            }
            if u.last_week != week_key {
                u.last_week = week_key.clone();
                u.energy_week_kwh = 0.0;
            }
            if u.last_month != month_key {
                u.last_month = month_key.clone();
                u.energy_month_kwh = 0.0;
            }
            if u.last_year != year_key {
                u.last_year = year_key.clone();
                u.energy_year_kwh = 0.0;
            }
            if u.fault {
                u.active_kw = 0.0;
                u.reactive_kvar = 0.0;
                u.current_a = 0.0;
                u.pf = 1.0;
                u.voltage_v = 0.0;
                continue;
            }
            let available = u.capacity_kw * irr / 100.0;
            let limit = u.active_limit_kw.clamp(0.0, u.capacity_kw);
            let p = if u.running {
                available.min(limit).max(0.0)
            } else {
                0.0
            };
            let mut q = 0.0;
            if u.running && p > 0.0 {
                let max_q = (u.capacity_kw * 0.6).max(1.0);
                if u.reactive_setpoint_kvar.abs() > 0.0001 {
                    q = u.reactive_setpoint_kvar.clamp(-max_q, max_q);
                } else if (0.8..=1.0).contains(&u.pf_setpoint) {
                    q = p
                        * (1.0 / (u.pf_setpoint * u.pf_setpoint) - 1.0)
                            .max(0.0)
                            .sqrt();
                }
            }
            let v = 230.0 + 2.0 * (tick_no as f64 / 9.0).sin();
            let s_kva = (p * p + q * q).sqrt();
            let i = if v > 1.0 {
                s_kva * 1000.0 / (3.0 * v)
            } else {
                0.0
            };
            let pf = if s_kva > 0.001 {
                p / s_kva
            } else if (0.8..=1.0).contains(&u.pf_setpoint) {
                u.pf_setpoint
            } else {
                1.0
            };
            u.active_kw = p;
            u.reactive_kvar = q;
            u.voltage_v = v;
            u.current_a = i;
            u.pf = pf;
            if p > 0.0 {
                let inc = p * dt_h;
                u.energy_total_kwh += inc;
                u.energy_year_kwh += inc;
                u.energy_month_kwh += inc;
                u.energy_week_kwh += inc;
                u.energy_day_kwh += inc;
            }
        }
    }

    pub fn set_fault(&self, inverter_id: &str, fault: bool) -> bool {
        let mut g = self.inner.lock().unwrap();
        let mut found = false;
        for u in g.units.values_mut() {
            if u.id == inverter_id {
                u.fault = fault;
                if fault {
                    u.running = false;
                }
                found = true;
            }
        }
        found
    }

    pub fn snapshot(&self) -> Vec<SimUnit> {
        let g = self.inner.lock().unwrap();
        let mut v: Vec<SimUnit> = g.units.values().cloned().collect();
        v.sort_by_key(|u| u.unit_id);
        v
    }

    /// 供 Modbus 从站调用的 PDU 处理：返回响应 PDU。
    pub fn handle_pdu(&self, unit_id: u8, pdu: &[u8]) -> Result<Vec<u8>, SimError> {
        if pdu.is_empty() {
            return Err(SimError::Modbus(ModbusError::Protocol("空 PDU".into())));
        }
        let fc = pdu[0];
        let mut g = self.inner.lock().unwrap();
        let u = g
            .units
            .get_mut(&unit_id)
            .ok_or(SimError::UnknownUnit(unit_id))?;
        match fc {
            3 | 4 => {
                if pdu.len() < 5 {
                    return Err(SimError::Modbus(ModbusError::Protocol("读请求过短".into())));
                }
                let addr = u16::from_be_bytes([pdu[1], pdu[2]]);
                let qty = u16::from_be_bytes([pdu[3], pdu[4]]);
                if qty == 0 || qty > 125 {
                    return Err(SimError::Modbus(ModbusError::Protocol("读数量非法".into())));
                }
                let mut resp = vec![fc, (qty * 2) as u8];
                for i in 0..qty {
                    let a = addr.checked_add(i).ok_or(SimError::IllegalAddress(addr))?;
                    resp.extend_from_slice(&read_register(u, a)?.to_be_bytes());
                }
                Ok(resp)
            }
            6 => {
                if pdu.len() < 5 {
                    return Err(SimError::Modbus(ModbusError::Protocol(
                        "写单请求过短".into(),
                    )));
                }
                let addr = u16::from_be_bytes([pdu[1], pdu[2]]);
                let val = u16::from_be_bytes([pdu[3], pdu[4]]);
                write_register(u, addr, val)?;
                Ok(pdu[..5].to_vec())
            }
            16 => {
                if pdu.len() < 6 {
                    return Err(SimError::Modbus(ModbusError::Protocol(
                        "写多请求过短".into(),
                    )));
                }
                let addr = u16::from_be_bytes([pdu[1], pdu[2]]);
                let qty = u16::from_be_bytes([pdu[3], pdu[4]]);
                let bc = pdu[5] as usize;
                if qty == 0 || qty > 123 || bc != qty as usize * 2 || pdu.len() < 6 + bc {
                    return Err(SimError::Modbus(ModbusError::Protocol(
                        "写多数量/字节数非法".into(),
                    )));
                }
                for i in 0..qty as usize {
                    let val = u16::from_be_bytes([pdu[6 + i * 2], pdu[7 + i * 2]]);
                    write_register(u, addr + i as u16, val)?;
                }
                Ok(vec![0x10, pdu[1], pdu[2], pdu[3], pdu[4]])
            }
            5 => {
                if pdu.len() < 5 {
                    return Err(SimError::Modbus(ModbusError::Protocol(
                        "写线圈请求过短".into(),
                    )));
                }
                Ok(pdu[..5].to_vec())
            }
            _ => Err(SimError::Modbus(ModbusError::Exception(0x01))),
        }
    }
}

fn read_register(u: &SimUnit, addr: u16) -> Result<u16, SimError> {
    let m = &u.map;
    if addr == m.status {
        return Ok(if u.fault {
            2
        } else if u.running {
            1
        } else {
            0
        });
    }
    let active_raw = (u.active_kw * 10.0).round() as i32;
    let reactive_raw = (u.reactive_kvar * 10.0).round() as i32;
    let energy = |v: f64| -> (u16, u16) {
        let x = (v * 10.0).round().max(0.0) as u32;
        (((x >> 16) & 0xFFFF) as u16, (x & 0xFFFF) as u16)
    };
    if addr == m.active_power {
        return Ok((active_raw as u32 >> 16) as u16);
    }
    if addr == m.active_power + 1 {
        return Ok(active_raw as u16);
    }
    if addr == m.reactive_power {
        return Ok((reactive_raw as u32 >> 16) as u16);
    }
    if addr == m.reactive_power + 1 {
        return Ok(reactive_raw as u16);
    }
    if addr == m.voltage {
        return Ok((u.voltage_v * 10.0).round() as u16);
    }
    if addr == m.current {
        return Ok((u.current_a * 100.0).round() as u16);
    }
    if addr == m.power_factor {
        return Ok((u.pf * 1000.0).round() as i16 as u16);
    }
    for (base, v) in [
        (m.energy_total, u.energy_total_kwh),
        (m.energy_year, u.energy_year_kwh),
        (m.energy_month, u.energy_month_kwh),
        (m.energy_week, u.energy_week_kwh),
        (m.energy_day, u.energy_day_kwh),
    ] {
        if addr == base {
            return Ok(energy(v).0);
        }
        if addr == base + 1 {
            return Ok(energy(v).1);
        }
    }
    if addr == m.active_limit {
        return Ok((u.active_limit_kw * 10.0).round() as u16);
    }
    if addr == m.reactive_setpoint {
        return Ok((u.reactive_setpoint_kvar * 10.0).round() as i16 as u16);
    }
    if addr == m.pf_setpoint {
        return Ok((u.pf_setpoint * 1000.0).round() as i16 as u16);
    }
    // 写命令寄存器回显（便于调试）
    if addr == m.start_stop {
        return Ok(0);
    }
    Err(SimError::IllegalAddress(addr))
}

fn write_register(u: &mut SimUnit, addr: u16, val: u16) -> Result<(), SimError> {
    let m = u.map.clone();
    if addr == m.start_stop {
        if val == m.start_value {
            if !u.fault {
                u.running = true;
            }
        } else if val == m.stop_value {
            u.running = false;
        } else {
            return Err(SimError::IllegalValue(format!("start_stop={val}")));
        }
    } else if addr == m.write_active_limit {
        u.active_limit_kw = (val as f64 / 10.0).clamp(0.0, u.capacity_kw);
    } else if addr == m.write_reactive_setpoint {
        u.reactive_setpoint_kvar = (val as i16 as f64 / 10.0).clamp(
            -(u.capacity_kw * 0.6).max(1.0),
            (u.capacity_kw * 0.6).max(1.0),
        );
    } else if addr == m.write_pf_setpoint {
        u.pf_setpoint = ((val as i16 as f64 / 1000.0).clamp(-1.0, 1.0))
            .abs()
            .clamp(0.8, 1.0);
    } else {
        return Err(SimError::IllegalAddress(addr));
    }
    Ok(())
}

/// 启动模拟器 TCP 服务 + 物理 tick；返回实际监听地址与任务句柄。
pub async fn spawn_simulator(
    plant: Arc<SimPlant>,
    bind: &str,
    port: u16,
) -> Result<
    (
        std::net::SocketAddr,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ),
    String,
> {
    let listener = TcpListener::bind((bind, port))
        .await
        .map_err(|e| format!("模拟器监听 {bind}:{port} 失败: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let p = plant.clone();
    let server = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let p = p.clone();
                    tokio::spawn(async move {
                        let _ = handle_conn(stream, p).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    let p2 = plant;
    let ticker = tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_millis(250));
        loop {
            iv.tick().await;
            p2.tick(Duration::from_millis(250));
        }
    });
    Ok((addr, server, ticker))
}

async fn handle_conn(mut stream: TcpStream, plant: Arc<SimPlant>) -> Result<(), String> {
    stream.set_nodelay(true).ok();
    loop {
        let mut hdr = [0u8; 7];
        if stream.read_exact(&mut hdr).await.is_err() {
            return Ok(());
        }
        let tid = u16::from_be_bytes([hdr[0], hdr[1]]);
        let proto = u16::from_be_bytes([hdr[2], hdr[3]]);
        let len = u16::from_be_bytes([hdr[4], hdr[5]]);
        let unit = hdr[6];
        if proto != 0 || !(2..=254).contains(&len) {
            return Err("非法 MBAP".into());
        }
        let mut pdu = vec![0u8; len as usize - 1];
        stream
            .read_exact(&mut pdu)
            .await
            .map_err(|e| e.to_string())?;
        let resp = match plant.handle_pdu(unit, &pdu) {
            Ok(r) => r,
            Err(e) => {
                let fc = pdu.first().copied().unwrap_or(0);
                match e {
                    SimError::Modbus(ModbusError::Exception(code)) => vec![fc | 0x80, code],
                    SimError::Modbus(ModbusError::Protocol(_)) => vec![fc | 0x80, 0x03],
                    _ => vec![fc | 0x80, 0x02],
                }
            }
        };
        let mut out = Vec::with_capacity(7 + resp.len());
        out.extend_from_slice(&tid.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&((resp.len() + 1) as u16).to_be_bytes());
        out.push(unit);
        out.extend_from_slice(&resp);
        stream.write_all(&out).await.map_err(|e| e.to_string())?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RegisterMap;

    #[test]
    fn sim_physics_and_commands() {
        let cfg = SimulationConfig {
            enabled: true,
            mode: "fixed".into(),
            irradiance_percent: 50.0,
            ..Default::default()
        };
        let plant = SimPlant::new(&cfg, &[("inv-01".into(), 1, 100.0, RegisterMap::default())]);
        plant.tick(Duration::from_secs(1));
        let snap = plant.snapshot();
        assert_eq!(snap[0].active_kw, 0.0, "stopped by default");
        // start + limit 40kW
        plant.handle_pdu(1, &[6, 0x20, 0x00, 0x00, 0x01]).unwrap();
        plant
            .handle_pdu(1, &[0x10, 0x20, 0x02, 0x00, 0x01, 2, 0x01, 0x90])
            .unwrap(); // 400 * 0.1
        plant.tick(Duration::from_secs(1));
        let snap = plant.snapshot();
        assert!(snap[0].running);
        assert!(
            (snap[0].active_kw - 40.0).abs() < 0.01,
            "limit 40kW caps available 50kW, got {}",
            snap[0].active_kw
        );
        assert!(plant.handle_pdu(1, &[3, 0x10, 0x00, 0x00, 0x01]).is_ok());
    }
}

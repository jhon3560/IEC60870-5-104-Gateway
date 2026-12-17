//! 控制命令模型、目标分配与爬坡（纯逻辑，便于单测）。
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    Dispatch,
    Cloud,
    Local,
}
impl CommandSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dispatch => "dispatch",
            Self::Cloud => "cloud",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Station,
    Inverter(String),
}
impl Target {
    pub fn label(&self) -> String {
        match self {
            Self::Station => "station".into(),
            Self::Inverter(id) => id.clone(),
        }
    }
    pub fn from_label(s: &str) -> Self {
        if s.is_empty() || s == "station" || s == "all" {
            Self::Station
        } else {
            Self::Inverter(s.to_string())
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ControlAction {
    Start,
    Stop,
    SetActiveTarget { value: f64 },
    SetActiveLimit { value: f64 },
    SetReactive { value: f64 },
    SetPf { value: f64 },
}

impl ControlAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::SetActiveTarget { .. } => "set_active_target",
            Self::SetActiveLimit { .. } => "set_active_limit",
            Self::SetReactive { .. } => "set_reactive",
            Self::SetPf { .. } => "set_pf",
        }
    }
    pub fn value(&self) -> Option<f64> {
        match self {
            Self::SetActiveTarget { value }
            | Self::SetActiveLimit { value }
            | Self::SetReactive { value }
            | Self::SetPf { value } => Some(*value),
            _ => None,
        }
    }
}

/// 从 Web/Cloud JSON 解析控制命令（target 默认 station）。
pub fn parse_action(
    action: &str,
    target: Option<&str>,
    value: Option<f64>,
) -> Result<(ControlAction, Target), String> {
    let tgt = Target::from_label(target.unwrap_or("station"));
    let need = |v: Option<f64>, name: &str| -> Result<f64, String> {
        v.ok_or_else(|| format!("{} 需要 value", name))
    };
    let act = match action {
        "start" | "start_all" => ControlAction::Start,
        "stop" | "stop_all" => ControlAction::Stop,
        "set_active_target" => ControlAction::SetActiveTarget {
            value: need(value, "set_active_target")?,
        },
        "set_active_limit" => ControlAction::SetActiveLimit {
            value: need(value, "set_active_limit")?,
        },
        "set_reactive" => ControlAction::SetReactive {
            value: need(value, "set_reactive")?,
        },
        "set_pf" => ControlAction::SetPf {
            value: need(value, "set_pf")?,
        },
        other => return Err(format!("未知控制动作: {other}")),
    };
    // 启停允许 station（全部）或指定逆变器；设点按 target 决定范围
    Ok((act, tgt))
}

#[derive(Clone, Debug)]
pub struct CommandRequest {
    pub id: String,
    pub source: CommandSource,
    pub action: ControlAction,
    pub target: Target,
    pub actor: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Allocation {
    pub inverter_id: String,
    pub target_kw: f64,
}

/// 按可用容量比例分配总有功目标（只分配在线、无故障逆变器）；结果不超过各自容量与目标。
pub fn allocate_active(
    inverters: &[(String, f64, bool, bool)], // id, capacity, online, fault
    target_kw: f64,
    station_capacity_kw: f64,
) -> Result<Vec<Allocation>, String> {
    if target_kw < -0.001 {
        return Err("有功目标不能为负".into());
    }
    let eligible: Vec<&(String, f64, bool, bool)> = inverters
        .iter()
        .filter(|(_, _, online, fault)| *online && !*fault)
        .collect();
    if eligible.is_empty() {
        return Err("无在线且无故障的逆变器可执行".into());
    }
    let cap_sum: f64 = eligible.iter().map(|(_, c, _, _)| *c).sum();
    if cap_sum <= 0.0 {
        return Err("可用逆变器容量为 0".into());
    }
    let target = target_kw.min(cap_sum.max(0.0));
    let _ = station_capacity_kw;
    let mut out: Vec<Allocation> = eligible
        .iter()
        .map(|(id, c, _, _)| {
            let share = (target * (*c / cap_sum)).min(*c).max(0.0);
            Allocation {
                inverter_id: id.clone(),
                target_kw: (share * 10.0).round() / 10.0,
            }
        })
        .collect();
    // 四舍五入误差归一到第一台（不超过容量）
    let assigned: f64 = out.iter().map(|a| a.target_kw).sum();
    let diff = (target - assigned).max(-target).min(cap_sum - assigned);
    if let Some(first) = out.first_mut() {
        let cap = eligible[0].1;
        first.target_kw = (first.target_kw + diff).clamp(0.0, cap);
        first.target_kw = (first.target_kw * 10.0).round() / 10.0;
    }
    Ok(out)
}

/// 生成爬坡中间目标序列（含终值）；ramp_pct_per_s <= 0 或差值很小时直接一步到位。
pub fn ramp_sequence(current: f64, target: f64, capacity_kw: f64, ramp_pct_per_s: f64) -> Vec<f64> {
    if ramp_pct_per_s <= 0.0 || capacity_kw <= 0.0 {
        return vec![target];
    }
    let step = capacity_kw * ramp_pct_per_s / 100.0;
    if step <= 0.001 {
        return vec![target];
    }
    let diff = target - current;
    if diff.abs() <= step * 0.5 {
        return vec![target];
    }
    let n = (diff.abs() / step).ceil().min(40.0) as usize;
    let mut seq = Vec::with_capacity(n);
    for i in 1..=n {
        let v = if i == n {
            target
        } else {
            current + diff * (i as f64 / n as f64)
        };
        seq.push((v * 10.0).round() / 10.0);
    }
    seq
}

/// 值域校验（仅数值；在线/故障/模式由运行时检查）。
pub fn validate_value(
    action: &ControlAction,
    capacity_kw: f64,
    reactive_max_kvar: f64,
    pf_min: f64,
) -> Result<(), String> {
    match action {
        ControlAction::SetActiveTarget { value } | ControlAction::SetActiveLimit { value } => {
            if !value.is_finite() || *value < -0.001 || *value > capacity_kw + 0.01 {
                return Err(format!("有功设定 {} kW 超出 0..={} kW", value, capacity_kw));
            }
        }
        ControlAction::SetReactive { value } => {
            if !value.is_finite() || value.abs() > reactive_max_kvar + 0.01 {
                return Err(format!(
                    "无功设定 {} kvar 超出 ±{} kvar",
                    value, reactive_max_kvar
                ));
            }
        }
        ControlAction::SetPf { value } => {
            if !value.is_finite() || *value < pf_min - 0.001 || *value > 1.0 + 0.001 {
                return Err(format!("功率因数设定 {} 超出 {}..=1.0", value, pf_min));
            }
        }
        ControlAction::Start | ControlAction::Stop => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_actions() {
        assert_eq!(
            parse_action("start", None, None).unwrap().0,
            ControlAction::Start
        );
        assert_eq!(
            parse_action("set_pf", Some("inv-01"), Some(0.95))
                .unwrap()
                .0,
            ControlAction::SetPf { value: 0.95 }
        );
        assert!(parse_action("set_reactive", None, None).is_err());
        assert!(parse_action("reboot", None, None).is_err());
    }

    #[test]
    fn allocate_proportional_and_clamped() {
        let inv = vec![
            ("inv-01".into(), 100.0, true, false),
            ("inv-02".into(), 50.0, true, false),
            ("inv-03".into(), 100.0, false, false),
            ("inv-04".into(), 100.0, true, true),
        ];
        let a = allocate_active(&inv, 90.0, 250.0).unwrap();
        assert_eq!(a.len(), 2);
        assert!((a[0].target_kw - 60.0).abs() < 0.2);
        assert!((a[1].target_kw - 30.0).abs() < 0.2);
        let a2 = allocate_active(&inv, 9999.0, 250.0).unwrap();
        assert!((a2[0].target_kw - 100.0).abs() < 0.2 && (a2[1].target_kw - 50.0).abs() < 0.2);
        assert!(allocate_active(&[("x".into(), 10.0, false, false)], 0.0, 10.0).is_err());
    }

    #[test]
    fn ramp_steps() {
        let s = ramp_sequence(0.0, 100.0, 100.0, 20.0);
        assert_eq!(s.last().copied(), Some(100.0));
        assert!(s.len() >= 5);
        assert_eq!(ramp_sequence(0.0, 0.1, 100.0, 20.0), vec![0.1]);
        assert_eq!(ramp_sequence(0.0, 100.0, 100.0, 0.0), vec![100.0]);
    }

    #[test]
    fn value_limits() {
        assert!(validate_value(
            &ControlAction::SetActiveTarget { value: 100.1 },
            100.0,
            50.0,
            0.8
        )
        .is_err());
        assert!(validate_value(
            &ControlAction::SetReactive { value: -51.0 },
            100.0,
            50.0,
            0.8
        )
        .is_err());
        assert!(validate_value(&ControlAction::SetPf { value: 0.7 }, 100.0, 50.0, 0.8).is_err());
        assert!(validate_value(&ControlAction::SetPf { value: 0.95 }, 100.0, 50.0, 0.8).is_ok());
    }
}

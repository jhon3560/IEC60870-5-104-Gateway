//! 审计用动态探针（默认 ignore；由 /tmp/audit/iec104/*.py 与命令行驱动）。
//! 2026-12-16 IEC104 审计新增，仅用于复现/互通取证；不参与常规 cargo test。
//!
//! 运行示例：
//!   AUDIT_SLAVE_PORT=24104 AUDIT_SLAVE_SECS=20 cargo test -p iec104sim-core \
//!     --test audit_iec104_live -- --ignored --nocapture live_slave_serve
//!   AUDIT_MASTER_PORT=24104 AUDIT_MASTER_ACTION=gi cargo test -p iec104sim-core \
//!     --test audit_iec104_live -- --ignored --nocapture live_master_probe

use iec104sim_core::data_point::{DataPoint, DataPointValue, InformationObjectDef};
use iec104sim_core::layout::AsduLayout;
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::slave::{RemoteOperationConfig, SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use std::sync::Arc;
use std::time::Duration;

fn ev(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}
fn ev_u32(name: &str, default: u32) -> u32 {
    ev(name, &default.to_string()).parse().unwrap_or(default)
}
fn ev_u16(name: &str, default: u16) -> u16 {
    ev(name, &default.to_string()).parse().unwrap_or(default)
}
fn ev_bool(name: &str, default: bool) -> bool {
    matches!(ev(name, if default { "1" } else { "0" }).as_str(), "1" | "true" | "yes")
}

fn layout_from_env() -> AsduLayout {
    let s = ev("AUDIT_LAYOUT", "2,2,3");
    let p: Vec<u8> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    if p.len() == 3 {
        AsduLayout { ca_len: p[0], cot_len: p[1], ioa_len: p[2], ..Default::default() }
    } else {
        AsduLayout::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn live_slave_serve() {
    let port = ev_u16("AUDIT_SLAVE_PORT", 24104);
    let ca = ev_u16("AUDIT_SLAVE_CA", 1);
    let secs = ev_u32("AUDIT_SLAVE_SECS", 20);
    let layout = layout_from_env();

    let log = Arc::new(LogCollector::new());
    log.set_enabled(true);
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        layout,
        ..Default::default()
    })
    .with_log_collector(log.clone());
    if ev_bool("AUDIT_SLAVE_OPS_CUSTOM", false) {
        let mut ops = RemoteOperationConfig::default();
        if ev_bool("AUDIT_SLAVE_SEND_EI", true) { ops.send_end_of_initialization = true; }
        if ev_bool("AUDIT_SLAVE_AUTO_PACK", true) { ops.auto_packing = true; }
        if ev_bool("AUDIT_SLAVE_GI_TS", false) { ops.gi_include_timestamped = true; }
        if ev_bool("AUDIT_SLAVE_SBO", false) { ops.sbo_enforce = true; }
        slave.set_remote_ops(ops).await;
    }
    let mut st = Station::new(ca, "audit");
    // 分组: 1/2 -> 组1, 3 -> 组2, 4 -> 未分组; 10..12 浮点测量值
    for (ioa, group, ty) in [
        (1u32, 1u8, AsduTypeId::MSpNa1),
        (2, 1, AsduTypeId::MSpNa1),
        (3, 2, AsduTypeId::MSpNa1),
        (4, 0, AsduTypeId::MSpNa1),
        (10, 1, AsduTypeId::MMeNc1),
        (11, 1, AsduTypeId::MMeNc1),
    ] {
        let mut dp = DataPoint::new(ioa, ty);
        dp.value = match ty {
            AsduTypeId::MMeNc1 => DataPointValue::ShortFloat { value: 12.5 + ioa as f32 },
            _ => DataPointValue::SinglePoint { value: ioa % 2 == 1 },
        };
        dp.group = group;
        st.data_points.insert(dp);
    }
    // 控制点 IOA=100 C_SC_NA_1, 映射到 IOA=1 单点
    st.add_point(InformationObjectDef {
        ioa: 100,
        asdu_type: AsduTypeId::CScNa1,
        category: iec104sim_core::types::DataCategory::SingleCommand,
        name: "cmd".into(),
        comment: String::new(),
        mapping: None,
        command_qualifier: None,
        select_before_operate: None,
        group: None,
    }).unwrap();
    slave.add_station(st).await.unwrap();
    slave.start().await.unwrap();
    println!("SLAVE_READY port={port} ca={ca} layout={:?}", layout);
    tokio::time::sleep(Duration::from_secs(secs as u64)).await;
    let _ = slave.stop().await;
    println!("SLAVE_STOPPED");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn live_master_probe() {
    let port = ev_u16("AUDIT_MASTER_PORT", 24104);
    let ca = ev_u16("AUDIT_MASTER_CA", 1);
    let layout = layout_from_env();
    let log = Arc::new(LogCollector::new());
    log.set_enabled(true);
    let cfg = MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: ca,
        t0: ev_u32("AUDIT_MASTER_T0", 3),
        t1: ev_u32("AUDIT_MASTER_T1", 3),
        t2: ev_u32("AUDIT_MASTER_T2", 1),
        t3: ev_u32("AUDIT_MASTER_T3", 2),
        k: ev_u16("AUDIT_MASTER_K", 12),
        w: ev_u16("AUDIT_MASTER_W", 8),
        layout,
        gi_with_ioa: ev_bool("AUDIT_MASTER_GI_IOA", true),
        require_startdt_con: ev_bool("AUDIT_MASTER_REQUIRE_STARTDT", true),
        ..Default::default()
    };
    let mut m = MasterConnection::new(cfg).with_log_collector(log.clone());
    let actions = ev("AUDIT_MASTER_ACTIONS", "gi");
    let wait_ms = ev_u32("AUDIT_MASTER_WAIT_MS", 2500);
    let mut errs: Vec<String> = Vec::new();
    match m.connect().await {
        Ok(()) => println!("CONNECT=ok"),
        Err(e) => { println!("CONNECT=err {e}"); return; }
    }
    tokio::time::sleep(Duration::from_millis(ev_u32("AUDIT_MASTER_PRESLEEP_MS", 500) as u64)).await;
    for act in actions.split(',') {
        let act = act.trim();
        let r = match act {
            "gi" => m.send_interrogation(ca).await,
            "gi_noioa" => m.send_interrogation_with_qoi(ca, None, None).await,
            "gi_group1" => m.send_group_interrogation(ca, 1).await,
            "ci" => m.send_counter_read(ca).await,
            "clock" => m.send_clock_sync(ca).await,
            "cmd" => m.send_single_command(1, true, false, ca, 0, 6).await,
            "sbo" => {
                let ioa_n: u32 = ev_u32("AUDIT_MASTER_IOA", 100);
                let mk = |sco: u8| -> Vec<u8> {
                    let mut v: Vec<u8> = vec![0x68, 0, 0, 0, 0, 0, 45, 1];
                    layout.write_cot(&mut v, 6, false, false, 0);
                    layout.write_ca(&mut v, ca);
                    layout.write_ioa(&mut v, ioa_n);
                    v.push(sco);
                    v[1] = (v.len() - 2) as u8;
                    v
                };
                let sel = mk(0x81); // SE + ON
                let exe = mk(0x01);  // ON
                m.send_control_with_sbo(sel, exe, ioa_n, "审计 SBO", iec104sim_core::log_entry::FrameLabel::SingleCommand, ca).await.map(|_| ())
            }
            "none" => Ok(()),
            other if other.starts_with("raw:") => {
                let hex: String = other[4..].chars().filter(|c| c.is_ascii_hexdigit()).collect();
                let bytes: Vec<u8> = (0..hex.len()/2).filter_map(|i| u8::from_str_radix(&hex[i*2..i*2+2], 16).ok()).collect();
                m.send_raw_apdu(bytes).await
            }
            other => { println!("UNKNOWN_ACTION {other}"); Ok(()) }
        };
        match r {
            Ok(()) => println!("ACTION {act}=ok"),
            Err(e) => { println!("ACTION {act}=err {e}"); errs.push(format!("{act}: {e}")); }
        }
        tokio::time::sleep(Duration::from_millis(ev_u32("AUDIT_MASTER_STEP_MS", 700) as u64)).await;
    }
    tokio::time::sleep(Duration::from_millis(wait_ms as u64)).await;
    println!("FINAL_STATE={:?} initialized={}", m.state(), m.is_initialized());
    {
        let data = m.received_data.read().await;
        for (pca, p) in data.all_sorted() {
            println!("DATA ca={pca} ioa={} type={:?} value={} q={:?} test={} ts={:?}",
                p.ioa, p.asdu_type.name(), p.value.display(), p.quality, p.test, p.timestamp);
        }
    }
    for e in log.get_all().await {
        println!("LOG {:?} {:?} {} | raw={}", e.direction, e.frame_label, e.detail,
            e.raw_bytes.as_ref().map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")).unwrap_or_default());
    }
    println!("ERRS={:?}", errs);
    let _ = m.disconnect().await;
}

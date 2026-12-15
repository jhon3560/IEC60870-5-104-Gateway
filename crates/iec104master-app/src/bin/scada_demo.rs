//! SCADA 网关演示环境工具。
//!
//! 用法:
//!   scada_demo slave [port]     无头从站模拟器(演示数据: 遥信翻转/遥测爬坡/电度累计)
//!   scada_demo slave102 [port]  IEC102 电能累计量从站模拟器(C_CI_NA_2→M_IT_TA_2, C_CI_NI_2→M_IT_TG_2)
//!   scada_demo seed [db路径]    向主站配置库写入演示配置(单位/子站/双链路/点表)
//!
//! 演示拓扑:
//!   从站 127.0.0.1:2404 (CA=1, 布局 2/2/3)
//!   主站 RTU001 ── L1(主, 优先100) ──┐
//!               └── L2(备, 优先 50) ──┴→ 同一从站(演示主备切换: 停 L1 即切 L2)

use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::iec102_slave::{Iec102SlaveConfig, Iec102SlaveServer};
use iec104sim_core::slave::{
    MutationMode, MutationParams, SlaveServer, SlaveTransportConfig, Station,
};
use iec104sim_core::types::AsduTypeId;

fn demo_station() -> Station {
    let mut st = Station::new(1, "demo-rtu");
    let mut add = |ioa: u32, t: AsduTypeId, v: DataPointValue| {
        st.data_points.insert(DataPoint {
            ioa,
            asdu_type: t,
            value: v,
            quality: Default::default(),
            timestamp: Some(chrono::Utc::now()),
            update_seq: 0,
            test: false,
                group: 0,
            });
        st.object_defs.push(iec104sim_core::data_point::InformationObjectDef {
            ioa,
            asdu_type: t,
            category: t.category(),
            name: String::new(),
            comment: String::new(),
            mapping: None,
            command_qualifier: None,
            select_before_operate: None,
                group: None,
            });
    };
    // 遥信 YX: 1..3
    add(1, AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: true });
    add(2, AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: false });
    add(3, AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: false });
    // 双点/步位/位串(调试用)
    add(4, AsduTypeId::MDpNa1, DataPointValue::DoublePoint { value: 2 });
    add(7, AsduTypeId::MStNa1, DataPointValue::StepPosition { value: 5, transient: false });
    // 遥测 YC: 101..104
    add(101, AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value: 62.5 });
    add(102, AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value: 12.3 });
    add(103, AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value: 220.1 });
    let _ = &mut add;
    add(104, AsduTypeId::MMeNa1, DataPointValue::Normalized { value: 0.98 });
    // 电度 KWH: 201
    add(201, AsduTypeId::MItNa1, DataPointValue::IntegratedTotal { value: 102400, carry: false, sequence: 0, adjusted: false });
    st
}

async fn run_slave(port: u16) {
    println!("[demo-slave] 启动从站模拟器 127.0.0.1:{port} CA=1 ...");
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    slave.add_station(demo_station()).await.unwrap();
    // 遥信/遥测变位同步派生 TB(带 CP56 时标),演示主站时标解码与 SOE 时标。
    {
        let mut ops = slave.get_remote_ops().await;
        ops.sync_tb_by_category.sp = true;
        ops.sync_tb_by_category.me_nc = true;
        slave.set_remote_ops(ops).await;
    }
    slave.start().await.unwrap();

    // 周期变位: 让总览/实时数据/SOE 页面都有活数据。
    slave
        .start_point_mutation(
            1,
            1,
            AsduTypeId::MSpNa1,
            1000,
            MutationParams { mode: MutationMode::Flip, step: 0.0, min: 0.0, max: 0.0 },
        )
        .await;
    slave
        .start_point_mutation(
            1,
            101,
            AsduTypeId::MMeNc1,
            1000,
            MutationParams { mode: MutationMode::Increment, step: 0.8, min: 55.0, max: 120.0 },
        )
        .await;
    slave
        .start_point_mutation(
            1,
            102,
            AsduTypeId::MMeNc1,
            1000,
            MutationParams { mode: MutationMode::Increment, step: 0.4, min: 5.0, max: 30.0 },
        )
        .await;
    slave
        .start_point_mutation(
            1,
            103,
            AsduTypeId::MMeNc1,
            1000,
            MutationParams { mode: MutationMode::Increment, step: 0.15, min: 219.0, max: 222.0 },
        )
        .await;
    slave
        .start_point_mutation(
            1,
            104,
            AsduTypeId::MMeNa1,
            1000,
            MutationParams { mode: MutationMode::Increment, step: 0.01, min: 0.95, max: 1.05 },
        )
        .await;
    slave
        .start_point_mutation(
            1,
            201,
            AsduTypeId::MItNa1,
            1000,
            MutationParams { mode: MutationMode::Increment, step: 1.0, min: 0.0, max: 9_999_999.0 },
        )
        .await;

    println!("[demo-slave] 已就绪,变位周期 1~5s。Ctrl+C 退出。");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

/// 运行 IEC102 电能累计量从站模拟器。
async fn run_slave102(port: u16) {
    println!("[demo-slave102] 启动 IEC102 从站模拟器 127.0.0.1:{port} CA=1 ...");
    let mut slave = Iec102SlaveServer::new(Iec102SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port,
        common_address: 1,
    });
    // 演示累计量点表: 计费 / 运行 各若干 RRI。
    slave.add_billing_counter(258, 12345, 4);
    slave.add_billing_counter(259, 67890, 4);
    slave.add_runtime_counter(258, 5678, 4);
    slave.start().await.unwrap();
    println!("[demo-slave102] 已就绪: C_CI_NA_2→计费 M_IT_TA_2, C_CI_NI_2→运行 M_IT_TG_2。Ctrl+C 退出。");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

fn default_db_path() -> std::path::PathBuf {
    let base = std::env::var("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
                .join(".local/share")
        });
    base.join("com.iec104master.dev/scada.db")
}

fn seed(db_path: Option<String>) {
    use iec104master_app_lib::scada_db::{Database, Link, Point};

    let path = db_path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(default_db_path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("创建数据目录失败");
    }
    let db = Database::open(path.clone()).expect("打开配置库失败");

    // 幂等: 已存在演示子站则跳过。
    if db.get_station("RTU001").expect("查询失败").is_some() {
        println!("[seed] 演示配置已存在({}),跳过。", path.display());
        return;
    }

    let g1 = db.create_group("华北区域", None).expect("创建单位失败");
    let g2 = db.create_group("风陵渡电厂", Some(g1.id)).expect("创建单位失败");
    let st = db.create_station(g2.id, "RTU001", "1号机组").expect("创建子站失败");

    let mk_link = |link_id: &str, role: &str, priority: i32| Link {
        id: 0,
        station_id: st.station_id.clone(),
        link_id: link_id.to_string(),
        name: format!("{link_id}({})", if role == "primary" { "主" } else { "备" }),
        ip: "127.0.0.1".into(),
        port: 2404,
        common_addr: 1,
        role: role.to_string(),
        priority,
        enabled: true,
        use_tls: false,
        ca_file: String::new(),
        cert_file: String::new(),
        key_file: String::new(),
        accept_invalid_certs: false,
        accept_invalid_hostnames: false,
        tls_version: "auto".into(),
        protocol: "iec104".into(),
        modbus_slave_id: 1,
        modbus_baud: 9600,
        modbus_data_bits: 8,
        modbus_stop_bits: 1,
        modbus_parity: "none".into(),
    };
    db.create_link(&mk_link("L1", "primary", 100)).expect("创建链路失败");
    db.create_link(&mk_link("L2", "backup", 50)).expect("创建链路失败");

    let mk_point = |point_id: i32, name: &str, category: &str, asdu_type_id: i32, unit: &str, scale: Option<f64>, offset: Option<f64>| Point {
        id: 0,
        station_id: st.station_id.clone(),
        point_id,
        target_name: name.to_string(),
        category: category.to_string(),
        asdu_type_id,
        unit: unit.to_string(),
        scale,
        offset,
        invert: false,
        range_lo: None,
        range_hi: None,
        modbus_area: String::new(),
        modbus_data_type: String::new(),
        modbus_byte_order: "big".into(),
    };
    db.create_point(&mk_point(1, "断路器合位", "YX", 1, "", None, None)).unwrap();
    db.create_point(&mk_point(2, "隔离开关", "YX", 1, "", None, None)).unwrap();
    db.create_point(&mk_point(3, "接地刀闸", "YX", 1, "", None, None)).unwrap();
    db.create_point(&mk_point(4, "双点状态", "YX", 3, "", None, None)).unwrap();
    db.create_point(&mk_point(7, "主变档位", "YX", 5, "", None, None)).unwrap();
    db.create_point(&mk_point(101, "有功功率", "YC", 13, "MW", Some(1.0), Some(0.0))).unwrap();
    db.create_point(&mk_point(102, "无功功率", "YC", 13, "MVar", Some(1.0), Some(0.0))).unwrap();
    db.create_point(&mk_point(103, "母线电压", "YC", 13, "kV", Some(1.0), Some(0.0))).unwrap();
    db.create_point(&mk_point(104, "频率(标幺)", "YC", 9, "pu", Some(50.0), Some(0.0))).unwrap();
    db.create_point(&mk_point(201, "正向有功电度", "KWH", 15, "kWh", Some(1.0), Some(0.0))).unwrap();

    // 演示参数: 快速重连(t0=5)+ 周期总召(30s)。
    let mut pr = db.get_params(&st.station_id).expect("读取参数失败");
    pr.t0 = 5;
    pr.gi_interval = 30;
    db.upsert_params(&pr).expect("保存参数失败");

    println!("[seed] 演示配置已写入 {} (RTU001, 双链路 L1/L2, 11 测点)", path.display());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("slave") => {
            let port = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2404);
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run_slave(port));
        }
        Some("slave102") => {
            let port = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2405);
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run_slave102(port));
        }
        Some("seed") => seed(args.get(2).cloned()),
        Some("probe") => {
            let port = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2404);
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(probe(port));
        }
        _ => {
            eprintln!("用法: scada_demo slave [port] | slave102 [port] | seed [db路径]");
            std::process::exit(1);
        }
    }
}

/// 探针模式: 连接运行中的从站,总召后观察 6 秒内的变位帧。
#[allow(dead_code)]
async fn probe(port: u16) {
    use iec104sim_core::master::{MasterConfig, MasterConnection};
    let mut m = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    });
    m.connect().await.unwrap();
    println!("[probe] 已连接,发送总召");
    m.send_interrogation(1).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let seq0 = m.received_data.read().await.current_seq();
    println!("[probe] GI 后 seq={seq0}");
    for i in 0..6 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let data = m.received_data.read().await;
        let seq = data.current_seq();
        let changed = data.changed_since(seq0);
        if !changed.is_empty() {
            let mut seen = std::collections::HashMap::new();
            for (_ca, p) in &changed {
                let k = (p.ioa, p.asdu_type.as_u8());
                *seen.entry(k).or_insert(0) += 1;
            }
            let mut ks: Vec<_> = seen.into_iter().collect();
            ks.sort();
            println!("[probe] t={i}s seq={seq} 变位: {ks:?}");
        } else {
            println!("[probe] t={i}s seq={seq} 无变位");
        }
    }
}

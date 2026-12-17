//! pv-gateway 端到端测试：Modbus 模拟器 → 采集 → 本地/104 控制 → 回读/遥测/历史/云端文件。
use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::types::AsduTypeId;
use pv_gateway::cloud::spawn_cloud;
use pv_gateway::config::Config;
use pv_gateway::control::{CommandRequest, CommandSource, ControlAction, Target};
use pv_gateway::dispatch::{build_slave, spawn_sync};
use pv_gateway::runtime::Runtime;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn test_config(sim_port: u16, dispatch_port: u16, db_path: &str, cloud_file: &str) -> Config {
    let v = json!({
        "station": {"id":"pv-test","name":"测试站","common_address":1,"grid_region":"test","capacity_kw":180.0},
        "inverters": [
            {"id":"inv-01","name":"1#","transport":{"type":"tcp","address":"127.0.0.1","port":sim_port},"unit_id":1,"capacity_kw":100.0},
            {"id":"inv-02","name":"2#","transport":{"type":"tcp","address":"127.0.0.1","port":sim_port},"unit_id":2,"capacity_kw":80.0}
        ],
        "polling": {"interval_ms":200,"timeout_ms":150,"retries":1,"history_interval_ms":1000,"offline_after_failures":2},
        "dispatch": {"enabled":true,"bind":"127.0.0.1","port":dispatch_port,"apn":"test-apn","sbo_enforce":true,"sbo_timeout_ms":3000},
        "control": {"local_enabled":true,"cloud_enabled":true,"dispatch_priority":100,"local_priority":60,"cloud_priority":50,"ramp_percent_per_second":0.0,"target_tolerance_percent":5.0,"command_timeout_ms":8000,"dispatch_lock_seconds":5,"initial_mode":"remote"},
        "storage": {"path":db_path,"retention_days":365},
        "cloud": {"mode":"file","file_path":cloud_file,"interval_ms":200,"topic_prefix":"pv/v1/test","control_enabled":true,"apn":"user-apn"},
        "web": {"bind":"127.0.0.1","port":free_port(),"auth_token":"test-token-123456"},
        "simulation": {"enabled":true,"bind":"127.0.0.1","port":sim_port,"mode":"fixed","irradiance_percent":80.0,"fault_inverter":""}
    });
    serde_json::from_value(v).expect("config")
}

async fn wait_online(rt: &Arc<Runtime>, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if rt.state.read().unwrap().inverters.iter().all(|i| i.online) {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!(
                "逆变器未上线: {:?}",
                rt.state
                    .read()
                    .unwrap()
                    .inverters
                    .iter()
                    .map(|i| (&i.id, &i.online, &i.last_error))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

async fn wait_until<F: Fn() -> bool>(f: F, what: &str, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if f() {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("等待超时: {what}");
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_modbus_control_104_cloud() {
    let sim_port = free_port();
    let disp_port = free_port();
    let base = std::env::temp_dir().join(format!("pv-gw-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let db = base.join("pv.db").to_string_lossy().to_string();
    let cloud_file = base.join("cloud.jsonl").to_string_lossy().to_string();
    let cfg = test_config(sim_port, disp_port, &db, &cloud_file);
    let rt = Runtime::new(cfg.clone()).await.expect("runtime");

    // 104 从站 + 同步任务
    let (mut server, map) = build_slave(&cfg, rt.clone()).await.expect("build slave");
    server.start().await.expect("start slave");
    let server = Arc::new(server);
    let sync = spawn_sync(server.clone(), rt.clone(), map.clone());
    let poll = {
        let rt2 = rt.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(200));
            loop {
                iv.tick().await;
                rt2.poll_once().await;
            }
        })
    };
    let cloud = spawn_cloud(rt.clone());
    wait_online(&rt, Duration::from_secs(8)).await;

    // 1) 本地启动全部 + 有功目标 90kW（停机→分配 50/40）
    let start = rt
        .execute_command(CommandRequest {
            id: "".into(),
            source: CommandSource::Local,
            action: ControlAction::Start,
            target: Target::Station,
            actor: "test".into(),
        })
        .await
        .expect("start");
    assert_eq!(start.state, "succeeded");
    let target = rt
        .execute_command(CommandRequest {
            id: "".into(),
            source: CommandSource::Local,
            action: ControlAction::SetActiveTarget { value: 90.0 },
            target: Target::Station,
            actor: "test".into(),
        })
        .await
        .expect("target");
    assert_eq!(target.state, "succeeded");
    wait_until(
        || {
            let st = rt.state.read().unwrap();
            st.inverters.iter().all(|i| i.status == "running")
                && (st.inverters[0].active_limit_kw - 50.0).abs() < 0.2
                && (st.inverters[1].active_limit_kw - 40.0).abs() < 0.2
        },
        "启动并分配 50/40",
        Duration::from_secs(8),
    )
    .await;
    wait_until(
        || (rt.state.read().unwrap().totals().total_active_kw - 90.0).abs() < 1.0,
        "总有功 90kW",
        Duration::from_secs(8),
    )
    .await;

    // 2) 104 主站：连接 + 总召 + 读四可点
    let mcfg = MasterConfig {
        target_address: "127.0.0.1".into(),
        port: disp_port,
        common_address: 1,
        t1: 2,
        t2: 1,
        t3: 5,
        ..Default::default()
    };
    let mut master = MasterConnection::new(mcfg);
    master.connect().await.expect("104 connect");
    master.send_interrogation(1).await.expect("GI");
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            {
                let data = master.received_data.read().await;
                if data
                    .ca_map(1)
                    .and_then(|m| m.get(1001, AsduTypeId::MMeNc1))
                    .is_some()
                {
                    break;
                }
            }
            if tokio::time::Instant::now() > deadline {
                panic!("等待 104 GI 遥测超时");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    {
        let data = master.received_data.read().await;
        let m = data.ca_map(1).unwrap();
        let p = m.get(1001, AsduTypeId::MMeNc1).unwrap();
        match &p.value {
            DataPointValue::ShortFloat { value } => {
                assert!((*value - 90.0).abs() < 1.5, "GI 总有功 {value}")
            }
            _ => panic!("类型错误"),
        }
        let ret = m.get(1016, AsduTypeId::MMeNc1).expect("目标返回");
        match &ret.value {
            DataPointValue::ShortFloat { value } => assert!((*value - 90.0).abs() < 0.2),
            _ => panic!(),
        }
        let running = m.get(2001, AsduTypeId::MSpNa1).expect("inv1 运行状态");
        assert_eq!(running.value, DataPointValue::SinglePoint { value: true });
    }

    // 3) 104 SBO 遥控：inv-01 停机（IOA 4002）
    master
        .send_single_command(4002, true, true, 1, 0, 6)
        .await
        .expect("select stop");
    tokio::time::sleep(Duration::from_millis(300)).await;
    master
        .send_single_command(4002, true, false, 1, 0, 6)
        .await
        .expect("execute stop");
    wait_until(
        || {
            rt.state
                .read()
                .unwrap()
                .inv("inv-01")
                .map(|i| i.status == "stopped")
                .unwrap_or(false)
        },
        "104 遥控 inv-01 停机",
        Duration::from_secs(8),
    )
    .await;

    // 4) 104 SBO 遥调：有功目标 60kW（IOA 3001 C_SE_NC_1）
    master
        .send_setpoint_float(3001, 60.0, true, 1, 0, 6)
        .await
        .expect("select setpoint");
    tokio::time::sleep(Duration::from_millis(300)).await;
    master
        .send_setpoint_float(3001, 60.0, false, 1, 0, 6)
        .await
        .expect("execute setpoint");
    wait_until(
        || (rt.state.read().unwrap().active_target_return_kw - 60.0).abs() < 0.2,
        "104 遥调 60kW",
        Duration::from_secs(8),
    )
    .await;
    // 调度锁定后本地设点应被拒绝
    let blocked = rt
        .execute_command(CommandRequest {
            id: "".into(),
            source: CommandSource::Local,
            action: ControlAction::SetActiveTarget { value: 30.0 },
            target: Target::Station,
            actor: "test".into(),
        })
        .await;
    assert!(blocked.is_err(), "调度锁定期间本地设点应被拒绝");

    // 5) 模拟故障 + 防误：fault 后 104 选择命令应被守卫拒绝；本地启动应失败
    assert!(rt.sim_set_fault("inv-02", true).is_ok());
    wait_until(
        || {
            rt.state
                .read()
                .unwrap()
                .inv("inv-02")
                .map(|i| i.fault)
                .unwrap_or(false)
        },
        "模拟故障生效",
        Duration::from_secs(8),
    )
    .await;
    let pre = rt.precheck_control(
        &CommandSource::Dispatch,
        &ControlAction::Start,
        &Target::Inverter("inv-02".into()),
        true,
    );
    assert!(pre.is_err(), "故障设备应被防误拒绝");
    assert!(
        matches!(pre, Err(ref e) if e.contains("故障")),
        "错误信息应含故障: {pre:?}"
    );

    // 6) 历史/事件/云端文件
    wait_until(
        || {
            rt.storage
                .recent_events(50)
                .iter()
                .any(|e| e.kind == "command")
        },
        "命令事件",
        Duration::from_secs(5),
    )
    .await;
    assert!(!rt.storage.history_since(0, 100).is_empty(), "应有历史数据");
    wait_until(
        || {
            std::fs::metadata(&cloud_file)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        },
        "云端 JSON 文件",
        Duration::from_secs(5),
    )
    .await;
    let line = std::fs::read_to_string(&cloud_file).unwrap();
    let first = line.lines().next().unwrap();
    let v: serde_json::Value = serde_json::from_str(first).expect("cloud json");
    assert_eq!(v["schema"], "pv.telemetry.v1");
    assert!(v["station"]["totalActiveKw"].is_number());
    assert!(v["inverters"].as_array().unwrap().len() == 2);
    // 审计含调度/本地命令
    let audit = rt.storage.recent_audit(50);
    assert!(
        audit.iter().any(|a| a.source == "dispatch"),
        "调度命令应审计"
    );
    assert!(audit.iter().any(|a| a.source == "local"), "本地命令应审计");

    let _ = master.disconnect().await;
    for h in cloud {
        h.abort();
    }
    sync.abort();
    poll.abort();
    rt.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

//! 审计回归（MB-1）：Modbus TCP 从站“半开/不回包”时，读/写/轮询必须在有限时间内失败，
//! 不得永久占住 transport 锁；连续失败后链路转 Error 触发 supervisor 重连。
//! 2026-12-16 全盘审计新增；配合 modbus/tcp.rs 自实现 MBAP + 2s 超时。

use iec104master_app_lib::modbus::master::{ModbusConfig, ModbusMaster, TransportConfig};
use iec104master_app_lib::scada_db::Point;
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::master::MasterState;
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn point(addr: i32) -> Point {
    Point {
        id: 0,
        station_id: "S1".into(),
        point_id: addr,
        target_name: format!("P{addr}"),
        category: "yc".into(),
        asdu_type_id: 0,
        unit: String::new(),
        scale: None,
        offset: None,
        invert: false,
        range_lo: None,
        range_hi: None,
        modbus_area: "holding_reg".into(),
        modbus_data_type: "u16".into(),
        modbus_byte_order: "big".into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modbus_tcp_stalled_slave_times_out_and_reports_error() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let srv = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // 持续读取请求但不回包，模拟“TCP 活着但 Modbus 不回”的半开从站
        s.set_read_timeout(Some(Duration::from_millis(200))).ok();
        let mut buf = [0u8; 512];
        loop {
            if stop_rx.try_recv().is_ok() { break; }
            let _ = std::io::Read::read(&mut s, &mut buf);
        }
    });

    let mut master = ModbusMaster::new(ModbusConfig {
        transport: TransportConfig::Tcp { addr },
        slave_id: 1,
        poll_interval: Duration::from_millis(200),
        ca: 1,
        points: vec![point(100)],
    });
    master.connect().await.expect("modbus tcp connect");
    tokio::time::sleep(Duration::from_millis(600)).await;

    // 1) 显式读：必须在有限时间(请求超时 2s + 等锁)内返回 Err，而不是永久挂起。
    let t0 = Instant::now();
    let refresh = tokio::time::timeout(Duration::from_secs(6), master.refresh_all(1)).await;
    let refresh_elapsed = t0.elapsed();
    eprintln!("[probe] refresh_all after stall: {:?} in {:?}", refresh.as_ref().map(|r| r.is_err()), refresh_elapsed);
    let refresh = refresh.expect("refresh_all must not hang forever on stalled Modbus TCP slave");
    assert!(refresh.is_err(), "stalled slave read must fail with timeout, got Ok");
    assert!(refresh_elapsed < Duration::from_secs(5), "refresh_all took too long: {refresh_elapsed:?}");

    // 2) 控制命令：同样不得永久挂死（等 transport 锁 + 自身 2s 超时）。
    let t1 = Instant::now();
    let cmd = tokio::time::timeout(
        Duration::from_secs(6),
        master.send_control("setpoint".into(), 100, 7.0, false, 0, 1),
    ).await;
    let cmd_elapsed = t1.elapsed();
    eprintln!("[probe] send_control after stall: outer_timeout={} elapsed={:?}", cmd.is_err(), cmd_elapsed);
    let cmd = cmd.expect("send_control must not hang forever on stalled Modbus TCP slave");
    assert!(cmd.is_err(), "stalled slave control must fail, got Ok");

    // 3) 轮询连续 3 次 2s 超时后，状态应转 Error（supervisor 据此重连），不得假在线。
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut state = master.state();
    while Instant::now() < deadline && state != MasterState::Error {
        tokio::time::sleep(Duration::from_millis(100)).await;
        state = master.state();
    }
    eprintln!("[probe] state after 3 poll timeouts: {state:?}");
    assert_eq!(state, MasterState::Error, "poll loop should mark link Error after 3 timeouts");

    // 4) disconnect 仍能快速退出。
    let disc = tokio::time::timeout(Duration::from_secs(3), master.disconnect()).await;
    assert!(disc.is_ok(), "disconnect should not hang");
    let _ = stop_tx.send(());
    let _ = srv.join();
}

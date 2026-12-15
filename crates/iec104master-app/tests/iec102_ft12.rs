//! IEC102 **标准 FT1.2 链路层 + 标准 ASDU** 端到端测试:
//! 起 FT1.2 从站模拟器(`iec104sim_core::iec102_ft12_slave`),连 FT1.2 主站
//! (FT1.2 over TCP),验证:复位链路 → 读最老周期 C_CI_NA_2 → 数据 M_IT_TA_2 →
//! 终止(请求镜像 COT=10) → KWH 点入库。

use iec104master_app_lib::iec102::{Ft12Target, Iec102Ft12Config, Iec102Ft12Master};
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::iec102_std::record;
use iec104sim_core::iec102_ft12_slave::{
    CounterPoint, Iec102Ft12SlaveConfig, Iec102Ft12SlaveServer,
};
use iec104sim_core::types::AsduTypeId;
use std::time::Duration;

async fn spawn_slave(link_address: u16) -> (Iec102Ft12SlaveServer, u16) {
    let mut slave = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port: 0,
        common_address: 1,
        common_addr_size: 2,
        link_address,
        link_addr_size: 1,
    })
    .set_billing(vec![
        CounterPoint { addr: 1, value: 12345, width: 4 },
        CounterPoint { addr: 2, value: 999, width: 4 },
    ])
    .set_runtime(vec![CounterPoint { addr: 1, value: 5678, width: 4 }]);
    slave.start().await.unwrap();
    let port = slave.addr().await.unwrap().port();
    (slave, port)
}

fn master_cfg(port: u16, link_address: u16) -> Iec102Ft12Config {
    Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address,
        link_addr_size: 1,
        common_address: 1,
        common_addr_size: 2,
        record: record::ACCOUNTING_PERIOD,
        read_type: iec104sim_core::iec102_std::type_id::C_CI_NA_2,
        range_first: 0,
        range_last: 0,
        dfc_backoff: Duration::from_millis(100),
        poll_interval: Duration::from_millis(200),
        timeout: Duration::from_millis(500),
        max_retries: 2,
        max_frames: 8,
    }
}

async fn wait_link_up(master: &Iec102Ft12Master) -> bool {
    for _ in 0..100 {
        if master.is_initialized() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

async fn wait_point(master: &Iec102Ft12Master, ca: u16, addr: u32) -> Option<DataPointValue> {
    for _ in 0..100 {
        {
            let rd = master.received_data().read().await;
            if let Some(p) = rd.ca_map(ca).and_then(|m| m.get(addr, AsduTypeId::MItNa1)) {
                return Some(p.value.clone());
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

/// 计费累计量召唤:两个点都入库,值正确。
#[tokio::test]
async fn ft12_master_summons_billing_kwh_into_snapshot() {
    let (mut slave, port) = spawn_slave(5).await;
    let mut master = Iec102Ft12Master::new(master_cfg(port, 5));
    master.connect().await.unwrap();
    assert!(wait_link_up(&master).await, "FT1.2 复位链路应成功");

    master.refresh_all(1).await.unwrap();

    let v1 = wait_point(&master, 1, 1).await.expect("信息对象地址 1 应入库");
    match v1 {
        DataPointValue::IntegratedTotal { value, .. } => assert_eq!(value, 12345),
        other => panic!("应为 IntegratedTotal, 实际 {other:?}"),
    }
    let v2 = wait_point(&master, 1, 2).await.expect("信息对象地址 2 应入库");
    match v2 {
        DataPointValue::IntegratedTotal { value, .. } => assert_eq!(value, 999),
        other => panic!("应为 IntegratedTotal, 实际 {other:?}"),
    }

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 运行累计量召唤(C_CI_NI_2) → M_IT_TG_2(addr=1 值 5678)。
#[tokio::test]
async fn ft12_master_summons_runtime_counters() {
    let (mut slave, port) = spawn_slave(9).await;
    let mut master = Iec102Ft12Master::new(master_cfg(port, 9));
    master.connect().await.unwrap();
    assert!(wait_link_up(&master).await);

    master.refresh_counters(1).await.unwrap();
    let v = wait_point(&master, 1, 1).await.expect("运行累计量应入库");
    match v {
        DataPointValue::IntegratedTotal { value, .. } => assert_eq!(value, 5678),
        other => panic!("应为 IntegratedTotal, 实际 {other:?}"),
    }

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 连续两次召唤都能收到应答(流水线不被上一轮残留污染)。
#[tokio::test]
async fn ft12_master_two_summons_back_to_back() {
    let (mut slave, port) = spawn_slave(1).await;
    let mut master = Iec102Ft12Master::new(master_cfg(port, 1));
    master.connect().await.unwrap();
    assert!(wait_link_up(&master).await);

    master.refresh_all(1).await.unwrap();
    assert!(wait_point(&master, 1, 1).await.is_some());

    master.refresh_counters(1).await.unwrap();
    let mut got = false;
    for _ in 0..100 {
        {
            let rd = master.received_data().read().await;
            if let Some(p) = rd.ca_map(1).and_then(|m| m.get(1, AsduTypeId::MItNa1)) {
                if let DataPointValue::IntegratedTotal { value, .. } = p.value {
                    if value == 5678 {
                        got = true;
                    }
                }
            }
        }
        if got {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(got, "第二次召唤(运行累计量)应覆盖同一地址的值为 5678");

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 链路地址不匹配 → 复位链路拿不到确认 → 报 Error 且不判在线。
#[tokio::test]
async fn ft12_master_reports_error_when_link_address_unanswered() {
    let (mut slave, port) = spawn_slave(5).await;
    let mut master = Iec102Ft12Master::new(master_cfg(port, 7));
    master.connect().await.unwrap();
    // 复位链路 2 次重试 × 500ms 超时 → 约 1s 后判 Error
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!master.is_initialized(), "链路地址不对时不应判在线");
    let st = master.state();
    assert!(
        matches!(st, iec104sim_core::master::MasterState::Error),
        "复位链路失败应报 Error, 实际 {st:?}"
    );
    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 串口分支: 设备路径不存在时应给出可读错误,不误判在线。
#[tokio::test]
async fn ft12_master_serial_path_open_error_is_reported() {
    let mut master = Iec102Ft12Master::new(Iec102Ft12Config {
        target: Ft12Target::Serial {
            path: "/dev/definitely-not-a-tty-xyz".into(),
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: "even".into(),
        },
        ..Default::default()
    });
    let err = master.connect().await.unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("串口打开失败") || msg.contains("serial"),
        "应报串口打开失败, 实际: {msg}"
    );
    assert!(!master.is_initialized());
}

/// 2 字节链路地址(CAN 场景, Beckhoff/REE 默认)也能互通。
#[tokio::test]
async fn ft12_master_and_slave_work_with_two_byte_link_address() {
    let mut slave = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port: 0,
        common_address: 1,
        common_addr_size: 2,
        link_address: 0x1234,
        link_addr_size: 2,
    });
    slave.start().await.unwrap();
    let port = slave.addr().await.unwrap().port();

    let mut master = Iec102Ft12Master::new(Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address: 0x1234,
        link_addr_size: 2,
        common_address: 1,
        common_addr_size: 2,
        poll_interval: Duration::from_millis(200),
        timeout: Duration::from_millis(500),
        ..Default::default()
    });
    master.connect().await.unwrap();
    assert!(wait_link_up(&master).await, "2 字节链路地址应能复位链路");
    master.refresh_all(1).await.unwrap();
    assert!(wait_point(&master, 1, 1).await.is_some(), "2 字节链路地址下数据应入库");

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

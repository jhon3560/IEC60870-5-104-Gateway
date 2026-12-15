//! IEC102 **FT1.2 标准链路层**端到端测试:
//! 起真实 FT1.2 从站模拟器(`iec104sim_core::iec102_ft12_slave`),
//! 连接 FT1.2 主站(FT1.2 over TCP),验证:
//! 复位链路 → 发送 C_CI_NA_2 → 1 级数据轮询 → KWH 点入库。

use iec104master_app_lib::iec102::{Ft12Target, Iec102Ft12Config, Iec102Ft12Master};
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::iec102_ft12_slave::{Iec102Ft12SlaveConfig, Iec102Ft12SlaveServer};
use iec104sim_core::types::AsduTypeId;
use std::time::Duration;

async fn spawn_slave(link_address: u8) -> (Iec102Ft12SlaveServer, u16) {
    let mut slave = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port: 0,
        common_address: 1,
        link_address,
    });
    slave.add_billing_counter(300, 999, 4);
    slave.start().await.unwrap();
    let port = slave.addr().await.unwrap().port();
    (slave, port)
}

#[tokio::test]
async fn ft12_master_summons_billing_kwh_into_snapshot() {
    let (mut slave, port) = spawn_slave(5).await;

    let mut master = Iec102Ft12Master::new(Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address: 5,
        common_address: 1,
        poll_interval: Duration::from_millis(200),
        timeout: Duration::from_millis(500),
        ..Default::default()
    });
    master.connect().await.unwrap();

    // 1) 复位链路成功 → is_initialized()=true
    let mut up = false;
    for _ in 0..100 {
        if master.is_initialized() {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(up, "FT1.2 复位链路应成功(is_initialized() 变 true)");

    // 2) 下发 C_CI_NA_2 计费累计量召唤
    master.refresh_all(1).await.unwrap();

    // 3) 轮询 received_data 直到 KWH 点出现(RRI=258 值=12345 与新增 RRI=300 值=999)
    let mut ok = false;
    for _ in 0..100 {
        {
            let rd = master.received_data().read().await;
            if let Some(map) = rd.ca_map(1) {
                if let Some(p) = map.get(300, AsduTypeId::MItNa1) {
                    if let DataPointValue::IntegratedTotal { value, .. } = p.value {
                        assert_eq!(value, 999);
                        ok = true;
                    }
                }
            }
        }
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok, "FT1.2 召唤后 RRI=300 的累计量应进入 received_data");

    // 4) 默认计费点 RRI=258 也应在同一批里
    {
        let rd = master.received_data().read().await;
        let p = rd
            .ca_map(1)
            .and_then(|m| m.get(258, AsduTypeId::MItNa1))
            .expect("默认计费点 RRI=258 应入库");
        match p.value {
            DataPointValue::IntegratedTotal { value, .. } => assert_eq!(value, 12345),
            _ => panic!("应为 IntegratedTotal"),
        }
    }

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 运行累计量召唤(C_CI_NI_2)→ M_IT_TG_2 → 同样入库为 KWH 点。
#[tokio::test]
async fn ft12_master_summons_runtime_counters() {
    let (mut slave, port) = spawn_slave(9).await;
    let mut master = Iec102Ft12Master::new(Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address: 9,
        common_address: 1,
        poll_interval: Duration::from_millis(200),
        timeout: Duration::from_millis(500),
        ..Default::default()
    });
    master.connect().await.unwrap();
    for _ in 0..100 {
        if master.is_initialized() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(master.is_initialized());

    master.refresh_counters(1).await.unwrap();
    let mut ok = false;
    for _ in 0..100 {
        {
            let rd = master.received_data().read().await;
            if let Some(m) = rd.ca_map(1) {
                if let Some(p) = m.get(258, AsduTypeId::MItNa1) {
                    if let DataPointValue::IntegratedTotal { value, .. } = p.value {
                        if value == 5678 {
                            ok = true;
                        }
                    }
                }
            }
        }
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok, "运行累计量召唤后 RRI=258 应更新为 5678");

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 链路地址不匹配时:对端不响应复位链路 → 主站不会误判在线。
#[tokio::test]
async fn ft12_master_reports_error_when_link_address_unanswered() {
    // 从站链路地址=5, 主站用 7 → 复位链路帧被丢弃, 收不到 E5。
    let (mut slave, port) = spawn_slave(5).await;
    let mut master = Iec102Ft12Master::new(Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address: 7,
        common_address: 1,
        poll_interval: Duration::from_millis(200),
        timeout: Duration::from_millis(200),
        max_retries: 2,
        ..Default::default()
    });
    master.connect().await.unwrap();
    // 等重试用尽(2 × 200ms + 余量)
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(!master.is_initialized(), "链路地址不对时不应判在线");
    let st = master.state();
    assert!(
        matches!(st, iec104sim_core::master::MasterState::Error),
        "复位链路失败应报 Error, 实际 {st:?}"
    );
    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

/// 串口分支: 设备路径不存在时应给出可读错误(不做 panic),不误判在线。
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
        link_address: 1,
        common_address: 1,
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

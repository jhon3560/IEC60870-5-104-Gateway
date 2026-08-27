//! IEC102 主站端到端测试(步骤2):
//! 起真实 102 从站模拟器(`iec104sim_core::iec102_slave::Iec102SlaveServer`),
//! 连接 Iec102Master,refresh_all 下发 C_CI_NA_2 → 从站回送 M_IT_TA_2 累计量 →
//! received_data 出现 KWH 点。

use iec104master_app_lib::iec102::{Iec102Config, Iec102Master};
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::iec102::{
    encode_iec102_frame, AccumulatedQuantity, Iec102Asdu, Iec102Object, Iec102TypeId,
};
use iec104sim_core::iec102_slave::{Iec102SlaveConfig, Iec102SlaveServer};
use iec104sim_core::types::AsduTypeId;
use std::time::Duration;

/// 构造一个 M_IT_TA_2(类型2,4字节计费累计量)响应帧(备用,handle_apdu 用)。
fn m_it_ta_2_frame(ca: u16, rri: u16, value: u32) -> Vec<u8> {
    let asdu = Iec102Asdu {
        type_id: Iec102TypeId::MItTa2,
        cause: 3,
        common_address: ca,
        sq: false,
        objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
            rri,
            value,
            value_bytes: 4,
            iv: false,
            cy: false,
            ca_adj: false,
            sequence: 0,
            timestamp: None,
        })],
    };
    encode_iec102_frame(0, 0, &asdu)
}

/// 端到端: 连真实 102 从站模拟器 → refresh_all(C_CI_NA_2) → 收到 M_IT_TA_2 → KWH 点。
#[tokio::test]
async fn iec102_master_summon_to_kwh_point() {
    // 1) 起真实 102 从站(默认计费 RRI=258 值=12345;运行 RRI=258 值=5678)。
    let mut slave = Iec102SlaveServer::new(Iec102SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port: 0,
        common_address: 1,
    });
    slave.start().await.expect("从站应启动");
    let addr = slave.addr().await.expect("从站应有监听地址");

    // 2) Iec102Master 连接从站。
    let mut master = Iec102Master::new(Iec102Config {
        target_address: "127.0.0.1".into(),
        port: addr.port(),
        common_address: 1,
        t0: 3,
        t1: 15,
        t2: 10,
        t3: 20,
        k: 12,
        w: 8,
    });

    master.connect().await.expect("连接应成功");
    assert!(master.is_initialized(), "连接成功后应已完成 STARTDT 握手");

    // 3) refresh_all → C_CI_NA_2 → 从站回 M_IT_TA_2(计费累计量)。
    master.refresh_all(1).await.expect("下发 C_CI_NA_2 应成功");

    // 4) 等待 KWH 累计量点进入 received_data。
    let mut found = false;
    for _ in 0..50 {
        let rd = master.received_data().read().await;
        if let Some(map) = rd.ca_map(1) {
            if let Some(dp) = map.get(258, AsduTypeId::MItNa1) {
                assert_eq!(dp.ioa, 258);
                assert_eq!(dp.asdu_type, AsduTypeId::MItNa1);
                assert!(matches!(
                    dp.value,
                    iec104sim_core::data_point::DataPointValue::IntegratedTotal { value: 12345, .. }
                ));
                found = true;
                break;
            }
        }
        drop(rd);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(found, "连真实 102 从站后,应在 received_data 中看到 KWH(累计量)点 258=12345");

    // 5) refresh_counters → C_CI_NI_2 → 从站回 M_IT_TG_2(运行累计量)。
    master.refresh_counters(1).await.expect("下发 C_CI_NI_2 应成功");
    let mut got_runtime = false;
    for _ in 0..50 {
        let rd = master.received_data().read().await;
        if let Some(map) = rd.ca_map(1) {
            if let Some(dp) = map.get(258, AsduTypeId::MItNa1) {
                if matches!(
                    dp.value,
                    iec104sim_core::data_point::DataPointValue::IntegratedTotal { value: 5678, .. }
                ) {
                    got_runtime = true;
                    break;
                }
            }
        }
        drop(rd);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(got_runtime, "连真实 102 从站后,运行累计量召唤应收到 KWH 点 258=5678");

    master.disconnect().await.expect("断开应成功");
    slave.stop().await;
}

/// handle_apdu 喂帧路径(不经网络): 召唤→累计量→KWH 点。
#[tokio::test]
async fn iec102_handle_apdu_produces_kwh_point() {
    let master = Iec102Master::new(Iec102Config {
        target_address: "127.0.0.1".into(),
        port: 2404,
        common_address: 1,
        t0: 3, t1: 15, t2: 10, t3: 20, k: 12, w: 8,
    });
    let frame = m_it_ta_2_frame(1, 77, 4242);
    let asdu = master.handle_apdu(&frame).await.expect("解码应成功");
    assert_eq!(asdu.common_address, 1);
    let rd = master.received_data().read().await;
    let dp = rd.ca_map(1).unwrap().get(77, AsduTypeId::MItNa1).expect("应有 KWH 点");
    assert!(matches!(
        dp.value,
        iec104sim_core::data_point::DataPointValue::IntegratedTotal { value: 4242, .. }
    ));
}

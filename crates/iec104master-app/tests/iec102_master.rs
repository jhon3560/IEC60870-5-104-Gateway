//! IEC102 主站端到端测试:
//! 起一个最小 102 从站(TCP + STARTDT 握手 + 应答 C_CI_NA_2 回送累计量),
//! 连接 Iec102Master,refresh_all 下发 C_CI_NA_2,断言 received_data 出现 KWH 点。

use iec104master_app_lib::iec102::{Iec102Config, Iec102Master};
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::iec102::{
    encode_iec102_frame, Iec102Asdu, Iec102Object, Iec102TypeId, AccumulatedQuantity,
};
use iec104sim_core::types::AsduTypeId;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];

/// 构造一个 M_IT_TA_2(类型2,4字节计费累计量)响应帧。
fn m_it_ta_2_frame(ca: u16, rri: u16, value: u32) -> Vec<u8> {
    let asdu = Iec102Asdu {
        type_id: Iec102TypeId::MItTa2,
        cause: 3, // 突发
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

/// 从 socket 读取一个完整 APDU(按 0x68 长度字段拆包)。
async fn read_apdu(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.unwrap();
    let frame_len = hdr[1] as usize + 2;
    let mut rest = vec![0u8; frame_len - 2];
    if !rest.is_empty() {
        stream.read_exact(&mut rest).await.unwrap();
    }
    let mut out = hdr.to_vec();
    out.extend_from_slice(&rest);
    out
}

/// 最小 102 从站: 握手 + 应答一次性累计量召唤。
async fn spawn_102_slave() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        // 1) 等 STARTDT ACT。
        let act = read_apdu(&mut stream).await;
        assert_eq!(act[..6], STARTDT_ACT, "应收到 STARTDT ACT");
        // 2) 回 STARTDT CON。
        stream.write_all(&STARTDT_CON).await.unwrap();
        // 3) 等召唤命令(C_CI_NA_2,类型 104)。
        let req = read_apdu(&mut stream).await;
        assert!(req.len() >= 7, "命令帧过短");
        assert_eq!(req[6], Iec102TypeId::CCiNa2 as u8, "应收到 C_CI_NA_2 召唤");
        // 4) 回一条 M_IT_TA_2 累计量(CA=1, RRI=0x0102, 值=123456)。
        let resp = m_it_ta_2_frame(1, 0x0102, 123456);
        stream.write_all(&resp).await.unwrap();
        // 5) 保持连接片刻,供主站收包循环消费。
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = stream.shutdown().await;
    });
    addr
}

#[tokio::test]
async fn iec102_master_summon_to_kwh_point() {
    let addr = spawn_102_slave().await;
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
    // STARTDT 已确认,I 帧可发。
    assert!(master.is_initialized(), "连接成功后应已完成 STARTDT 握手");

    master.refresh_all(1).await.expect("下发 C_CI_NA_2 应成功");

    // 轮询等待累计量点进入 received_data。
    let mut found = false;
    for _ in 0..50 {
        let rd = master.received_data().read().await;
        let map = rd.ca_map(1);
        if let Some(map) = map {
            if let Some(dp) = map.get(0x0102, AsduTypeId::MItNa1) {
                assert_eq!(dp.ioa, 0x0102);
                assert_eq!(dp.asdu_type, AsduTypeId::MItNa1);
                assert!(matches!(
                    dp.value,
                    iec104sim_core::data_point::DataPointValue::IntegratedTotal { value: 123456, .. }
                ));
                found = true;
                break;
            }
        }
        drop(rd);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(found, "应在 received_data 中看到 KWH(累计量)点");

    master.disconnect().await.expect("断开应成功");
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

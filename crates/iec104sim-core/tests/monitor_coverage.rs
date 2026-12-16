//! 监视方向协议覆盖回归(M_EP / M_PS / CP24 时标 / M_EI / QCC 冻结 / 测试位)。
//!
//! 对照 IEC 60870-5-101/104 标准与 lib60870 参考实现:
//! - M_EP_TD/TE/TF_1 (38/39/40): SE/SEP/OCI + [QDP] + CP16(2) + CP56(7),定长元素;
//! - M_PS_NA_1 (20): SCD(4) + QDS(1),每对象 16 个单点;
//! - CP24 (TA): 分钟+毫秒,主站以本地时钟重建完整时刻;
//! - M_EI_NA_1 (70): STARTDT 后发送,COT=4,主站记录 initialized;
//! - C_CI QCC: FRZ(bit6-7)=0 读/1 冻结/2 冻结复位/3 复位,RQT(bit0-5)=5 通用。

mod common;

use common::harness::{free_port, MasterBuilder, SlaveBuilder};
use chrono::Timelike;
use common::helpers::{
    collect_iframe_bytes, master_point_value, slave_point_value, wait_for_log_event, DEFAULT_TIMEOUT,
};
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::log_entry::FrameLabel;
use iec104sim_core::master::MasterConnection;
use iec104sim_core::slave::{RemoteOperationConfig, SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use std::sync::Arc;
use std::time::Duration;

fn ops() -> RemoteOperationConfig {
    RemoteOperationConfig::default()
}

/// 手工构造一个含指定点的从站(替代默认点集)。返回 (slave, port, log)。
async fn spawn_slave_with(
    points: Vec<(u32, AsduTypeId, DataPointValue)>,
) -> (SlaveServer, u16, Arc<iec104sim_core::log_collector::LogCollector>) {
    let port = free_port();
    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let log = Arc::new(iec104sim_core::log_collector::LogCollector::new());
    let mut slave = SlaveServer::new(transport).with_log_collector(log.clone());
    slave.set_remote_ops(ops()).await;
    let mut station = Station::new(1, "test");
    for (ioa, t, v) in points {
        station.data_points.insert(DataPoint::with_value(ioa, t, v));
    }
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    (slave, port, log)
}

async fn wait_initialized(master: &MasterConnection) {
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    while !master.is_initialized() {
        if tokio::time::Instant::now() >= deadline {
            panic!("master never received M_EI_NA_1");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// M_EI: STARTDT 后从站自动发送,主站置 initialized
// ---------------------------------------------------------------------------

#[tokio::test]
async fn slave_sends_m_ei_after_startdt_and_master_records_it() {
    let (mut slave, port, log) = spawn_slave_with(vec![(
        1,
        AsduTypeId::MSpNa1,
        DataPointValue::SinglePoint { value: true },
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).connect().await;
    // 从站 STARTDT 后应发出 M_EI_NA_1(I 帧,类型 70)。
    let ev = wait_for_log_event(&log, |e| {
        matches!(e.frame_label, FrameLabel::EndOfInitialization) && e.raw_bytes.is_some()
    }, DEFAULT_TIMEOUT)
    .await
    .expect("slave should send M_EI after STARTDT");
    let raw = ev.raw_bytes.unwrap();
    assert_eq!(raw[6], 70, "ASDU type must be M_EI_NA_1 (70)");
    assert_eq!(raw[8] & 0x3F, 4, "COT must be initialized (4)");
    // 主站应记录 initialized。
    wait_initialized(&master.conn).await;
    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

// ---------------------------------------------------------------------------
// M_EP_TD_1 (38): 标准定长元素 roundtrip(从站编码 → 主站解码)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn m_ep_td_roundtrip_standard_layout() {
    let (mut slave, port, log) = spawn_slave_with(vec![(
        7,
        AsduTypeId::MEpTd1,
        DataPointValue::DoublePoint { value: 2 }, // ON
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).with_log(log.clone()).connect().await;
    wait_initialized(&master.conn).await;
    master.conn.send_interrogation(1).await.unwrap();
    // 等待主站收到 IOA=7 的 M_EP_TD 点。
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    loop {
        let v = master_point_value(&master.conn, 1, 7, AsduTypeId::MEpTd1).await;
        if v.is_ok() {
            assert!(matches!(v.unwrap(), DataPointValue::DoublePoint { value: 2 }), "state must decode to ON");
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("master did not receive M_EP_TD point");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // 主站收到的字节布局: SE(1) + CP16(2) + CP56(7) = 10 字节元素。
    let frames = collect_iframe_bytes(&log, iec104sim_core::log_entry::Direction::Rx).await;
    let ep = frames.iter().find(|f| f.len() > 6 && f[6] == 38).expect("slave should emit M_EP_TD_1 frame");
    // 帧长 = 6(APCI) + 6(ASDU头 2/2/3) + 3(IOA) + 10(元素) = 25。
    assert_eq!(ep.len(), 6 + 6 + 3 + 10, "M_EP_TD_1 frame must be 25 bytes, got {}", ep.len());
    let elem = &ep[15..25];
    assert_eq!(elem[0] & 0x03, 2, "SE state = ON");
    // CP56 位于元素尾部 7 字节(offset 3)。
    assert_eq!(elem[3..].len(), 7, "CP56 timestamp at element tail");
    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

// ---------------------------------------------------------------------------
// CP24 (TA): 主站以本地时钟重建完整时刻
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cp24_ta_timestamp_reconstructed_on_master() {
    let (mut slave, port, _log) = spawn_slave_with(vec![(
        3,
        AsduTypeId::MSpTa1,
        DataPointValue::SinglePoint { value: true },
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).connect().await;
    wait_initialized(&master.conn).await;
    master.conn.send_interrogation(1).await.unwrap();
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    loop {
        let data = master.conn.received_data.read().await;
        let p = data.ca_map(1).and_then(|m| m.get(3, AsduTypeId::MSpTa1).cloned());
        if let Some(p) = p {
            // CP24 只有分钟+毫秒;重建时刻应为"当前小时内的该分钟"。
            let ts = p.timestamp.expect("CP24 timestamp must be reconstructed, not dropped");
            let now = chrono::Utc::now();
            let diff = (now - ts).num_seconds().abs();
            assert!(diff <= 120, "reconstructed time too far from now: {}s", diff);
            assert_eq!(ts.minute() % 60, ts.minute(), "minute field valid");
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("master did not receive CP24 point");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

// ---------------------------------------------------------------------------
// M_PS_NA_1 (20): SCD 位图在从站编码/主站解码间保持位信息
// ---------------------------------------------------------------------------

#[tokio::test]
async fn m_ps_na_slave_emits_scd_and_master_decodes() {
    let (mut slave, port, log) = spawn_slave_with(vec![(
        100,
        AsduTypeId::MpsNa1,
        DataPointValue::SinglePoint { value: true },
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).with_log(log.clone()).connect().await;
    wait_initialized(&master.conn).await;
    master.conn.send_interrogation(1).await.unwrap();
    // 先等主站收到展开的单点(SCD 单对象 → 16 个点,IOA 100..115),再做字节级检查。
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    loop {
        let v = master_point_value(&master.conn, 1, 100, AsduTypeId::MpsNa1).await;
        if v.is_ok() {
            assert!(matches!(v.unwrap(), DataPointValue::SinglePoint { value: true }));
            let v101 = master_point_value(&master.conn, 1, 101, AsduTypeId::MpsNa1).await.unwrap();
            assert!(matches!(v101, DataPointValue::SinglePoint { value: false }));
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("master did not receive expanded M_PS points");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // 主站收到的字节: SCD(4)+QDS(1) 且 bit0=1(该点值)。
    let frames = collect_iframe_bytes(&log, iec104sim_core::log_entry::Direction::Rx).await;
    let ps = frames.iter().find(|f| f.len() > 6 && f[6] == 20).expect("slave should emit M_PS_NA_1");
    let elem = &ps[15..20];
    assert_eq!(elem[0] & 0x01, 1, "SCD bit0 must reflect point value");
    assert_eq!(&elem[4..], &[0u8], "QDS=good");
    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

// ---------------------------------------------------------------------------
// GI 组召唤(QOI=21-36):已支持(分组过滤见 gi_group_interrogation.rs)。
// 本从站点位未分组(group=0) → 组 1 应获激活确认,但不随组召唤上送任何点位。
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gi_group_interrogation_activates_and_excludes_ungrouped_points() {
    let (mut slave, port, log) = spawn_slave_with(vec![(
        100,
        AsduTypeId::MSpNa1,
        DataPointValue::SinglePoint { value: true },
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).connect().await;
    wait_initialized(&master.conn).await;
    // QOI=21(组 1):ACT_CON 应确认第 1 组;未分组点位(group=0)不得上送。
    master.conn.send_interrogation_with_qoi(1, Some(21), None).await.unwrap();
    let ev = wait_for_log_event(
        &log,
        |e| e.detail.contains("GI 组召唤激活确认"),
        DEFAULT_TIMEOUT,
    )
    .await
    .expect("group GI should be positively confirmed");
    assert!(ev.detail.contains("CA=1"), "log should mention CA=1, got {}", ev.detail);
    assert!(
        ev.detail.contains("第 1 组"),
        "log should mention group 1, got {}",
        ev.detail
    );
    // 给组召唤扫描留出时间,确认未分组点位未作为数据上送。
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ungrouped = master_point_value(&master.conn, 1, 100, AsduTypeId::MSpNa1).await;
    assert!(
        ungrouped.is_err(),
        "ungrouped point (group=0) must not be sent by group 1 GI, got {ungrouped:?}"
    );
    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

// ---------------------------------------------------------------------------
// QCC 冻结语义: FRZ=2 冻结并复位 → FRZ=0 读冻结值;组召唤回否定确认
// ---------------------------------------------------------------------------

#[tokio::test]
async fn qcc_freeze_and_read_semantics() {
    let (mut slave, port, log) = spawn_slave_with(vec![(
        201,
        AsduTypeId::MItNa1,
        DataPointValue::IntegratedTotal { value: 1000, carry: false, sequence: 0, adjusted: false },
    )])
    .await;
    let mut master = MasterBuilder::new(port, 1).connect().await;
    wait_initialized(&master.conn).await;

    // 1) FRZ=2(冻结并复位): 只回确认,不上送;从站计数值归零。
    master.conn.send_counter_read_with_qcc(1, Some((2 << 6) | 5), None).await.unwrap();
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    loop {
        let v = slave_point_value(&slave, 1, 201, AsduTypeId::MItNa1).await.unwrap();
        if matches!(v, DataPointValue::IntegratedTotal { value: 0, .. }) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("slave counter was not reset after freeze+reset, got {:?}", v);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 2) FRZ=0(读): 上送冻结值(1000),主站收到冻结快照。
    master.conn.send_counter_read_with_qcc(1, Some(5), None).await.unwrap();
    let deadline = tokio::time::Instant::now() + DEFAULT_TIMEOUT;
    loop {
        let v = master_point_value(&master.conn, 1, 201, AsduTypeId::MItNa1).await;
        if let Ok(DataPointValue::IntegratedTotal { value, .. }) = v {
            assert_eq!(value, 1000, "FRZ=0 read must return the frozen value");
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("master did not receive frozen counter value");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 3) RQT=1(组召唤): 本从站无分组模型 → 否定确认(COT=7 + P/N)。
    master.conn.send_counter_read_with_qcc(1, Some(1), None).await.unwrap();
    let ev = wait_for_log_event(
        &log,
        |e| e.detail.contains("组召唤不支持"),
        DEFAULT_TIMEOUT,
    )
    .await
    .expect("group interrogation should be negatively confirmed");
    assert!(ev.detail.contains("RQT=1"), "log should mention RQT, got {}", ev.detail);

    let _ = master.shutdown().await;
    let _ = slave.stop().await;
}

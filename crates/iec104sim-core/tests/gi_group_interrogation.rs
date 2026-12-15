//! 分组召唤(IEC 60870-5-101 §7.2.6.1:QOI 21..36 = 第 1..16 组)回归测试。
//!
//! 语义:
//! - 站召唤 QOI=20 上送全部过程点, 数据帧 COT=20;
//! - 组召唤 QOI=20+g 只上送 `DataPoint.group == g` 的点, 数据帧 COT = QOI;
//! - group=0(未分组)只随站召唤上送。

use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::slave::{SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use tokio::time::{sleep, Duration};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// 从主站通信日志里统计收到的 M_SP_NA_1 I 帧(按发送方向 Rx)的 (IOA, COT)。
/// 用 decode::parse_frame_full 解析, 对打包帧(SQ=1 / 多对象)天然兼容。
async fn received_single_points(master: &MasterConnection) -> Vec<(u32, u8)> {
    let Some(lc) = master.log_collector.clone() else { return Vec::new() };
    let entries = lc.get_all().await;
    let mut out = Vec::new();
    for e in entries {
        if !matches!(e.direction, iec104sim_core::log_entry::Direction::Rx) {
            continue;
        }
        let Some(raw) = e.raw_bytes.clone() else { continue };
        let Ok(pf) = iec104sim_core::decode::parse_frame_full(&raw) else { continue };
        let Some(asdu) = pf.asdu else { continue };
        if asdu.type_id != 1 {
            continue; // 只看 M_SP_NA_1
        }
        for o in &asdu.objects {
            out.push((o.ioa, asdu.cot));
        }
    }
    out
}

#[tokio::test]
async fn group_interrogation_returns_only_that_group_with_qoi_cot() {
    let port = free_port();
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    let mut station = Station::new(1, "grp");
    // 点位: 1/2 属于第 1 组, 3 属于第 2 组, 4 未分组(group=0)。
    for (ioa, group) in [(1u32, 1u8), (2, 1), (3, 2), (4, 0)] {
        let mut dp = DataPoint::new(ioa, AsduTypeId::MSpNa1);
        dp.value = DataPointValue::SinglePoint { value: ioa % 2 == 1 };
        dp.group = group;
        station.data_points.insert(dp);
    }
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let log = std::sync::Arc::new(iec104sim_core::log_collector::LogCollector::new());
    log.set_enabled(true);
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    });
    master.log_collector = Some(log);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    // 1) 组召唤第 1 组(QOI=21):只有 IOA 1、2, 数据 COT=21。
    master.send_group_interrogation(1, 1).await.unwrap();
    sleep(Duration::from_millis(800)).await;
    let got = received_single_points(&master).await;
    let mut ioas: Vec<u32> = got.iter().map(|(ioa, _)| *ioa).collect();
    ioas.sort();
    assert_eq!(ioas, vec![1, 2], "第 1 组应只带 IOA 1/2, 实际 {ioas:?} (全部: {got:?})");
    assert!(got.iter().all(|(_, cot)| *cot == 21), "组召唤数据 COT 应为 21, 实际 {got:?}");

    // 2) 组召唤第 2 组(QOI=22):只有 IOA 3, COT=22。
    master.send_group_interrogation(1, 2).await.unwrap();
    sleep(Duration::from_millis(800)).await;
    let all = received_single_points(&master).await;
    let g2: Vec<(u32, u8)> = all.iter().copied().filter(|(ioa, cot)| *ioa == 3 && *cot == 22).collect();
    assert_eq!(g2.len(), 1, "第 2 组应带 IOA 3 且 COT=22, 实际 {all:?}");

    // 3) 站召唤(QOI=20)带全部 4 个点(group=0 也带), COT=20。
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(800)).await;
    let all = received_single_points(&master).await;
    let cot20: std::collections::BTreeSet<u32> =
        all.iter().filter(|(_, cot)| *cot == 20).map(|(ioa, _)| *ioa).collect();
    assert_eq!(
        cot20,
        std::collections::BTreeSet::from([1u32, 2, 3, 4]),
        "站召唤应带全部点(含未分组), 实际 {all:?}"
    );

    // 4) 组号非法: 主站侧直接拒绝。
    assert!(master.send_group_interrogation(1, 0).await.is_err());
    assert!(master.send_group_interrogation(1, 17).await.is_err());

    master.disconnect().await.unwrap();
}

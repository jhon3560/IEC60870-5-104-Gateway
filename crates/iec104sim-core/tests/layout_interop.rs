//! 非默认地址域布局(CA=1/COT=1/IOA=2)端到端互通:
//! 从站与主站都配置 1/1/2 布局时,总召数据往返正确。
//! 同时验证默认布局(2/2/3)不受影响。

use iec104sim_core::layout::AsduLayout;
use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::slave::{SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use tokio::time::{sleep, Duration};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[tokio::test]
async fn gi_roundtrip_with_1_1_2_layout() {
    let layout = AsduLayout { ca_len: 1, cot_len: 1, ioa_len: 2, ..Default::default() };
    let port = free_port();

    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        layout,
        ..Default::default()
    });
    slave.add_station(Station::with_default_points(1, "compact", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        layout,
        gi_with_ioa: true,
        ..Default::default()
    });
    master.connect().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(1500)).await;

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map missing after GI");
        assert!(
            map.get(1, AsduTypeId::MSpNa1).is_some(),
            "1/1/2 布局下 M_SP_NA_1 @IOA=1 应收到的"
        );
        assert!(
            map.get(1, AsduTypeId::MMeNc1).is_some(),
            "1/1/2 布局下 M_ME_NC_1 @IOA=1 应收到的"
        );
    }

    // 遥控同样走非默认布局: 单点命令 → 从站写回 COT=3 变位。
    master.send_single_command(1, true, false, 1, 0, 6).await.unwrap();
    sleep(Duration::from_millis(1000)).await;
    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map missing after command");
        let p = map.get(1, AsduTypeId::MSpNa1).expect("command writeback missing");
        assert!(
            matches!(p.value, iec104sim_core::data_point::DataPointValue::SinglePoint { value: true }),
            "命令执行后应收到值为 ON 的写回"
        );
    }
}

#[tokio::test]
async fn default_layout_still_interops() {
    let port = free_port();
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    slave.add_station(Station::with_default_points(1, "std", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    });
    master.connect().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(1500)).await;
    let data = master.received_data.read().await;
    assert!(data.ca_map(1).unwrap().get(1, AsduTypeId::MSpNa1).is_some());
}

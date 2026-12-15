use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::slave::{RemoteOperationConfig, SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use tokio::time::{sleep, Duration};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

// =========================================================================
// Test: Single command direct execute — writeback to slave + spontaneous to master
// =========================================================================
#[tokio::test]
async fn test_single_command_writeback() {
    let port = free_port();

    // Start slave
    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.add_station(Station::with_default_points(1, "Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    // Connect master
    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    // Send GI to populate master data
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // Verify GI populated IOA=1
    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after GI");
        assert!(map.get(1, AsduTypeId::MSpNa1).is_some(), "IOA=1 should exist after GI");
    }

    // Send single command: IOA=1, value=true, select=false (direct execute), QU=0, COT=6 (activation)
    master.send_single_command(1, true, false, 1, 0, 6).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // Check slave memory was updated
    {
        let stations = slave.stations.read().await;
        let st = stations.get(&1).unwrap();
        let point = st.data_points.get(1, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: true },
            "Slave data point should be SinglePoint(true)");
    }

    // Check master received the spontaneous update (COT=3)
    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after writeback");
        let point = map.get(1, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: true },
            "Master should see SinglePoint(true) via COT=3 writeback");
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Test: Double command writeback
// =========================================================================
#[tokio::test]
async fn test_double_command_writeback() {
    let port = free_port();

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.add_station(Station::with_default_points(1, "Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // IOA=1 has every ASDU type (with_default_points shares IOA 1..=N across all types).
    // QU=0, COT=6
    master.send_double_command(1, 2, false, 1, 0, 6).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    {
        let stations = slave.stations.read().await;
        let point = stations.get(&1).unwrap().data_points.get(1, AsduTypeId::MDpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::DoublePoint { value: 2 },
            "Slave DP IOA=1 should be 2");
    }

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist");
        let point = map.get(1, AsduTypeId::MDpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::DoublePoint { value: 2 },
            "Master should see DP=2 via writeback");
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Test: Setpoint float writeback
// =========================================================================
#[tokio::test]
async fn test_setpoint_float_writeback() {
    let port = free_port();

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.add_station(Station::with_default_points(1, "Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // IOA=1 has every ASDU type, including M_ME_NC_1. QL=0, COT=6
    master.send_setpoint_float(1, 42.5, false, 1, 0, 6).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    {
        let stations = slave.stations.read().await;
        let point = stations.get(&1).unwrap().data_points.get(1, AsduTypeId::MMeNc1).unwrap();
        assert_eq!(point.value, DataPointValue::ShortFloat { value: 42.5 },
            "Slave float should be 42.5");
    }

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist");
        let point = map.get(1, AsduTypeId::MMeNc1).unwrap();
        assert_eq!(point.value, DataPointValue::ShortFloat { value: 42.5 },
            "Master should see float=42.5 via writeback");
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Regression: legacy automatic mapping remains available as an explicit opt-in.
// =========================================================================
#[tokio::test]
async fn test_all_control_types_map_to_monitor_points() {
    let port = free_port();
    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave
        .add_station(Station::with_default_points(1, "Test", 1))
        .await
        .unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(200)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    master
        .send_single_command(1, true, false, 1, 0, 6)
        .await
        .unwrap();
    master
        .send_double_command(1, 2, false, 1, 0, 6)
        .await
        .unwrap();
    master
        .send_step_command(1, 2, false, 1, 0, 6)
        .await
        .unwrap();
    master
        .send_setpoint_normalized(1, 16384, false, 1, 0, 6)
        .await
        .unwrap();
    master
        .send_setpoint_scaled(1, 1234, false, 1, 0, 6)
        .await
        .unwrap();
    master
        .send_setpoint_float(1, 42.5, false, 1, 0, 6)
        .await
        .unwrap();
    sleep(Duration::from_millis(800)).await;

    let stations = slave.stations.read().await;
    let points = &stations.get(&1).unwrap().data_points;
    assert_eq!(
        points.get(1, AsduTypeId::MSpNa1).unwrap().value,
        DataPointValue::SinglePoint { value: true }
    );
    assert_eq!(
        points.get(1, AsduTypeId::MDpNa1).unwrap().value,
        DataPointValue::DoublePoint { value: 2 }
    );
    assert_eq!(
        points.get(1, AsduTypeId::MStNa1).unwrap().value,
        DataPointValue::StepPosition {
            value: 1,
            transient: false,
        }
    );
    assert_eq!(
        points.get(1, AsduTypeId::MMeNa1).unwrap().value,
        DataPointValue::Normalized {
            // 16384 / 32768 = 0.5(标准分母 32768;旧实现用 32767 → 0.500015)
            value: 0.5,
        }
    );
    assert_eq!(
        points.get(1, AsduTypeId::MMeNb1).unwrap().value,
        DataPointValue::Scaled { value: 1234 }
    );
    assert_eq!(
        points.get(1, AsduTypeId::MMeNc1).unwrap().value,
        DataPointValue::ShortFloat { value: 42.5 }
    );
    drop(stations);

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Test: SbO (Select-before-Operate) single command
// =========================================================================
#[tokio::test]
async fn test_sbo_single_command() {
    let port = free_port();

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.add_station(Station::with_default_points(1, "Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // Build SbO frames for IOA=1, value=true
    let ca: u16 = 1;
    let ioa: u32 = 1;
    let ca_bytes = ca.to_le_bytes();
    let ioa_bytes = ioa.to_le_bytes();
    let select_frame = vec![
        0x68, 0x0E, 0x00, 0x00, 0x00, 0x00,
        45, 0x01, 6, 0x00,
        ca_bytes[0], ca_bytes[1],
        ioa_bytes[0], ioa_bytes[1], ioa_bytes[2],
        0x81, // value=true, select=true
    ];
    let execute_frame = vec![
        0x68, 0x0E, 0x00, 0x00, 0x00, 0x00,
        45, 0x01, 6, 0x00,
        ca_bytes[0], ca_bytes[1],
        ioa_bytes[0], ioa_bytes[1], ioa_bytes[2],
        0x01, // value=true, select=false
    ];

    let result = master.send_control_with_sbo(
        select_frame, execute_frame, ioa,
        "SbO单点",
        iec104sim_core::log_entry::FrameLabel::SingleCommand,
        ca,
    ).await;

    assert!(result.is_ok(), "SbO should succeed: {:?}", result.err());
    let r = result.unwrap();
    assert!(r.steps.len() >= 3, "SbO should have >=3 steps, got {}", r.steps.len());

    sleep(Duration::from_millis(2000)).await;

    {
        let stations = slave.stations.read().await;
        let point = stations.get(&1).unwrap().data_points.get(1, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: true },
            "After SbO, slave should have SP=true");
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Test: Batch add data points with GI verification
// =========================================================================
#[tokio::test]
async fn test_batch_add_then_gi() {
    let port = free_port();

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    let mut station = Station::new(1, "Test");
    station.batch_add_points(1, 10, AsduTypeId::MMeNc1, "FL").unwrap();
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after GI");
        for ioa in 1u32..=10 {
            let point = map.get(ioa, AsduTypeId::MMeNc1).unwrap_or_else(|| panic!("IOA={} should exist after GI", ioa));
            assert!(
                matches!(point.value, DataPointValue::ShortFloat { .. }),
                "IOA={} should be ShortFloat, got {:?}",
                ioa,
                point.value
            );
        }
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// Test: Batch add different types at same IOA range, both coexist via GI
// =========================================================================
#[tokio::test]
async fn test_batch_add_coexist_then_gi() {
    let port = free_port();

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    let mut station = Station::new(1, "Test");
    station.batch_add_points(1, 5, AsduTypeId::MSpNa1, "SP").unwrap();
    station.batch_add_points(1, 5, AsduTypeId::MMeNc1, "FL").unwrap();
    assert_eq!(station.data_points.len(), 10); // 5 SP + 5 FL coexist
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(2000)).await;

    // Master should have received both types for IOA 1-5
    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after GI");
        for ioa in 1u32..=5 {
            assert!(map.get(ioa, AsduTypeId::MSpNa1).is_some(), "IOA={} SP should exist after GI", ioa);
            assert!(map.get(ioa, AsduTypeId::MMeNc1).is_some(), "IOA={} FL should exist after GI", ioa);
        }
    }

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

// =========================================================================
// M4 残余回归: 同一 (CA, IOA, 类型) 的并发遥控必须串行, 确认不得互相顶包。
// 协议无事务号, 若不串行化, 两条并发命令的 COT=7 确认会互相"认领"。
// =========================================================================
#[tokio::test]
async fn concurrent_same_key_controls_are_serialized() {
    let port = free_port();
    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.add_station(Station::with_default_points(1, "Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(800)).await;

    // 两条同键(CA=1, IOA=1, 类型=45=M_PA_NA_1)命令并发下发。
    let m1 = &master;
    let (r1, r2) = tokio::join!(
        m1.send_single_command(1, true, false, 1, 0, 6),
        async {
            sleep(Duration::from_millis(20)).await;
            m1.send_single_command(1, true, false, 1, 0, 6).await
        }
    );
    assert!(r1.is_ok(), "第一条命令应成功: {r1:?}");
    assert!(r2.is_ok(), "第二条同键命令应成功(被串行化, 不抢确认): {r2:?}");

    master.disconnect().await.unwrap();
    // 让从站收尾
    drop(slave);
}

// =========================================================================
// IOA 越界回归: 超过布局 ioa_len 的 IOA 必须报错而不是截断成另一个测点。
// =========================================================================
#[tokio::test]
async fn ioa_beyond_layout_is_rejected() {
    let port = free_port();
    let cfg = MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    };
    let master = MasterConnection::new(cfg);
    // 未连接也会先做参数校验(先于 send_frame)。
    let r = master.send_single_command(0x100_0000, true, false, 1, 0, 6).await;
    assert!(r.is_err(), "IOA 超过 24 位应被拒绝: {r:?}");
    let msg = format!("{}", r.unwrap_err());
    assert!(msg.contains("ioa_len") || msg.contains("超出"), "错误应说明原因: {msg}");

    // 2 字节 IOA 布局: 0x10000 越界
    let mut layout = iec104sim_core::layout::AsduLayout::default();
    layout.ioa_len = 2;
    let mut cfg2 = MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        ..Default::default()
    };
    cfg2.layout = layout;
    let m2 = MasterConnection::new(cfg2);
    assert!(m2.send_single_command(0x1_0000, true, false, 1, 0, 6).await.is_err());
    // 边界值应通过校验(连接失败是另一回事, 但不应是"超出布局")
    let r = m2.send_single_command(0xFFFF, true, false, 1, 0, 6).await;
    if let Err(e) = r {
        assert!(!format!("{e}").contains("超出地址布局"), "0xFFFF 应合法: {e}");
    }
}

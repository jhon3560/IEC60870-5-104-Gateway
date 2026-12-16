//! 2026-12 审计回归:Modbus 主站异常/非标/竞态用例(见 /tmp/audit/legacy-protocols.md)。
//!
//! 覆盖:
//! - TCP 无响应超时(旧 tokio-modbus 无超时 → 轮询永久挂起、链路假在线);
//! - TCP 非标从站:错事务号 / 错 Unit ID / 额外字节 / 分片应答(应容忍并读对);
//!   短响应 / 异常码 / 错功能码 / MBAP 长度异常 / 写回显不一致(应明确报错不 panic);
//! - 部分区失败(某区回异常码或短响应):其它区数据照常入库、失败点保留旧值标 invalid、
//!   链路保持在线(旧实现整轮丢弃 + 3 次后判 Failed);
//! - RTU 迟到应答:上一超时事务的迟到帧不得被下一次事务误认(同从站号+同功能码)。

use iec104master_app_lib::modbus::master::{ModbusConfig, ModbusMaster, TransportConfig};
use iec104master_app_lib::modbus::rtu::{crc16, RtuBus, RtuTransport};
use iec104master_app_lib::modbus::tcp::TcpTransport;
use iec104master_app_lib::modbus::ModbusTransport;
use iec104master_app_lib::scada_db::Point;
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::master::MasterState;
use iec104sim_core::types::AsduTypeId;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn mk_point(point_id: i32, category: &str, area: &str, data_type: &str) -> Point {
    Point {
        id: 0,
        station_id: "RTU001".into(),
        point_id,
        target_name: format!("P{point_id}"),
        category: category.into(),
        asdu_type_id: 0,
        unit: String::new(),
        scale: None,
        offset: None,
        invert: false,
        range_lo: None,
        range_hi: None,
        modbus_area: area.into(),
        modbus_data_type: data_type.into(),
        modbus_byte_order: "big".into(),
    }
}

type Handler = Arc<dyn Fn(u8, &[u8]) -> Option<Vec<u8>> + Send + Sync>;

#[derive(Clone, Default)]
struct RawOpts {
    tx_override: Option<u16>,
    unit_override: Option<u8>,
    extra_pdu: Vec<u8>,
    frag: bool,
    delay_ms: u64,
    mbap_len_override: Option<u16>,
    /// 收到请求不应答(保持连接)。
    drop: bool,
}

/// 极简原始 Modbus TCP 从站:可按需制造非标/畸形应答。
async fn spawn_raw_modbus(handler: Handler, opts: RawOpts) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { break };
            let handler = handler.clone();
            let opts = opts.clone();
            tokio::spawn(async move {
                let mut hdr = [0u8; 7];
                loop {
                    if s.read_exact(&mut hdr).await.is_err() {
                        return;
                    }
                    let len = u16::from_be_bytes([hdr[4], hdr[5]]) as usize;
                    if !(2..=254).contains(&len) {
                        return;
                    }
                    let mut body = vec![0u8; len - 1];
                    if s.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    // MBAP 头 7 字节已含 Unit ID(len 含 Unit ID + PDU),body 即 PDU。
                    let unit = hdr[6];
                    let pdu = &body[..];
                    if opts.drop {
                        continue; // 吃掉请求不回包
                    }
                    let Some(mut resp) = handler(unit, pdu) else { continue };
                    if opts.delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(opts.delay_ms)).await;
                    }
                    resp.extend_from_slice(&opts.extra_pdu);
                    let tx = opts.tx_override.unwrap_or(u16::from_be_bytes([hdr[0], hdr[1]]));
                    let u = opts.unit_override.unwrap_or(unit);
                    let mbap_len = opts.mbap_len_override.unwrap_or((1 + resp.len()) as u16);
                    let mut out = Vec::new();
                    out.extend_from_slice(&tx.to_be_bytes());
                    out.extend_from_slice(&[0x00, 0x00]);
                    out.extend_from_slice(&mbap_len.to_be_bytes());
                    out.push(u);
                    out.extend_from_slice(&resp);
                    if opts.frag {
                        for b in out {
                            if s.write_all(&[b]).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(1)).await;
                        }
                    } else if s.write_all(&out).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    addr
}

/// 标准寄存器/线圈应答 PDU 生成:寄存器值 = 1000 + 地址 + i。
fn std_handler() -> Handler {
    Arc::new(|_unit, pdu: &[u8]| {
        let fc = *pdu.first()?;
        let addr = u16::from_be_bytes([*pdu.get(1)?, *pdu.get(2)?]);
        let cnt = u16::from_be_bytes([*pdu.get(3)?, *pdu.get(4)?]);
        match fc {
            0x01 | 0x02 => {
                let bytes = cnt.div_ceil(8) as usize;
                let mut p = vec![fc, bytes as u8];
                p.extend(std::iter::repeat(0b0000_0101u8).take(bytes));
                Some(p)
            }
            0x03 | 0x04 => {
                let mut p = vec![fc, (cnt * 2) as u8];
                for i in 0..cnt {
                    p.extend_from_slice(&(1000 + addr + i).to_be_bytes());
                }
                Some(p)
            }
            0x05 | 0x06 => Some(pdu[..5].to_vec()),
            0x10 => Some(vec![0x10, pdu[1], pdu[2], pdu[3], pdu[4]]),
            _ => Some(vec![fc | 0x80, 0x01]),
        }
    })
}

async fn tcp_transport(addr: SocketAddr, timeout_ms: u64) -> TcpTransport {
    TcpTransport::connect(addr, 1)
        .await
        .unwrap()
        .with_timeout(Duration::from_millis(timeout_ms))
}

/// 非标 TCP 从站:回错误事务号(0)、错误 Unit ID(0x11)、PDU 多 1 字节额外数据。
/// 顺序请求-应答下应容忍并读出正确寄存器值(旧 tokio-modbus 会 HeaderMismatch)。
#[tokio::test]
async fn tcp_transport_tolerates_wrong_tx_unit_and_extra_bytes() {
    let addr = spawn_raw_modbus(
        std_handler(),
        RawOpts {
            tx_override: Some(0),
            unit_override: Some(0x11),
            extra_pdu: vec![0xEE, 0xEE],
            ..Default::default()
        },
    )
    .await;
    let mut t = tcp_transport(addr, 500).await;
    let vals = t.read_holding_registers(100, 2).await.expect("非标事务号/UnitID/额外字节应被容忍");
    assert_eq!(vals, vec![1100, 1101]);
}

/// TCP 分片应答(逐字节到达)必须按 MBAP 长度拼齐后正确解码。
#[tokio::test]
async fn tcp_transport_reassembles_fragmented_response() {
    let addr = spawn_raw_modbus(
        std_handler(),
        RawOpts { frag: true, ..Default::default() },
    )
    .await;
    let mut t = tcp_transport(addr, 800).await;
    let vals = t.read_holding_registers(0, 2).await.expect("分片应答应拼齐");
    assert_eq!(vals, vec![1000, 1001]);
}

/// 慢响应(在超时内)应正常成功;超过超时则明确报"响应超时"。
#[tokio::test]
async fn tcp_transport_timeout_bounds_slow_response() {
    // 150ms 延迟、400ms 超时 → 成功。
    let addr = spawn_raw_modbus(
        std_handler(),
        RawOpts { delay_ms: 150, ..Default::default() },
    )
    .await;
    let mut t = tcp_transport(addr, 400).await;
    assert_eq!(t.read_holding_registers(0, 1).await.unwrap(), vec![1000]);

    // 500ms 延迟、200ms 超时 → 明确超时错误(不再永久挂起)。
    let addr2 = spawn_raw_modbus(
        std_handler(),
        RawOpts { delay_ms: 500, ..Default::default() },
    )
    .await;
    let mut t2 = tcp_transport(addr2, 200).await;
    let err = t2.read_holding_registers(0, 1).await.unwrap_err();
    assert!(err.contains("超时"), "应报响应超时, 实际: {err}");
}

/// 短响应 / 异常码 / 错功能码 / MBAP 长度异常 / 写回显不一致:必须明确报错,
/// 不 panic、不把错误数据当成功。
#[tokio::test]
async fn tcp_transport_rejects_malformed_and_mismatched_replies() {
    // 1) 寄存器短响应(请求 2 个只回 1 个)。
    let short = spawn_raw_modbus(
        Arc::new(|_u, _p| Some(vec![0x03, 0x02, 0x00, 0x2A])),
        RawOpts::default(),
    )
    .await;
    let mut t = tcp_transport(short, 400).await;
    let e = t.read_holding_registers(0, 2).await.unwrap_err();
    assert!(e.contains("不足"), "短响应应报字节数不足, 实际: {e}");

    // 2) 异常响应(Illegal Data Address=2)。
    let exc = spawn_raw_modbus(
        Arc::new(|_u, _p| Some(vec![0x83, 0x02])),
        RawOpts::default(),
    )
    .await;
    let mut t = tcp_transport(exc, 400).await;
    let e = t.read_holding_registers(0, 1).await.unwrap_err();
    assert!(e.contains("异常码 2"), "应透出异常码, 实际: {e}");
    assert!(e.contains("Illegal Data Address"), "异常码应带标准名, 实际: {e}");

    // 3) 功能码不匹配。
    let wrongfc = spawn_raw_modbus(
        Arc::new(|_u, _p| Some(vec![0x04, 0x02, 0x00, 0x01])),
        RawOpts::default(),
    )
    .await;
    let mut t = tcp_transport(wrongfc, 400).await;
    let e = t.read_holding_registers(0, 1).await.unwrap_err();
    assert!(e.contains("功能码不匹配"), "应报功能码不匹配, 实际: {e}");

    // 4) MBAP 长度异常(300 > 254)。
    let badlen = spawn_raw_modbus(
        std_handler(),
        RawOpts { mbap_len_override: Some(300), ..Default::default() },
    )
    .await;
    let mut t = tcp_transport(badlen, 400).await;
    let e = t.read_holding_registers(0, 1).await.unwrap_err();
    assert!(e.contains("MBAP 长度非法"), "应报 MBAP 长度异常, 实际: {e}");

    // 5) 写单寄存器回显不一致(回 0x9999 而非 0x1234)。
    let bad_echo = spawn_raw_modbus(
        Arc::new(|_u, p: &[u8]| {
            if p.first() == Some(&0x06) {
                Some(vec![0x06, p[1], p[2], 0x99, 0x99])
            } else {
                std_handler()(0, p)
            }
        }),
        RawOpts::default(),
    )
    .await;
    let mut t = tcp_transport(bad_echo, 400).await;
    let e = t.write_single_register(10, 0x1234).await.unwrap_err();
    assert!(e.contains("回显"), "写回显不一致应报错, 实际: {e}");
}

/// 遥控地址越界: 服务层 IOA 上限(104 3 字节布局)可能 > 65535, Modbus 地址空间只有 16 位。
/// 旧实现 `ioa as u16` 截断 → 把 IOA 70000 写成寄存器 4464(发错点);双寄存器宽度跨 65535
/// 也会写到 65536。必须拒绝且总线不得出现任何写请求。
#[tokio::test]
async fn modbus_send_control_rejects_address_truncation_and_width_overflow() {
    let writes = Arc::new(Mutex::new(Vec::<(u8, u16)>::new()));
    let w = writes.clone();
    let handler: Handler = Arc::new(move |_u, p: &[u8]| {
        let fc = *p.first()?;
        if fc == 0x06 || fc == 0x10 {
            w.lock().unwrap().push((fc, u16::from_be_bytes([p[1], p[2]])));
        }
        std_handler()(0, p)
    });
    let addr = spawn_raw_modbus(handler, RawOpts::default()).await;
    let mut m = ModbusMaster::new(ModbusConfig {
        transport: TransportConfig::Tcp { addr },
        slave_id: 1,
        poll_interval: Duration::from_secs(30),
        ca: 1,
        points: vec![
            mk_point(70000, "YC", "holding_reg", "u16"),
            mk_point(65535, "YC", "holding_reg", "f32"),
        ],
    })
    .with_request_timeout(Duration::from_millis(500));
    m.connect().await.unwrap();

    // ① IOA 70000 超出 16 位 → 拒绝, 不得写 70000 as u16 = 4464。
    let r = m.send_control("single".into(), 70000, 1.0, false, 0, 1).await;
    assert!(r.is_err(), "IOA 70000 超出 Modbus 16 位地址应拒绝, 实际 {r:?}");
    // ② f32(2 寄存器)在 65535 起写会跨到 65536 → 拒绝。
    let r2 = m.send_control("setpoint".into(), 65535, 1.0, false, 0, 1).await;
    assert!(r2.is_err(), "65535 起写 2 个寄存器越界应拒绝, 实际 {r2:?}");
    assert!(
        writes.lock().unwrap().is_empty(),
        "拒绝的遥控不得在总线发出任何写请求(旧实现会写截断后的错误寄存器): {:?}",
        writes.lock().unwrap()
    );
    let _ = m.disconnect().await;
}

/// 从站接受连接但不回包:TCP 请求必须在超时后失败,3 次连续失败 → Error,
/// 且遥控命令不得永久卡死(旧实现无超时,轮询与遥控都会永久挂起)。
#[tokio::test]
async fn modbus_tcp_hung_slave_times_out_and_link_errors() {
    let addr = spawn_raw_modbus(std_handler(), RawOpts { drop: true, ..Default::default() }).await;
    let mut m = ModbusMaster::new(ModbusConfig {
        transport: TransportConfig::Tcp { addr },
        slave_id: 1,
        poll_interval: Duration::from_millis(40),
        ca: 1,
        points: vec![mk_point(100, "YC", "holding_reg", "u16")],
    })
    .with_request_timeout(Duration::from_millis(250));
    m.connect().await.unwrap();
    assert_eq!(m.state(), MasterState::Connected);

    // 等一轮超时(250ms)后发起遥控:必须在有限时间内返回错误,而不是永久等待。
    tokio::time::sleep(Duration::from_millis(100)).await;
    let ctl = tokio::time::timeout(
        Duration::from_secs(3),
        m.send_control("setpoint".into(), 100, 1.0, false, 0, 1),
    )
    .await;
    match ctl {
        Ok(Err(e)) => assert!(e.to_string().contains("超时") || e.to_string().contains("写"), "遥控应因超时报错: {e}"),
        Ok(Ok(())) => panic!("对端不回包,遥控不应成功"),
        Err(_) => panic!("遥控被永久挂起(发送/回读未设置超时)"),
    }

    // 3 次连续超时 → 链路 Error。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got_error = false;
    while tokio::time::Instant::now() < deadline {
        if m.state() == MasterState::Error {
            got_error = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(got_error, "连续 3 次无响应超时后应判 Error, 实际 {:?}", m.state());
    let _ = m.disconnect().await;
}

/// 部分区失败:线圈区持续回异常码 1,保持寄存器区正常。要求:
/// - 保持寄存器点照常入库,链路保持 Connected(不因一个坏区把整条链路拖死);
/// - 线圈点先收到好值、随后读失败时保留旧值并标 quality=iv(不伪造值);
/// - 线圈恢复后 quality 回到 good。
#[tokio::test]
async fn modbus_partial_area_failure_keeps_good_points_and_marks_invalid() {
    let fail_coils = Arc::new(AtomicBool::new(false));
    let fc = fail_coils.clone();
    let handler: Handler = Arc::new(move |_u, p: &[u8]| {
        let func = *p.first()?;
        if func == 0x01 && fc.load(Ordering::SeqCst) {
            return Some(vec![0x81, 0x01]); // Illegal Function
        }
        std_handler()(0, p)
    });
    let addr = spawn_raw_modbus(handler, RawOpts::default()).await;
    let mut m = ModbusMaster::new(ModbusConfig {
        transport: TransportConfig::Tcp { addr },
        slave_id: 1,
        poll_interval: Duration::from_millis(40),
        ca: 1,
        points: vec![
            mk_point(0, "YX", "coil", "u16"),
            mk_point(100, "YC", "holding_reg", "u16"),
            mk_point(101, "YC", "holding_reg", "u16"),
        ],
    })
    .with_request_timeout(Duration::from_millis(400));
    m.connect().await.unwrap();

    // 1) 正常轮询:三个点都应有值。
    let mut ok = false;
    for _ in 0..80 {
        {
            let rd = m.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            let coil = map.get(0, AsduTypeId::MSpNa1).map(|p| (matches!(p.value, iec104sim_core::data_point::DataPointValue::SinglePoint { value: true }), p.quality.iv));
            let r100 = map.get(100, AsduTypeId::MMeNc1).is_some();
            let r101 = map.get(101, AsduTypeId::MMeNc1).is_some();
            if coil == Some((true, false)) && r100 && r101 {
                ok = true;
            }
        }
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(ok, "正常轮询应拿到线圈 0 与寄存器 100/101");

    // 2) 线圈区开始回异常:保持寄存器仍应持续更新,线圈保留旧值(true)并标 invalid。
    fail_coils.store(true, Ordering::SeqCst);
    let mut coil_invalid = false;
    for _ in 0..100 {
        {
            let rd = m.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            if let Some(p) = map.get(0, AsduTypeId::MSpNa1) {
                if p.quality.iv
                    && matches!(p.value, iec104sim_core::data_point::DataPointValue::SinglePoint { value: true })
                {
                    coil_invalid = true;
                }
            }
        }
        if coil_invalid {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(coil_invalid, "失败区已有点应保留旧值并标 quality=iv(旧实现整轮丢弃且永不置 invalid)");

    // 持续几轮坏区后:链路仍应 Connected,好区点位仍存在且 quality 正常。
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(m.state(), MasterState::Connected, "部分区失败不应把整条链路判 Error");
    {
        let rd = m.received_data().read().await;
        let map = rd.ca_map(1).cloned().unwrap_or_default();
        let p100 = map.get(100, AsduTypeId::MMeNc1).expect("好区点位 100 不应消失");
        assert!(!p100.quality.iv, "好区点位 100 不应被标 invalid");
        let p101 = map.get(101, AsduTypeId::MMeNc1).expect("好区点位 101 不应消失");
        assert!(!p101.quality.iv);
    }

    // 3) 线圈恢复 → quality 回到 good。
    fail_coils.store(false, Ordering::SeqCst);
    let mut recovered = false;
    for _ in 0..100 {
        {
            let rd = m.received_data().read().await;
            let map = rd.ca_map(1).cloned().unwrap_or_default();
            if let Some(p) = map.get(0, AsduTypeId::MSpNa1) {
                if !p.quality.iv {
                    recovered = true;
                }
            }
        }
        if recovered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(recovered, "坏区恢复后 quality 应回到 good");
    let _ = m.disconnect().await;
}

/// RTU 迟到应答:第一次事务超时(从站 1.05s 后才回),其迟到帧不得被紧接的
/// 第二次事务(同从站号+同功能码,不同地址)当作自己的应答。
#[tokio::test]
async fn rtu_late_response_not_misattributed_to_next_transaction() {
    let (client, mut server) = tokio::io::duplex(512);
    let slave = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        // 请求 1:读保持寄存器 addr=0,cnt=1 → 1.05s 后才回(0xAAAA)。
        let n = server.read(&mut buf).await.unwrap();
        assert!(n >= 8);
        tokio::time::sleep(Duration::from_millis(1050)).await;
        let mut resp1 = vec![1u8, 0x03, 2, 0xAA, 0xAA];
        let c = crc16(&resp1);
        resp1.push((c & 0xFF) as u8);
        resp1.push((c >> 8) as u8);
        server.write_all(&resp1).await.unwrap();
        // 请求 2:addr=100 → 立即回 0xBBBB。
        let n2 = tokio::time::timeout(Duration::from_secs(4), server.read(&mut buf))
            .await
            .expect("应收到第二次请求")
            .unwrap();
        assert!(n2 >= 8);
        let mut resp2 = vec![1u8, 0x03, 2, 0xBB, 0xBB];
        let c = crc16(&resp2);
        resp2.push((c & 0xFF) as u8);
        resp2.push((c >> 8) as u8);
        server.write_all(&resp2).await.unwrap();
    });

    let bus = RtuBus::from_port(Box::new(client), "late-response-test");
    let mut t = RtuTransport::with_bus(bus, 1);
    let r1 = t.read_holding_registers(0, 1).await;
    assert!(r1.is_err(), "首次事务应超时, 实际 {r1:?}");
    assert!(r1.unwrap_err().contains("超时"));

    let r2 = t.read_holding_registers(100, 1).await;
    match r2 {
        Ok(v) => assert_eq!(
            v,
            vec![0xBBBB],
            "第二次事务应拿到 0xBBBB;若为 0xAAAA 说明上一事务的迟到应答被误认"
        ),
        Err(e) => panic!("第二次事务不应失败: {e}"),
    }
    slave.abort();
}

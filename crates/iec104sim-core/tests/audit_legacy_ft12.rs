//! 2026-12 审计回归:标准 IEC102/FT1.2 从站(模拟器)的 FCB 重复帧与广播帧处理。
//!
//! - 标准要求:FCV=1 的帧用 FCB 交替做重复帧保护;重发(同 FCB)应重发上次应答,
//!   不得再次执行(读命令重复入队 / 轮询取走下一帧)。
//! - 广播链路地址(1 字节 0xFF / 2 字节 0xFFFF)不得应答。
//! - 复位远方链路应清空 FCB 状态。

use iec104sim_core::ft12::{self, fc, Ft12Frame, Ft12Params, Ft12Stream};
use iec104sim_core::iec102_ft12_slave::{CounterPoint, Iec102Ft12SlaveConfig, Iec102Ft12SlaveServer};
use iec104sim_core::iec102_std::{self as s102, cause, record, Body, Params, ReadRequest};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

const LP: Ft12Params = Ft12Params { addr_size: 1 };
const AP: Params = Params { common_addr_size: 2 };

async fn spawn_slave() -> (Iec102Ft12SlaveServer, u16) {
    let mut slave = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
        bind_address: "127.0.0.1".into(),
        port: 0,
        common_address: 1,
        common_addr_size: 2,
        link_address: 5,
        link_addr_size: 1,
    })
    .set_billing(vec![
        CounterPoint { addr: 1, value: 111, width: 4 },
        CounterPoint { addr: 2, value: 222, width: 4 },
    ]);
    slave.start().await.unwrap();
    let port = slave.addr().await.unwrap().port();
    (slave, port)
}

async fn read_frame(s: &mut TcpStream, st: &mut Ft12Stream, wait_ms: u64) -> Option<Ft12Frame> {
    let mut tmp = [0u8; 512];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
    loop {
        if let Ok(Some(f)) = st.next_frame() {
            return Some(f);
        }
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return None;
        }
        match tokio::time::timeout(remain, tokio::io::AsyncReadExt::read(s, &mut tmp)).await {
            Ok(Ok(0)) | Ok(Err(_)) => return None,
            Ok(Ok(n)) => st.push(&tmp[..n]),
            Err(_) => return None,
        }
    }
}

fn read_asdu() -> Vec<u8> {
    let req = s102::Asdu {
        type_id: s102::type_id::C_CI_NA_2,
        vsq_sq: false,
        cause: cause::ACTIVATION,
        common_address: 1,
        record: record::ACCOUNTING_PERIOD,
        body: Body::Read(ReadRequest { type_id: s102::type_id::C_CI_NA_2, ..Default::default() }),
    };
    s102::encode(&req, AP).unwrap()
}

/// 构造主站可变帧控制域:PRM=1, SEND_CONFIRM, 可选 FCB/FCV。
fn vctrl(fcb: bool) -> u8 {
    ft12::CTRL_PRM | fc::SEND_CONFIRM | ft12::CTRL_FCV | if fcb { ft12::CTRL_FCB } else { 0 }
}

fn fctrl(fn_code: u8, fcb: Option<bool>) -> u8 {
    let mut c = ft12::CTRL_PRM | (fn_code & 0x0F);
    if let Some(b) = fcb {
        c |= ft12::CTRL_FCV | if b { ft12::CTRL_FCB } else { 0 };
    }
    c
}

async fn reset_ok(s: &mut TcpStream, st: &mut Ft12Stream, addr: u16) {
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::RESET_REMOTE_LINK, None), addr, LP).unwrap())
        .await
        .unwrap();
    assert_eq!(
        read_frame(s, st, 500).await,
        Some(Ft12Frame::SingleAck),
        "复位链路应回 E5"
    );
}

/// 重复的读命令(同 FCB)只确认一次,不得重复入队;后续应只看到一轮
/// [数据, 终止] 然后 FC=9。
#[tokio::test]
async fn ft12_duplicate_send_confirm_is_acked_but_not_reprocessed() {
    let (mut slave, port) = spawn_slave().await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut st = Ft12Stream::new(LP);
    reset_ok(&mut s, &mut st, 5).await;

    let body = read_asdu();
    // 第一次发送读命令(FCB=1)。
    let f1 = ft12::encode_variable_p(vctrl(true), 5, &body, LP).unwrap();
    s.write_all(&f1).await.unwrap();
    assert_eq!(read_frame(&mut s, &mut st, 500).await, Some(Ft12Frame::SingleAck), "首次读命令应 E5");
    // 原样重发(同 FCB=1):标准从站应再回一次 E5 但不重复执行。
    s.write_all(&f1).await.unwrap();
    assert_eq!(
        read_frame(&mut s, &mut st, 500).await,
        Some(Ft12Frame::SingleAck),
        "重复帧(同 FCB)也必须回 E5(否则主站一直重试)"
    );

    // 轮询 2 级(FCB 交替 0→1→0): 只有一轮数据+终止,第三次应无数据(FC=9)。
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(false)), 5, LP).unwrap())
        .await
        .unwrap();
    let f = read_frame(&mut s, &mut st, 500).await.expect("应有数据帧");
    let Ft12Frame::Variable { user, .. } = &f else { panic!("应为可变数据帧, 实际 {f:?}") };
    let data = s102::decode(user, AP).unwrap();
    assert_eq!(data.type_id, s102::type_id::M_IT_TA_2);

    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(true)), 5, LP).unwrap())
        .await
        .unwrap();
    let f = read_frame(&mut s, &mut st, 500).await.expect("应有终止帧");
    let Ft12Frame::Variable { user, .. } = &f else { panic!("应为可变终端帧, 实际 {f:?}") };
    let term = s102::decode(user, AP).unwrap();
    assert_eq!(term.cause, cause::ACTIVATION_TERM, "第二帧应为激活终止(COT=10)");

    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(false)), 5, LP).unwrap())
        .await
        .unwrap();
    let f = read_frame(&mut s, &mut st, 500).await.expect("应有固定帧 FC=9");
    match f {
        Ft12Frame::Fixed { ctrl, .. } => assert_eq!(ctrl & 0x0F, fc::NO_USER_DATA, "重复读命令不得多入队一轮数据(COT=9 无数据)"),
        other => panic!("重复读命令不应再产出数据帧, 实际 {other:?}"),
    }
    let _ = slave.stop().await;
}

/// 重复的 2 级轮询(同 FCB)应重发上次应答(同一数据帧),而不是取走下一帧。
#[tokio::test]
async fn ft12_duplicate_class2_request_retransmits_last_response() {
    let (mut slave, port) = spawn_slave().await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut st = Ft12Stream::new(LP);
    reset_ok(&mut s, &mut st, 5).await;

    let body = read_asdu();
    s.write_all(&ft12::encode_variable_p(vctrl(true), 5, &body, LP).unwrap()).await.unwrap();
    assert_eq!(read_frame(&mut s, &mut st, 500).await, Some(Ft12Frame::SingleAck));

    // 第一次 class2 轮询 FCB=0 → 数据帧。
    let poll = ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(false)), 5, LP).unwrap();
    s.write_all(&poll).await.unwrap();
    let first = read_frame(&mut s, &mut st, 500).await.expect("应有数据帧");
    let Ft12Frame::Variable { ctrl: c1, user: u1, .. } = &first else { panic!("应为数据帧, 实际 {first:?}") };

    // 同 FCB=0 重发轮询(主站没收到应答时的重试)→ 应重发同一帧。
    s.write_all(&poll).await.unwrap();
    let second = read_frame(&mut s, &mut st, 500).await.expect("重试应收到重发帧");
    assert_eq!(&second, &first, "同 FCB 的重复轮询应原样重发上次应答(不得误取终止帧)");
    let _ = (c1, u1);

    // 翻转 FCB=1 → 下一帧(终止)。
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(true)), 5, LP).unwrap()).await.unwrap();
    let term = read_frame(&mut s, &mut st, 500).await.expect("应有终止帧");
    let Ft12Frame::Variable { user, .. } = &term else { panic!("应为终止帧, 实际 {term:?}") };
    assert_eq!(s102::decode(user, AP).unwrap().cause, cause::ACTIVATION_TERM);
    let _ = slave.stop().await;
}

/// 广播帧(链路地址 0xFF)不得应答:复位链路/请求类 2/读命令都不应回帧,
/// 否则 RS-485 总线上多表同时应答会冲突。
#[tokio::test]
async fn ft12_broadcast_frames_get_no_response() {
    let (mut slave, port) = spawn_slave().await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut st = Ft12Stream::new(LP);
    const BROADCAST: u16 = 0xFF;

    // 广播复位链路 → 不应有 E5。
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::RESET_REMOTE_LINK, None), BROADCAST, LP).unwrap())
        .await
        .unwrap();
    assert!(
        read_frame(&mut s, &mut st, 300).await.is_none(),
        "广播复位链路不得应答(0xFF 为广播地址)"
    );

    // 广播读命令(SEND_NO_REPLY, FC=4)→ 不应有 E5。
    let body = read_asdu();
    let ctrl = ft12::CTRL_PRM | fc::SEND_NO_REPLY | ft12::CTRL_FCV | ft12::CTRL_FCB;
    s.write_all(&ft12::encode_variable_p(ctrl, BROADCAST, &body, LP).unwrap()).await.unwrap();
    assert!(
        read_frame(&mut s, &mut st, 300).await.is_none(),
        "广播读命令不得应答"
    );

    // 广播请求 2 级 → 不应有应答。
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(true)), BROADCAST, LP).unwrap())
        .await
        .unwrap();
    assert!(
        read_frame(&mut s, &mut st, 300).await.is_none(),
        "广播请求 2 级不得应答"
    );

    // 单播仍须正常:复位、读、轮询 2 级拿到数据。
    reset_ok(&mut s, &mut st, 5).await;
    s.write_all(&ft12::encode_variable_p(vctrl(true), 5, &body, LP).unwrap()).await.unwrap();
    assert_eq!(read_frame(&mut s, &mut st, 500).await, Some(Ft12Frame::SingleAck));
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(false)), 5, LP).unwrap())
        .await
        .unwrap();
    let f = read_frame(&mut s, &mut st, 500).await.expect("单播应收到数据帧");
    assert!(matches!(f, Ft12Frame::Variable { .. }), "单播应收到数据帧, 实际 {f:?}");
    let _ = slave.stop().await;
}

/// 复位远方链路必须重置 FCB 状态:复位后主站从 FCB=1 重新开始,不得被当重复帧。
#[tokio::test]
async fn ft12_reset_link_resets_fcb_state() {
    let (mut slave, port) = spawn_slave().await;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut st = Ft12Stream::new(LP);
    reset_ok(&mut s, &mut st, 5).await;
    let body = read_asdu();
    // FCB=1 读命令 → E5。
    s.write_all(&ft12::encode_variable_p(vctrl(true), 5, &body, LP).unwrap()).await.unwrap();
    assert_eq!(read_frame(&mut s, &mut st, 500).await, Some(Ft12Frame::SingleAck));
    // 再次复位链路(清 FCB/队列),然后仍以 FCB=1 发读命令,应作为新帧入队。
    reset_ok(&mut s, &mut st, 5).await;
    // 先消耗被清空的旧队列:此时请求 2 级应为无数据(FCB 状态已被 reset 清除,
    // 这里用 FCB=0 作为新帧)。
    s.write_all(&ft12::encode_variable_p(vctrl(true), 5, &body, LP).unwrap()).await.unwrap();
    assert_eq!(read_frame(&mut s, &mut st, 500).await, Some(Ft12Frame::SingleAck), "复位后同 FCB 读命令应作为新帧接受");
    s.write_all(&ft12::encode_fixed_p(fctrl(fc::REQUEST_CLASS2, Some(false)), 5, LP).unwrap()).await.unwrap();
    let f = read_frame(&mut s, &mut st, 500).await.expect("复位后新读命令应入队数据");
    let Ft12Frame::Variable { user, .. } = &f else { panic!("应为数据帧, 实际 {f:?}") };
    assert_eq!(s102::decode(user, AP).unwrap().type_id, s102::type_id::M_IT_TA_2);
    let _ = slave.stop().await;
}

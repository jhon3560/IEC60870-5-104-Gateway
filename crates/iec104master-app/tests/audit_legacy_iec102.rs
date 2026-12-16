//! 2026-12 审计回归:IEC102(旧 APCI 方言)+ 标准 FT1.2 主站异常/竞态用例。
//!
//! 每个用例都对应一个已复现缺陷(见 /tmp/audit/legacy-protocols.md):
//! - legacy(104-APCI 方言)主站:TESTFR_CON 被忽略 → 空闲 t3+t1 后误判断链;
//!   S 帧 N(R) 未处理 → pending_acks 永不释放,k 窗口满后所有召唤被拒;
//!   已发 I 帧无 t1 超时;链路超时后 is_initialized 仍为 true。
//! - FT1.2 主站:发送用户数据重试时 FCB 被再次翻转(标准要求重发同 FCB);
//!   部分表计直接以可变数据帧应答 SEND_CONFIRM,旧实现把它当 ACK 丢弃。

use iec104master_app_lib::iec102::{Ft12Target, Iec102Config, Iec102Ft12Config, Iec102Ft12Master, Iec102Master};
use iec104master_app_lib::scada_runtime::ProtocolMaster;
use iec104sim_core::ft12::{self, fc, Ft12Frame, Ft12Params};
use iec104sim_core::iec102_std::{self as s102, cause, record, Body, IntegratedTotal, Params, TimeA};
use iec104sim_core::master::MasterState;
use iec104sim_core::types::AsduTypeId;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];
const TESTFR_CON: [u8; 6] = [0x68, 0x04, 0x83, 0x00, 0x00, 0x00];

// ---------------------------------------------------------------------------
// 旧方言(102 ASDU 套 104 APCI)对端
// ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct LegacyPeerLog {
    startdt_acts: u32,
    testfr_acts: u32,
    i_frames: Vec<u16>,
    s_frames_sent: u32,
}

struct LegacyPeerMode {
    /// 收到 I 帧后是否回 S 帧确认(携带 N(R))。
    ack_i: bool,
    /// 收到 TESTFR ACT 后是否回 TESTFR CON。
    answer_testfr: bool,
}

async fn legacy_peer(listener: TcpListener, mode: LegacyPeerMode, log: Arc<Mutex<LegacyPeerLog>>) {
    let (mut s, _) = listener.accept().await.unwrap();
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 256];
    loop {
        let n = match s.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);
        loop {
            if buf.is_empty() {
                break;
            }
            if buf[0] != 0x68 {
                buf.drain(..1);
                continue;
            }
            if buf.len() < 2 {
                break;
            }
            let flen = buf[1] as usize + 2;
            if buf.len() < flen {
                break;
            }
            let frame: Vec<u8> = buf.drain(..flen).collect();
            if frame.len() < 6 {
                continue;
            }
            let ctrl = frame[2];
            if ctrl & 0x03 == 0x03 {
                match ctrl {
                    0x07 => {
                        log.lock().unwrap().startdt_acts += 1;
                        let _ = s.write_all(&STARTDT_CON).await;
                    }
                    0x43 => {
                        log.lock().unwrap().testfr_acts += 1;
                        if mode.answer_testfr {
                            let _ = s.write_all(&TESTFR_CON).await;
                        }
                    }
                    _ => {}
                }
            } else if ctrl & 0x01 == 0 {
                // I 帧
                let ns = (((frame[2] as u16) >> 1) | ((frame[3] as u16) << 7)) & 0x7FFF;
                log.lock().unwrap().i_frames.push(ns);
                if mode.ack_i {
                    let nr = (((ns + 1) & 0x7FFF) << 1).to_le_bytes();
                    let s_frame = [0x68u8, 0x04, 0x01, 0x00, nr[0], nr[1]];
                    let _ = s.write_all(&s_frame).await;
                    log.lock().unwrap().s_frames_sent += 1;
                }
            }
            // S 帧(主站发来的确认)忽略
        }
    }
}

fn legacy_cfg(port: u16, k: u16, t1: u32, t3: u32) -> Iec102Config {
    Iec102Config {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        t0: 2,
        t1,
        t2: 1,
        t3,
        k,
        w: 8,
    }
}

async fn spawn_legacy(mode: LegacyPeerMode) -> (u16, Arc<Mutex<LegacyPeerLog>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(LegacyPeerLog::default()));
    let h = tokio::spawn(legacy_peer(listener, mode, log.clone()));
    (port, log, h)
}

/// TESTFR 心跳:对端正常回 TESTFR CON 时链路必须保持在线(旧实现忽略 0x83,
/// t3 后误判断链)。同时验证 t3 确实触发了 TESTFR ACT。
#[tokio::test]
async fn legacy_iec102_testfr_con_keeps_link_alive() {
    let (port, log, h) = spawn_legacy(LegacyPeerMode { ack_i: false, answer_testfr: true }).await;
    let mut m = Iec102Master::new(legacy_cfg(port, 4, 1, 1));
    m.connect().await.unwrap();
    assert!(m.is_initialized(), "STARTDT 握手后应已初始化");
    // t3=1s 后主站发 TESTFR ACT,对端回 CON;t1 超时窗口 1s。
    tokio::time::sleep(Duration::from_millis(3200)).await;
    let state = m.state();
    let acts = log.lock().unwrap().testfr_acts;
    assert!(acts >= 1, "空闲 t3 后主站应发过 TESTFR ACT, 实际 {acts}");
    assert_eq!(
        state,
        MasterState::Connected,
        "对端已回 TESTFR CON,链路应保持在线(旧实现忽略 0x83 导致 t1 后误判断链; testfr_acts={acts})"
    );
    assert!(m.is_initialized());
    let _ = m.disconnect().await;
    h.abort();
}

/// TESTFR 无应答 → t1 超时判 Disconnected,且 is_initialized 必须同步复位。
#[tokio::test]
async fn legacy_iec102_testfr_timeout_disconnects_and_resets_initialized() {
    let (port, _log, h) = spawn_legacy(LegacyPeerMode { ack_i: false, answer_testfr: false }).await;
    let mut m = Iec102Master::new(legacy_cfg(port, 4, 1, 1));
    m.connect().await.unwrap();
    assert!(m.is_initialized());
    // t3=1s → TESTFR ACT;t1=1s 后无 CON → Disconnected。
    tokio::time::sleep(Duration::from_millis(3400)).await;
    assert_eq!(m.state(), MasterState::Disconnected, "TESTFR 无应答应判链路断开");
    assert!(!m.is_initialized(), "链路断开后 is_initialized 必须为 false(旧实现残留 true)");
    let _ = m.disconnect().await;
    h.abort();
}

/// 对端只用 S 帧确认 I 帧:主站必须处理 S 帧的 N(R) 释放 k 窗口,
/// 否则 k 个召唤后所有新召唤被拒("k 窗口已满")。
#[tokio::test]
async fn legacy_iec102_s_frame_ack_releases_k_window() {
    let (port, log, h) = spawn_legacy(LegacyPeerMode { ack_i: true, answer_testfr: false }).await;
    let mut m = Iec102Master::new(legacy_cfg(port, 2, 10, 40));
    m.connect().await.unwrap();
    assert!(m.is_initialized());
    for i in 0..4 {
        let r = m.refresh_all(1).await;
        assert!(r.is_ok(), "第 {} 次召唤应成功(S 帧已确认前序 I 帧),实际 {r:?}", i + 1);
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    let lg = log.lock().unwrap();
    assert_eq!(lg.i_frames.len(), 4, "应发出 4 个 I 帧, 实际 {:?}", lg.i_frames);
    assert!(lg.s_frames_sent >= 4, "对端应回过 4 个 S 帧, 实际 {}", lg.s_frames_sent);
    let _ = m.disconnect().await;
    h.abort();
}

/// 已发 I 帧一直未被确认:超过 t1 应判链路断开(旧实现只在 TESTFR 上做 t1)。
/// 对端不回答任何 I 帧(也不发 TESTFR),t3 设大避免心跳干扰。
#[tokio::test]
async fn legacy_iec102_unacked_i_frame_hits_t1() {
    let (port, log, h) = spawn_legacy(LegacyPeerMode { ack_i: false, answer_testfr: false }).await;
    let mut m = Iec102Master::new(legacy_cfg(port, 4, 1, 60));
    m.connect().await.unwrap();
    m.refresh_all(1).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert_eq!(
        m.state(),
        MasterState::Disconnected,
        "I 帧发出超过 t1 未被确认应判断链(旧实现 pending_acks 永不过期); i_frames={:?}",
        log.lock().unwrap().i_frames
    );
    let _ = m.disconnect().await;
    h.abort();
}

// ---------------------------------------------------------------------------
// FT1.2 主站对端(按标准 FT1.2 帧)
// ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct Ft12PeerLog {
    /// SEND_CONFIRM 可变帧的完整控制域(用于检查 FCB 是否保持)。
    send_confirm_ctrls: Vec<u8>,
    class2_ctrls: Vec<u8>,
    class1_ctrls: Vec<u8>,
}

struct Ft12PeerMode {
    /// 首个 SEND_CONFIRM 的应答: Nak=固定帧 NACK;Silent=不应答;DirectData=直接回可变数据帧。
    first_confirm: Ft12FirstConfirm,
}

#[derive(Clone, Copy, PartialEq)]
enum Ft12FirstConfirm {
    Nak,
    Silent,
    DirectData,
}

async fn ft12_peer(listener: TcpListener, mode: Ft12PeerMode, log: Arc<Mutex<Ft12PeerLog>>) {
    let lp = Ft12Params::default();
    let (mut s, _) = listener.accept().await.unwrap();
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 256];
    let mut confirm_seen = 0u32;
    let mut confirm_deadline: Option<tokio::time::Instant> = None;
    loop {
        // 读取帧(带超时,用于模拟静默丢应答后主站重试)。
        let read_res = if let Some(dl) = confirm_deadline {
            match tokio::time::timeout_at(dl, s.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) => return,
                Ok(Ok(n)) => Some(n),
                Err(_) => {
                    confirm_deadline = None;
                    continue;
                }
            }
        } else {
            match s.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => Some(n),
            }
        };
        let Some(n) = read_res else { continue };
        buf.extend_from_slice(&tmp[..n]);
        loop {
            let parsed = match ft12::parse_frame_p(&buf, lp) {
                Ok(Some((f, used))) => {
                    buf.drain(..used);
                    f
                }
                Ok(None) => break,
                Err(_) => {
                    if !buf.is_empty() {
                        buf.drain(..1);
                    }
                    continue;
                }
            };
            match parsed {
                Ft12Frame::SingleAck => {}
                Ft12Frame::Fixed { ctrl, .. } => {
                    let f = ctrl & 0x0F;
                    if ctrl & ft12::CTRL_PRM != 0 && f == fc::RESET_REMOTE_LINK {
                        let _ = s.write_all(&[0xE5]).await;
                    } else if ctrl & ft12::CTRL_PRM != 0 && f == fc::REQUEST_CLASS2 {
                        log.lock().unwrap().class2_ctrls.push(ctrl);
                        let resp = ft12::encode_fixed_p(fc::NO_USER_DATA, 5, lp).unwrap();
                        let _ = s.write_all(&resp).await;
                    } else if ctrl & ft12::CTRL_PRM != 0 && f == fc::REQUEST_CLASS1 {
                        log.lock().unwrap().class1_ctrls.push(ctrl);
                        let resp = ft12::encode_fixed_p(fc::NO_USER_DATA, 5, lp).unwrap();
                        let _ = s.write_all(&resp).await;
                    }
                }
                Ft12Frame::Variable { ctrl, addr: _, user: _ } => {
                    let f = ctrl & 0x0F;
                    if ctrl & ft12::CTRL_PRM != 0 && f == fc::SEND_CONFIRM {
                        confirm_seen += 1;
                        log.lock().unwrap().send_confirm_ctrls.push(ctrl);
                        match mode.first_confirm {
                            Ft12FirstConfirm::Nak if confirm_seen == 1 => {
                                // 表计忙/拒绝:回固定帧 NACK(FC=1),主站应以同 FCB 重试。
                                let nak = ft12::encode_fixed_p(fc::NACK, 5, lp).unwrap();
                                let _ = s.write_all(&nak).await;
                            }
                            Ft12FirstConfirm::Silent if confirm_seen == 1 => {
                                // 首次不应答(超时),等主站重试。
                                confirm_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(1500));
                            }
                            Ft12FirstConfirm::DirectData => {
                                // 非标表计:直接以可变数据帧应答(而非 E5)。
                                let time = TimeA { minute: 30, hour: 12, day: 15, weekday: 2, month: 6, year: 26, ..Default::default() };
                                let asdu = s102::Asdu {
                                    type_id: s102::type_id::M_IT_TA_2,
                                    vsq_sq: false,
                                    cause: cause::REQUEST,
                                    common_address: 1,
                                    record: record::ACCOUNTING_PERIOD,
                                    body: Body::IntegratedTotals {
                                        totals: vec![IntegratedTotal { addr: 1, value: 4242, quality: 0, signature: 0 }],
                                        signed: false,
                                        time,
                                    },
                                };
                                let body = s102::encode(&asdu, Params::default()).unwrap();
                                let frame = ft12::encode_variable_p(fc::USER_DATA, 5, &body, lp).unwrap();
                                let _ = s.write_all(&frame).await;
                            }
                            _ => {
                                let _ = s.write_all(&[0xE5]).await;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn ft12_master_cfg(port: u16, max_retries: u8, timeout_ms: u64) -> Iec102Ft12Config {
    Iec102Ft12Config {
        target: Ft12Target::Tcp { host: "127.0.0.1".into(), port },
        link_address: 5,
        link_addr_size: 1,
        common_address: 1,
        common_addr_size: 2,
        record: record::ACCOUNTING_PERIOD,
        read_type: s102::type_id::C_CI_NA_2,
        range_first: 0,
        range_last: 0,
        dfc_backoff: Duration::from_millis(20),
        poll_interval: Duration::from_secs(30),
        timeout: Duration::from_millis(timeout_ms),
        max_retries,
        max_frames: 4,
    }
}

async fn spawn_ft12(mode: Ft12PeerMode) -> (u16, Arc<Mutex<Ft12PeerLog>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Ft12PeerLog::default()));
    let h = tokio::spawn(ft12_peer(listener, mode, log.clone()));
    (port, log, h)
}

async fn wait_ft12_up(m: &Iec102Ft12Master) -> bool {
    for _ in 0..100 {
        if m.is_initialized() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// 标准 FT1.2:重发同一报文必须保持 FCB 不变(对端按重复帧处理);
/// 旧实现每次重试都再次翻转 FCB,标准从站会把它当成新报文重复执行。
#[tokio::test]
async fn ft12_master_retry_keeps_same_fcb() {
    let (port, log, h) = spawn_ft12(Ft12PeerMode { first_confirm: Ft12FirstConfirm::Nak }).await;
    let mut m = Iec102Ft12Master::new(ft12_master_cfg(port, 3, 400));
    m.connect().await.unwrap();
    assert!(wait_ft12_up(&m).await, "复位链路应成功");
    m.refresh_all(1).await.unwrap();
    // 等主站重试完并处理完 class2 轮询。
    for _ in 0..60 {
        if log.lock().unwrap().class2_ctrls.len() >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let ctrls = log.lock().unwrap().send_confirm_ctrls.clone();
    assert!(ctrls.len() >= 2, "NACK 后应重试 SEND_CONFIRM, 实际 {ctrls:?}");
    let fcb0 = ctrls[0] & ft12::CTRL_FCB;
    let fcb1 = ctrls[1] & ft12::CTRL_FCB;
    assert_eq!(
        fcb0, fcb1,
        "重发同一报文 FCB 必须保持不变(标准:重复帧), 实际两次控制域 {:#04x} / {:#04x}",
        ctrls[0], ctrls[1]
    );
    assert!(ctrls[0] & ft12::CTRL_FCV != 0, "SEND_CONFIRM 必须置 FCV");
    let _ = m.disconnect().await;
    h.abort();
}

/// 非标表计直接用可变数据帧应答 SEND_CONFIRM(不回 E5):主站不得把该数据帧
/// 当 ACK 丢弃,应解码入库。
#[tokio::test]
async fn ft12_master_accepts_direct_data_reply_to_confirm() {
    let (port, _log, h) = spawn_ft12(Ft12PeerMode { first_confirm: Ft12FirstConfirm::DirectData }).await;
    let mut m = Iec102Ft12Master::new(ft12_master_cfg(port, 2, 400));
    m.connect().await.unwrap();
    assert!(wait_ft12_up(&m).await);
    m.refresh_all(1).await.unwrap();
    let mut got = None;
    for _ in 0..80 {
        {
            let rd = m.received_data().read().await;
            if let Some(p) = rd.ca_map(1).and_then(|map| map.get(1, AsduTypeId::MItNa1)) {
                got = Some(p.value.clone());
            }
        }
        if got.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        matches!(got, Some(iec104sim_core::data_point::DataPointValue::IntegratedTotal { value: 4242, .. })),
        "直接以数据帧应答 SEND_CONFIRM 时数据应入库, 实际 {got:?}"
    );
    let _ = m.disconnect().await;
    h.abort();
}

/// 已知缺陷复现(2026-12, 未修: 修复需把共享类型 DataPointValue::IntegratedTotal.value
/// 从 i32 改为 i64/u32, 属共享文件变更, 由 lead 决定):
/// IEC102 4 字节累计量 >= 2^31 在 store_asdu 里 `t.value as i32` 回绕成负数;
/// Modbus (map_value `val as i32`) 与 OPC UA (variant_int `as i32`) 同样存在。
/// 运行: cargo test -p iec104master-app --test audit_legacy_iec102 -- --ignored
#[tokio::test]
#[ignore = "已知缺陷复现: 4 字节累计量 > i32::MAX 在共享 DataPointValue(i32) 中回绕; 修复需共享类型改 i64"]
async fn repro_iec102_counter_above_i32_max_wraps_negative() {
    use iec104sim_core::data_point::DataPointValue;
    let time = TimeA { minute: 0, hour: 0, day: 1, weekday: 1, month: 1, year: 26, ..Default::default() };
    let asdu = s102::Asdu {
        type_id: s102::type_id::M_IT_TA_2,
        vsq_sq: false,
        cause: cause::REQUEST,
        common_address: 1,
        record: record::ACCOUNTING_PERIOD,
        body: Body::IntegratedTotals {
            totals: vec![IntegratedTotal { addr: 1, value: 0x8000_0000, quality: 0, signature: 0 }],
            signed: false,
            time,
        },
    };
    let body = s102::encode(&asdu, Params::default()).unwrap();
    let m = Iec102Ft12Master::new(Iec102Ft12Config::default());
    let frame = Ft12Frame::Variable { ctrl: fc::USER_DATA, addr: 1, user: body };
    m.handle_frame(&frame).await.expect("ASDU 应能解码");
    let rd = m.received_data().read().await;
    let p = rd.ca_map(1).and_then(|map| map.get(1, AsduTypeId::MItNa1)).expect("点应入库");
    match &p.value {
        DataPointValue::IntegratedTotal { value, .. } => {
            let value = *value;
            assert_eq!(
                value as u32, 0x8000_0000,
                "位模式被保留但 i32 为负: value={value}"
            );
            assert!(
                value < 0,
                "当前实现把 2^31 的 4 字节累计量回绕为负数(应为 +2147483648): value={value}"
            );
        }
        other => panic!("应为 IntegratedTotal, 实际 {other:?}"),
    }
}

/// 静默超时重试同样必须保持 FCB 不变。
#[tokio::test]
async fn ft12_master_timeout_retry_keeps_same_fcb() {
    let (port, log, h) = spawn_ft12(Ft12PeerMode { first_confirm: Ft12FirstConfirm::Silent }).await;
    let mut m = Iec102Ft12Master::new(ft12_master_cfg(port, 2, 200));
    m.connect().await.unwrap();
    assert!(wait_ft12_up(&m).await);
    m.refresh_all(1).await.unwrap();
    for _ in 0..80 {
        if log.lock().unwrap().send_confirm_ctrls.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let ctrls = log.lock().unwrap().send_confirm_ctrls.clone();
    assert!(ctrls.len() >= 2, "超时后应重试 SEND_CONFIRM, 实际 {ctrls:?}");
    assert_eq!(
        ctrls[0] & ft12::CTRL_FCB,
        ctrls[1] & ft12::CTRL_FCB,
        "超时重发同一报文 FCB 必须保持不变: {:#04x} / {:#04x}",
        ctrls[0], ctrls[1]
    );
    let _ = m.disconnect().await;
    h.abort();
}
//! 2026-12 IEC104 审计回归:主站对"怪异/非标子站"的兼容矩阵与修复。
//!
//! 覆盖:
//! - 子站忽略 STARTDT ACT: 默认(标准)在 t1 后报错; require_startdt_con=false 时可正常 GI;
//! - STARTDT CON 前先到的数据帧: 入库并正确纳入 N(R);
//! - GI 无 ACT_CON / 无 ACT_TERM / 先数据后确认: 数据照常入库且不报错;
//! - 数据 COT 异常(7/10/44/20/0): 仍入库(容忍非标);
//! - 遥控确认 CA 不匹配(同 IOA 同类型): 不被错认、不发送 Execute(修 M4 残余);
//! - 非法短长度字段前缀(68 03 AA BB): 不吞掉后续合法数据帧;
//! - TESTFR 无响应: t1 后链路判死(Error)。

use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::frame::extract_apdu_frames;
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::log_entry::FrameLabel;
use iec104sim_core::master::{MasterConfig, MasterConnection, MasterState};
use iec104sim_core::types::AsduTypeId;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0, 0, 0];
const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0, 0, 0];
const STOPDT_ACT: [u8; 6] = [0x68, 0x04, 0x13, 0, 0, 0];
const STOPDT_CON: [u8; 6] = [0x68, 0x04, 0x23, 0, 0, 0];
const TESTFR_ACT: [u8; 6] = [0x68, 0x04, 0x43, 0, 0, 0];
const TESTFR_CON: [u8; 6] = [0x68, 0x04, 0x83, 0, 0, 0];

#[derive(Debug, Clone, PartialEq)]
enum Rx {
    U(u8),
    S(u16),
    I { ns: u16, nr: u16, asdu: Vec<u8> },
}

struct Wire {
    s: TcpStream,
    buf: Vec<u8>,
    ns: u16,
    nr: u16,
}

impl Wire {
    fn new(s: TcpStream) -> Self {
        s.set_read_timeout(Some(Duration::from_millis(30))).unwrap();
        Wire { s, buf: Vec::new(), ns: 0, nr: 0 }
    }
    fn send_raw(&mut self, b: &[u8]) { let _ = self.s.write_all(b); }
    fn send_u(&mut self, u: &[u8; 6]) { self.send_raw(u); }
    fn send_s(&mut self, nr: u16) {
        let mut f = vec![0x68u8, 0x04, 0x01, 0x00];
        f.extend_from_slice(&(nr << 1).to_le_bytes());
        self.send_raw(&f);
    }
    fn send_i(&mut self, asdu: &[u8]) {
        let mut f = vec![0x68, (4 + asdu.len()) as u8];
        f.extend_from_slice(&(self.ns << 1).to_le_bytes());
        f.extend_from_slice(&(self.nr << 1).to_le_bytes());
        f.extend_from_slice(asdu);
        self.ns = (self.ns + 1) & 0x7FFF;
        self.send_raw(&f);
    }
    fn recv(&mut self, dur: Duration) -> Vec<Rx> {
        let deadline = Instant::now() + dur;
        let mut out = Vec::new();
        while Instant::now() < deadline {
            let mut tmp = [0u8; 4096];
            match self.s.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(_) => {}
            }
            for frame in extract_apdu_frames(&mut self.buf) {
                if frame.len() < 6 { continue; }
                let c1 = frame[2];
                if c1 & 0x03 == 0x03 {
                    out.push(Rx::U(c1));
                } else if c1 & 0x01 == 0x01 {
                    out.push(Rx::S(u16::from_le_bytes([frame[4], frame[5]]) >> 1));
                } else {
                    let ns = u16::from_le_bytes([frame[2], frame[3]]) >> 1;
                    let nr = u16::from_le_bytes([frame[4], frame[5]]) >> 1;
                    self.nr = (ns + 1) & 0x7FFF;
                    out.push(Rx::I { ns, nr, asdu: frame[6..].to_vec() });
                }
            }
        }
        out
    }
    /// 通用子站驱动循环: 回应 STARTDT/STOPDT/TESTFR; 对每个 I 帧调用 cb。
    fn serve(&mut self, dur: Duration, mut cb: impl FnMut(&mut Wire, &[u8])) {
        let deadline = Instant::now() + dur;
        while Instant::now() < deadline {
            for rx in self.recv(Duration::from_millis(50)) {
                match rx {
                    Rx::U(0x07) => self.send_u(&STARTDT_CON),
                    Rx::U(0x13) => self.send_u(&STOPDT_CON),
                    Rx::U(0x43) => self.send_u(&TESTFR_CON),
                    Rx::I { asdu, .. } => cb(self, &asdu),
                    _ => {}
                }
            }
        }
    }
}

fn free_listener() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

fn spawn_server(handler: impl FnOnce(Wire) + Send + 'static) -> u16 {
    let (l, port) = free_listener();
    std::thread::spawn(move || {
        if let Ok((s, _)) = l.accept() {
            handler(Wire::new(s));
        }
    });
    port
}

fn asdu(t: u8, cot: u8, ca: u16, body: &[u8]) -> Vec<u8> {
    let mut v = vec![t, 0x01, cot, 0x00, ca as u8, (ca >> 8) as u8];
    v.extend_from_slice(body);
    v
}
fn data_sp(ioa: u32, on: bool, cot: u8, ca: u16) -> Vec<u8> {
    let b = ioa.to_le_bytes();
    asdu(1, cot, ca, &[b[0], b[1], b[2], if on { 1 } else { 0 }])
}
fn echo_cot(asdu_in: &[u8], cot: u8) -> Vec<u8> {
    let mut v = asdu_in.to_vec();
    if v.len() > 2 { v[2] = cot; }
    v
}
fn echo_cot_ca(asdu_in: &[u8], cot: u8, ca: u16) -> Vec<u8> {
    let mut v = echo_cot(asdu_in, cot);
    if v.len() >= 6 {
        v[4] = ca as u8;
        v[5] = (ca >> 8) as u8;
    }
    v
}
fn is_gi(asdu_in: &[u8]) -> bool { asdu_in.len() >= 7 && asdu_in[0] == 100 && (asdu_in[2] & 0x3F) == 6 }
fn is_select(asdu_in: &[u8]) -> bool { asdu_in.len() >= 10 && asdu_in[0] == 45 && (asdu_in[9] & 0x80) != 0 }
fn is_execute(asdu_in: &[u8]) -> bool { asdu_in.len() >= 10 && asdu_in[0] == 45 && (asdu_in[9] & 0x80) == 0 }

fn cfg(port: u16) -> MasterConfig {
    MasterConfig {
        target_address: "127.0.0.1".into(),
        port,
        common_address: 1,
        t1: 1,
        t2: 1,
        t3: 2,
        ..Default::default()
    }
}

async fn wait_for_point(m: &MasterConnection, ioa: u32, timeout: Duration) -> Option<DataPointValue> {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let data = m.received_data.read().await;
            if let Some(map) = data.ca_map(1) {
                if let Some(p) = map.get(ioa, AsduTypeId::MSpNa1) {
                    return Some(p.value.clone());
                }
            }
        }
        if Instant::now() >= deadline { return None; }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

// ---------------------------------------------------------------------------
// A. STARTDT 兼容
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startdt_ignored_by_slave_fails_by_default() {
    let gi_seen = Arc::new(AtomicBool::new(false));
    let gi_seen_s = gi_seen.clone();
    let port = spawn_server(move |mut w| {
        // 只回 TESTFR(保持链路存活), 不处理 GI、不发 STARTDT CON
        let deadline = Instant::now() + Duration::from_millis(1800);
        while Instant::now() < deadline {
            for rx in w.recv(Duration::from_millis(50)) {
                match rx {
                    Rx::U(0x43) => w.send_u(&TESTFR_CON),
                    Rx::I { asdu, .. } if is_gi(&asdu) => gi_seen_s.store(true, Ordering::SeqCst),
                    _ => {}
                }
            }
        }
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let err = m.send_interrogation(1).await.expect_err("default must require STARTDT CON");
    let msg = err.to_string();
    assert!(msg.contains("STARTDT CON 在 t1 内未收到"), "unexpected error: {msg}");
    assert!(!gi_seen.load(Ordering::SeqCst), "I-frame must not be sent before STARTDT CON in strict mode");
    let _ = m.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startdt_ignored_accepted_with_compat_flag() {
    let gi_seen = Arc::new(AtomicBool::new(false));
    let gi_seen_s = gi_seen.clone();
    let port = spawn_server(move |mut w| {
        w.serve(Duration::from_millis(2500), |w, asdu| {
            if is_gi(asdu) {
                gi_seen_s.store(true, Ordering::SeqCst);
                w.send_i(&echo_cot(asdu, 7));
                w.send_i(&data_sp(1, true, 20, 1));
                w.send_i(&echo_cot(asdu, 10));
            }
        });
    });
    let mut c = cfg(port);
    c.require_startdt_con = false;
    let mut m = MasterConnection::new(c);
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    m.send_interrogation(1).await.expect("compat mode should send GI without STARTDT CON");
    assert_eq!(wait_for_point(&m, 1, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }));
    assert!(gi_seen.load(Ordering::SeqCst), "GI must reach the non-standard slave");
    let _ = m.disconnect().await;
}

// ---------------------------------------------------------------------------
// B. 先数据后 STARTDT CON / 无 ACT_CON / 无 ACT_TERM / COT 异常
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_before_startdt_con_is_stored_and_gi_completes() {
    let port = spawn_server(move |mut w| {
        // 连接建立后立即自发一帧(先于 STARTDT CON), N(S)=0
        w.send_i(&data_sp(1, true, 3, 1));
        let mut gi_count = 0;
        w.serve(Duration::from_millis(2500), |w, asdu| {
            if is_gi(asdu) {
                gi_count += 1;
                w.send_i(&echo_cot(asdu, 7));
                w.send_i(&data_sp(2, true, 20, 1));
                w.send_i(&echo_cot(asdu, 10));
            }
        });
        let _ = gi_count;
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    assert_eq!(wait_for_point(&m, 1, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }),
        "data frame arriving before STARTDT CON must be stored");
    m.send_interrogation(1).await.unwrap();
    assert_eq!(wait_for_point(&m, 2, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }));
    let _ = m.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gi_without_act_con_or_act_term_still_stores_data() {
    let port = spawn_server(move |mut w| {
        let mut gi_count = 0usize;
        w.serve(Duration::from_millis(3500), |w, asdu| {
            if !is_gi(asdu) { return; }
            gi_count += 1;
            match gi_count {
                1 => { // 只回数据, 无 ACT_CON/ACT_TERM
                    w.send_i(&data_sp(1, true, 20, 1));
                }
                2 => { // 先数据后 ACT_TERM, 无 ACT_CON
                    w.send_i(&data_sp(2, true, 20, 1));
                    w.send_i(&echo_cot(asdu, 10));
                }
                _ => { // 只有 ACT_CON, 无数据无 ACT_TERM
                    w.send_i(&echo_cot(asdu, 7));
                }
            }
        });
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    m.send_interrogation(1).await.expect("GI without ACT_CON must still send OK");
    assert_eq!(wait_for_point(&m, 1, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }));
    m.send_interrogation(1).await.expect("GI without ACT_CON must still send OK");
    assert_eq!(wait_for_point(&m, 2, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }));
    m.send_interrogation(1).await.expect("GI without ACT_TERM must still send OK");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(m.state(), MasterState::Connected, "missing ACT_TERM must not tear the link down");
    let _ = m.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn weird_cot_data_is_tolerated_and_stored() {
    let port = spawn_server(move |mut w| {
        w.serve(Duration::from_millis(2500), |w, asdu| {
            if is_gi(asdu) {
                for (i, cot) in [7u8, 10, 44, 20, 0].into_iter().enumerate() {
                    w.send_i(&data_sp(1 + i as u32, true, cot, 1));
                }
                w.send_i(&echo_cot(asdu, 10));
            }
        });
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    m.send_interrogation(1).await.unwrap();
    for i in 1..=5u32 {
        assert_eq!(wait_for_point(&m, i, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }),
            "COT-abnormal data IOA {i} should be stored (lenient compat)");
    }
    let _ = m.disconnect().await;
}

// ---------------------------------------------------------------------------
// C. 遥控确认 CA 匹配(M4 残余)
// ---------------------------------------------------------------------------

fn cmd_frame(ca: u16, ioa_n: u32, sco: u8) -> Vec<u8> {
    let b = ioa_n.to_le_bytes();
    let mut v = vec![0x68, 0, 0, 0, 0, 0, 45, 1, 6, 0, ca as u8, (ca >> 8) as u8, b[0], b[1], b[2], sco];
    v[1] = (v.len() - 2) as u8;
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sbo_response_from_wrong_ca_is_not_accepted() {
    let executed = Arc::new(AtomicBool::new(false));
    let executed_s = executed.clone();
    let port = spawn_server(move |mut w| {
        w.serve(Duration::from_millis(6500), |w, asdu| {
            if is_select(asdu) {
                // 错误地回 CA=2 的 ACT_CON(同 IOA=100/类型 45/COT=7)
                w.send_i(&echo_cot_ca(asdu, 7, 2));
            } else if is_execute(asdu) {
                executed_s.store(true, Ordering::SeqCst);
                w.send_i(&echo_cot_ca(asdu, 7, 2));
            }
        });
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sel = cmd_frame(1, 100, 0x81); // SE + ON
    let exe = cmd_frame(1, 100, 0x01); // ON
    let res = m.send_control_with_sbo(sel, exe, 100, "audit", FrameLabel::SingleCommand, 1).await;
    let err = res.expect_err("wrong-CA ACT_CON must not confirm a CA=1 command");
    assert!(err.to_string().contains("选择确认超时"), "unexpected error: {err}");
    assert!(!executed.load(Ordering::SeqCst), "Execute must not be sent after unmatched select response");
    let _ = m.disconnect().await;
}

// ---------------------------------------------------------------------------
// D. 非法短长度前缀重同步
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bogus_short_length_prefix_does_not_lose_valid_frame() {
    let port = spawn_server(move |mut w| {
        w.serve(Duration::from_millis(2500), |w, asdu| {
            if is_gi(asdu) {
                w.send_i(&echo_cot(asdu, 7));
                // 68 03 AA BB 不是合法 APDU(长度字段 < 4); 旧实现会吞掉紧随其后的
                // I 帧起始 0x68 → IOA 77 整帧丢失。
                let mut prefix = vec![0x68u8, 0x03, 0xAA, 0xBB];
                let f77 = {
                    let a = data_sp(77, true, 20, 1);
                    let mut f = vec![0x68, (4 + a.len()) as u8];
                    f.extend_from_slice(&(w.ns << 1).to_le_bytes());
                    f.extend_from_slice(&(w.nr << 1).to_le_bytes());
                    f.extend_from_slice(&a);
                    f
                };
                w.ns = (w.ns + 1) & 0x7FFF;
                prefix.extend_from_slice(&f77);
                w.send_raw(&prefix);
                w.send_i(&data_sp(78, true, 20, 1));
                w.send_i(&echo_cot(asdu, 10));
            }
        });
    });
    let mut m = MasterConnection::new(cfg(port));
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    m.send_interrogation(1).await.unwrap();
    assert_eq!(wait_for_point(&m, 77, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }),
        "valid frame right after bogus short-length APDU must not be lost");
    assert_eq!(wait_for_point(&m, 78, Duration::from_secs(2)).await, Some(DataPointValue::SinglePoint { value: true }));
    let _ = m.disconnect().await;
}

// ---------------------------------------------------------------------------
// E. TESTFR 存活检测
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unanswered_testfr_drops_link_after_t1() {
    let port = spawn_server(move |mut w| {
        // 只回应 STARTDT CON; 收到 TESTFR ACT 不回应 → t3 后发 TESTFR, t1 后判死
        let deadline = Instant::now() + Duration::from_millis(5000);
        while Instant::now() < deadline {
            for rx in w.recv(Duration::from_millis(50)) {
                if let Rx::U(0x07) = rx { w.send_u(&STARTDT_CON); }
            }
        }
    });
    let log = Arc::new(LogCollector::new());
    log.set_enabled(true);
    let mut m = MasterConnection::new(cfg(port)).with_log_collector(log.clone());
    m.connect().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && m.state() != MasterState::Error {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(m.state(), MasterState::Error, "unresponsive peer must be dropped after TESTFR+t1");
    let entries = log.get_all().await;
    assert!(entries.iter().any(|e| e.detail.contains("t1 超时")), "timeout should be logged");
    let _ = m.disconnect().await;
}

// ---------------------------------------------------------------------------
// F. 明文写路径并发: 大 I 帧写入被慢读对端阻塞时, t2/t3 控制帧不得与 I 帧交错
//    (tick_timers 经 PlainWriter 持 plain_write_lock; disconnect 写 STOPDT 同锁)。
//    旧实现 tick_timers 直接写 socket, 6 字节 S/TESTFR 可能插入部分写出的 I 帧。
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_large_iframes_and_idle_control_frames_keep_apdu_framing() {
    use std::sync::Mutex;
    let raw: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let raw_s = raw.clone();
    let done = Arc::new(AtomicBool::new(false));
    let done_s = done.clone();
    let port = spawn_server(move |mut w| {
        // 1) 等 STARTDT ACT 并回 CON
        let mut started = false;
        while !started {
            for rx in w.recv(Duration::from_millis(50)) {
                if let Rx::U(0x07) = rx { w.send_u(&STARTDT_CON); started = true; }
            }
        }
        // 2) 发一帧 I 数据, 让主站在 t2 到期时经 tick 写 S 帧(同时 t3 空闲心跳也会触发)
        w.send_i(&data_sp(900, true, 3, 1));
        // 3) 2.2s 不读: 让主站大 I 帧的 write_all 阻塞并持有 plain_write_lock
        std::thread::sleep(Duration::from_millis(2200));
        // 4) 开始慢读, 收集全部字节
        let mut collected = Vec::new();
        let mut buf = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last_data = Instant::now();
        while Instant::now() < deadline {
            match w.s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    collected.extend_from_slice(&buf[..n]);
                    last_data = Instant::now();
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => {
                    if !collected.is_empty() && last_data.elapsed() > Duration::from_millis(700) { break; }
                }
            }
        }
        *raw_s.lock().unwrap() = collected;
        done_s.store(true, Ordering::SeqCst);
    });

    let mut c = cfg(port);
    c.t1 = 10; c.t2 = 1; c.t3 = 1; c.w = 1000; c.k = 5000;
    let mut m = MasterConnection::new(c);
    m.connect().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    // 255B 大 I 帧(合法长度字段 0xFD, 载荷 0xA5), 连续发 4000 帧 ≈ 1MB, 超过本机
    // loopback 发送/接收缓冲, 从而在对端不读时阻塞在 write_all 中。
    let mut large = vec![0x68u8, 0xFD, 0, 0, 0, 0];
    large.extend(std::iter::repeat(0xA5u8).take(249));
    assert_eq!(large.len(), 255);
    let sender = async {
        for _ in 0..4000 {
            m.send_raw_apdu(large.clone()).await.expect("large I-frame send");
        }
    };
    tokio::time::timeout(Duration::from_secs(14), sender).await.expect("sender must not hang");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(done.load(Ordering::SeqCst), "server collector should finish");
    let bytes = raw.lock().unwrap().clone();
    let mut buf = bytes;
    let frames = extract_apdu_frames(&mut buf);
    assert!(buf.is_empty(), "trailing partial bytes: {} left", buf.len());
    let mut large_count = 0usize;
    let mut ctrl_count = 0usize;
    for f in &frames {
        match f.len() {
            255 => {
                assert_eq!(f[0], 0x68);
                assert_eq!(f[1], 0xFD);
                assert!(f[2] & 0x01 == 0, "large frame must stay I-frame");
                assert!(f[6..].iter().all(|b| *b == 0xA5),
                    "large I-frame payload corrupted (control frame interleaved?): first bytes {:02x?}", &f[..20]);
                large_count += 1;
            }
            6 => {
                let c1 = f[2];
                assert!(
                    c1 == 0x01 || c1 == 0x43 || c1 == 0x83 || c1 == 0x13 || c1 == 0x23 || c1 == 0x07 || c1 == 0x0B,
                    "unexpected 6-byte frame ctrl=0x{c1:02x}");
                ctrl_count += 1;
            }
            n => panic!("corrupted frame length {n} (APDU interleaving): {:02x?}", &f[..f.len().min(24)]),
        }
    }
    assert_eq!(large_count, 4000, "all large I-frames must arrive intact (ctrl frames: {ctrl_count})");
    assert!(ctrl_count >= 1, "expected at least one t2/t3 control frame during the idle gap");
    let _ = m.disconnect().await;
}

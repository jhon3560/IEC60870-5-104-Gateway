//! 2026-12 IEC104 审计回归:从站协议符合性 / 非标兼容 / 状态门控。
//!
//! 全部用原始 TCP 字节(不经 MasterConnection)验证线上行为:
//! - 标准 GI/CI(IOA=0 + QOI/QCC)与省略 IOA 的非标方言;
//! - 分组召唤 QOI=21..36、未知 QOI、CI 组召唤、IOA!=0、畸形短帧;
//! - 未知公共地址 GI/CI/对时/测试命令/遥控(含去激活)→ COT=46|P/N;
//! - STARTDT 前 / STOPDT 后的 I 帧只回 S 确认、不执行、不回 I 帧(GI 不再出现"半截 ACT_CON");
//! - C_TS_TA_1(107)测试命令;短 APDU 长度字段后的帧重同步。

use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::slave::{CyclicConfig, SlaveServer, SlaveTransportConfig, Station};
use iec104sim_core::types::AsduTypeId;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0, 0, 0];
const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0, 0, 0];
const STOPDT_ACT: [u8; 6] = [0x68, 0x04, 0x13, 0, 0, 0];
const STOPDT_CON: [u8; 6] = [0x68, 0x04, 0x23, 0, 0, 0];
const TESTFR_ACT: [u8; 6] = [0x68, 0x04, 0x43, 0, 0, 0];
const TESTFR_CON: [u8; 6] = [0x68, 0x04, 0x83, 0, 0, 0];

fn asdu(t: u8, cot: u8, ca: u16, body: &[u8]) -> Vec<u8> {
    let mut v = vec![t, 0x01, cot, 0x00, ca as u8, (ca >> 8) as u8];
    v.extend_from_slice(body);
    v
}
fn ioa(n: u32) -> [u8; 3] { let b = n.to_le_bytes(); [b[0], b[1], b[2]] }
fn gi(qoi: u8, ca: u16, with_ioa: bool) -> Vec<u8> {
    let mut b = Vec::new();
    if with_ioa { b.extend_from_slice(&ioa(0)); }
    b.push(qoi);
    asdu(100, 6, ca, &b)
}
fn ci(qcc: u8, ca: u16, with_ioa: bool) -> Vec<u8> {
    let mut b = Vec::new();
    if with_ioa { b.extend_from_slice(&ioa(0)); }
    b.push(qcc);
    asdu(101, 6, ca, &b)
}
fn clock(ca: u16, cot: u8, with_ioa: bool) -> Vec<u8> {
    let mut b = Vec::new();
    if with_ioa { b.extend_from_slice(&ioa(0)); }
    b.extend_from_slice(&[0, 0, 5, 0x02, 0x01, 0x01, 26]); // CP56Time2a
    asdu(103, cot, ca, &b)
}
fn ts_ta(ca: u16, cot: u8, ioa_val: u32) -> Vec<u8> {
    let mut b = ioa(ioa_val).to_vec();
    b.extend_from_slice(&[0, 0]); // TSC
    b.extend_from_slice(&[0, 0, 5, 0x02, 0x01, 0x01, 26]);
    asdu(107, cot, ca, &b)
}
fn single_cmd(ca: u16, cot: u8, ioa_val: u32) -> Vec<u8> {
    let mut b = ioa(ioa_val).to_vec();
    b.push(0x01); // SCO ON, execute
    asdu(45, cot, ca, &b)
}

#[derive(Debug, Clone)]
struct I {
    ns: u16,
    nr: u16,
    type_id: u8,
    vsq: u8,
    cot: u8,
    negative: bool,
    ca: u16,
    body: Vec<u8>, // IOA + 值
}

struct Raw {
    s: TcpStream,
    buf: Vec<u8>,
    ns: u16,
    nr: u16,
}

impl Raw {
    fn connect(port: u16) -> Self {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(30))).unwrap();
        Raw { s, buf: Vec::new(), ns: 0, nr: 0 }
    }
    fn send_raw(&mut self, b: &[u8]) { self.s.write_all(b).unwrap(); }
    fn send_u(&mut self, u: &[u8; 6]) { self.send_raw(u); }
    fn send_i(&mut self, asdu: &[u8]) {
        let mut f = vec![0x68, (4 + asdu.len()) as u8];
        f.extend_from_slice(&(self.ns << 1).to_le_bytes());
        f.extend_from_slice(&(self.nr << 1).to_le_bytes());
        f.extend_from_slice(asdu);
        self.ns = (self.ns + 1) & 0x7FFF;
        self.send_raw(&f);
    }
    fn send_s(&mut self) {
        let mut f = vec![0x68u8, 0x04, 0x01, 0x00];
        f.extend_from_slice(&(self.nr << 1).to_le_bytes());
        self.send_raw(&f);
    }

    /// 收帧直到 deadline; 自动对收到的 I 帧回 S 确认, 对 TESTFR ACT 回 CON。
    fn recv(&mut self, dur: Duration) -> Vec<I> {
        let deadline = Instant::now() + dur;
        let mut out = Vec::new();
        while Instant::now() < deadline {
            let mut tmp = [0u8; 4096];
            match self.s.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(_) => {}
            }
            loop {
                if self.buf.len() < 2 { break; }
                if self.buf[0] != 0x68 {
                    if let Some(i) = self.buf.iter().position(|b| *b == 0x68) { self.buf.drain(..i); continue; }
                    self.buf.clear(); break;
                }
                let len = self.buf[1] as usize;
                if len < 4 { self.buf.drain(..1); continue; }
                let total = len + 2;
                if self.buf.len() < total { break; }
                let frame: Vec<u8> = self.buf.drain(..total).collect();
                let c1 = frame[2];
                if c1 & 0x03 == 0x03 {
                    if c1 == 0x43 { self.send_u(&TESTFR_CON); }
                } else if c1 & 0x01 == 0x01 {
                    // S 帧
                } else {
                    let ns = u16::from_le_bytes([frame[2], frame[3]]) >> 1;
                    let nr = u16::from_le_bytes([frame[4], frame[5]]) >> 1;
                    let a = &frame[6..];
                    let cot_b = a[2];
                    let ca = u16::from_le_bytes([a[4], a[5]]);
                    self.nr = (ns + 1) & 0x7FFF;
                    let parsed = I {
                        ns, nr, type_id: a[0], vsq: a[1], cot: cot_b & 0x3F,
                        negative: cot_b & 0x40 != 0, ca, body: a[6..].to_vec(),
                    };
                    out.push(parsed);
                    self.send_s();
                }
            }
        }
        out
    }
    fn startdt(&mut self) -> Vec<I> {
        self.send_u(&STARTDT_ACT);
        self.recv(Duration::from_millis(350))
    }
    fn close(self) {}
}

fn assert_con(f: &I) {
    assert_eq!(f.type_id, 100, "expect C_IC_NA_1, got {f:?}");
    assert!(f.negative, "expect negative ACT_CON, got {f:?}");
    assert_eq!(f.cot, 7, "expect COT=7 negative, got {f:?}");
}

/// 解析 SQ=1/0 的 M_SP_NA_1(1) 与 M_ME_NC_1(13) 数据帧, 返回 (type, cot, ioas)。
fn data_ioas(frames: &[I]) -> Vec<(u8, u8, u32)> {
    let mut out = Vec::new();
    for f in frames {
        if f.type_id != 1 && f.type_id != 13 { continue; }
        let sq = f.vsq & 0x80 != 0;
        let n = (f.vsq & 0x7F) as usize;
        let elem = if f.type_id == 1 { 1usize } else { 5usize };
        let mut off = 0usize;
        let mut base = 0u32;
        for i in 0..n {
            if !sq || i == 0 {
                base = u32::from_le_bytes([f.body[off], f.body[off + 1], f.body[off + 2], 0]);
                off += 3;
            }
            let cur = if sq { base + i as u32 } else { base };
            out.push((f.type_id, f.cot, cur));
            off += elem;
        }
    }
    out
}

fn gi_data_summary(frames: &[I]) -> (u32, Vec<(u8, u8, u32)>, Option<&I>) {
    let con = frames.iter().find(|f| f.type_id == 100 && f.cot == 7 && !f.negative).expect("positive ACT_CON");
    let term = frames.iter().find(|f| f.type_id == 100 && f.cot == 10 && !f.negative);
    (con.cot as u32, data_ioas(frames), term)
}

async fn spawn_slave() -> (SlaveServer, u16, Arc<LogCollector>) {
    let port = free_port();
    let log = Arc::new(LogCollector::new());
    log.set_enabled(true);
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(), port, ..Default::default()
    }).with_log_collector(log.clone());
    let mut st = Station::new(1, "audit");
    for (ioa_n, group, ty) in [
        (1u32, 1u8, AsduTypeId::MSpNa1), (2, 1, AsduTypeId::MSpNa1),
        (3, 2, AsduTypeId::MSpNa1), (4, 0, AsduTypeId::MSpNa1),
        (10, 1, AsduTypeId::MMeNc1), (11, 1, AsduTypeId::MMeNc1),
    ] {
        let mut dp = DataPoint::new(ioa_n, ty);
        dp.value = match ty {
            AsduTypeId::MMeNc1 => DataPointValue::ShortFloat { value: 1.5 + ioa_n as f32 },
            _ => DataPointValue::SinglePoint { value: ioa_n % 2 == 1 },
        };
        dp.group = group;
        st.data_points.insert(dp);
    }
    st.add_point(iec104sim_core::data_point::InformationObjectDef {
        ioa: 100, asdu_type: AsduTypeId::CScNa1,
        category: iec104sim_core::types::DataCategory::SingleCommand,
        name: "cmd".into(), comment: String::new(), mapping: None,
        command_qualifier: None, select_before_operate: None, group: None,
    }).unwrap();
    slave.add_station(st).await.unwrap();
    slave.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    (slave, port, log)
}

fn set_of(v: &[(u8, u8, u32)]) -> std::collections::BTreeSet<(u8, u8, u32)> {
    v.iter().filter(|(t, _, _)| *t == 1 || *t == 13).copied().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gi_ci_standard_and_legacy_noioa_roundtrip() {
    let (mut slave, port, _log) = spawn_slave().await;
    let mut c = Raw::connect(port);
    let init = c.startdt();
    assert!(init.iter().any(|f| f.type_id == 70 && f.cot == 4 && f.ca == 1), "M_EI_NA_1 after STARTDT: {init:?}");

    // A) 标准 GI: IOA=0 + QOI=20
    c.send_i(&gi(20, 1, true));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    let s = set_of(&data);
    assert!(term.is_some(), "standard GI must end with ACT_TERM: {fs:?}");
    assert_eq!(s.len(), 6, "station GI should return 6 points, got {s:?}");
    assert!(s.iter().all(|(_, cot, _)| *cot == 20), "station GI data COT=20: {s:?}");

    // B) 标准分组 GI: IOA=0 + QOI=21 → 只带 group=1 (IOA 1,2,10,11), 数据 COT=21
    c.send_i(&gi(21, 1, true));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    let s = set_of(&data);
    assert!(term.is_some());
    assert_eq!(s, std::collections::BTreeSet::from([
        (1u8, 21u8, 1u32), (1, 21, 2), (13, 21, 10), (13, 21, 11)]), "standard group GI: {s:?}");

    // C) 非标省略 IOA 的 GI QOI=20 → 全站
    c.send_i(&gi(20, 1, false));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    assert!(term.is_some(), "legacy no-IOA GI should still complete: {fs:?}");
    assert_eq!(set_of(&data).len(), 6);

    // D) 非标省略 IOA 的分组 GI QOI=21 → 仍按组 1 过滤、COT=21(旧实现误当 QOI=20 全站上送)
    c.send_i(&gi(21, 1, false));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    let s = set_of(&data);
    assert!(term.is_some());
    assert_eq!(s, std::collections::BTreeSet::from([
        (1u8, 21u8, 1u32), (1, 21, 2), (13, 21, 10), (13, 21, 11)]),
        "legacy no-IOA group GI must filter group 1 & use COT=21, got {s:?}");
    assert!(fs.iter().any(|f| f.type_id == 100 && f.cot == 10 && f.body.last() == Some(&21)));

    // E) 未知 QOI(50): 标准/无 IOA 都必须否定确认且不上送数据
    for with_ioa in [true, false] {
        c.send_i(&gi(50, 1, with_ioa));
        let fs = c.recv(Duration::from_millis(450));
        assert_eq!(fs.len(), 1, "unknown QOI must yield exactly one negative ACT_CON, got {fs:?}");
        assert_con(&fs[0]);
        assert!(fs[0].body.last() == Some(&50));
    }

    // F) 标准 CI: IOA=0 + QCC=5 → ACT_CON + ACT_TERM
    c.send_i(&ci(5, 1, true));
    let fs = c.recv(Duration::from_millis(600));
    assert!(fs.iter().any(|f| f.type_id == 101 && f.cot == 7 && !f.negative), "CI ACT_CON: {fs:?}");
    assert!(fs.iter().any(|f| f.type_id == 101 && f.cot == 10 && !f.negative), "CI ACT_TERM: {fs:?}");

    // G) 非标省略 IOA 的 CI QCC=5 → 同样正应答(旧实现 QCC 越界成 0 → 否定)
    c.send_i(&ci(5, 1, false));
    let fs = c.recv(Duration::from_millis(600));
    assert!(fs.iter().any(|f| f.type_id == 101 && f.cot == 7 && !f.negative), "legacy no-IOA CI ACT_CON: {fs:?}");
    assert!(fs.iter().any(|f| f.type_id == 101 && f.cot == 10 && !f.negative), "legacy no-IOA CI ACT_TERM: {fs:?}");

    // H) GI 带非 0 IOA → COT=47|NEG(lib60870 语义),不得执行
    let mut bad_gi = asdu(100, 6, 1, &[5, 0, 0, 20]);
    c.send_i(&bad_gi);
    let fs = c.recv(Duration::from_millis(450));
    assert_eq!(fs.len(), 1, "nonzero IOA must not run GI: {fs:?}");
    assert_eq!(fs[0].cot, 47);
    assert!(fs[0].negative);
    bad_gi.clear();

    c.close();
    slave.stop().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_ca_is_rejected_for_system_commands() {
    let (mut slave, port, _log) = spawn_slave().await;
    let mut c = Raw::connect(port);
    let init = c.startdt();
    assert!(init.iter().any(|f| f.type_id == 70), "init: {init:?}");

    // GI / CI / 对时 / 测试命令 / 遥控(激活&去激活) CA=99 → 46|N
    let cases: Vec<(&str, Vec<u8>, u8)> = vec![
        ("GI", gi(20, 99, true), 100),
        ("CI", ci(5, 99, true), 101),
        ("clock", clock(99, 6, true), 103),
        ("C_TS_TA_1", ts_ta(99, 6, 0), 107),
        ("single cmd", single_cmd(99, 6, 100), 45),
        ("single cmd deact", single_cmd(99, 8, 100), 45),
    ];
    for (name, frame, ty) in cases {
        c.send_i(&frame);
        let fs = c.recv(Duration::from_millis(450));
        assert_eq!(fs.len(), 1, "{name}: unknown CA should produce exactly one negative response, got {fs:?}");
        let f = &fs[0];
        assert_eq!(f.type_id, ty, "{name}: type");
        assert_eq!(f.ca, 99, "{name}: echo CA");
        assert!(f.negative, "{name}: must be negative: {f:?}");
        assert_eq!(f.cot, 46, "{name}: COT must be 46 (unknown CA): {f:?}");
    }

    // 已知 CA 仍正常(GI 全流程)
    c.send_i(&gi(20, 1, true));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    assert!(term.is_some());
    assert_eq!(set_of(&data).len(), 6);

    c.close();
    slave.stop().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c_ts_ta_1_test_command_confirmation() {
    let (mut slave, port, _log) = spawn_slave().await;
    let mut c = Raw::connect(port);
    let _ = c.startdt();

    // 合法: COT=6, IOA=0 → COT=7 肯定确认, 原样回显
    c.send_i(&ts_ta(1, 6, 0));
    let fs = c.recv(Duration::from_millis(450));
    assert_eq!(fs.len(), 1, "{fs:?}");
    assert_eq!((fs[0].type_id, fs[0].cot, fs[0].negative, fs[0].ca), (107, 7, false, 1));
    assert_eq!(fs[0].body.len(), 12, "IOA(3)+TSC(2)+CP56(7)");

    // 非激活 COT=8 → 45|N
    c.send_i(&ts_ta(1, 8, 0));
    let fs = c.recv(Duration::from_millis(450));
    assert_eq!((fs[0].cot, fs[0].negative), (45, true), "{fs:?}");

    // IOA!=0 → 47|N
    c.send_i(&ts_ta(1, 6, 5));
    let fs = c.recv(Duration::from_millis(450));
    assert_eq!((fs[0].cot, fs[0].negative), (47, true), "{fs:?}");

    // 短帧 → 44|N
    c.send_i(&asdu(107, 6, 1, &[0, 0, 0, 0]));
    let fs = c.recv(Duration::from_millis(450));
    assert_eq!((fs[0].type_id, fs[0].cot, fs[0].negative), (107, 44, true), "{fs:?}");

    c.close();
    slave.stop().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iframes_before_startdt_and_after_stopdt_are_discarded_not_executed() {
    let (mut slave, port, _log) = spawn_slave().await;
    let mut c = Raw::connect(port);

    // ---- STARTDT 前: GI / 对时 / 遥控 均不得执行、不得回 I 帧, 仅回 S 确认 ----
    for (name, frame) in [
        ("GI", gi(20, 1, true)),
        ("clock", clock(1, 6, true)),
        ("cmd", single_cmd(1, 6, 100)),
    ] {
        c.send_i(&frame);
        let fs = c.recv(Duration::from_millis(350));
        assert!(fs.is_empty(), "{name} before STARTDT must not yield any I-frame (半截 ACT_CON/执行), got {fs:?}");
    }

    // STARTDT → CON + M_EI; 序号已随丢弃帧推进(nr=3), 之后 GI 正常
    let init = c.startdt();
    assert!(init.iter().any(|f| f.type_id == 70), "M_EI after STARTDT: {init:?}");
    let ei = init.iter().find(|f| f.type_id == 70).unwrap();
    assert_eq!(ei.nr, 3, "slave must consume pre-STARTDT N(S)=0..2: {ei:?}");

    c.send_i(&gi(20, 1, true));
    let fs = c.recv(Duration::from_millis(700));
    let (_, data, term) = gi_data_summary(&fs);
    assert!(term.is_some(), "GI after STARTDT must complete: {fs:?}");
    assert_eq!(set_of(&data).len(), 6);

    // ---- STOPDT 后: 同样的 I 帧只回 S 确认, 不执行/不回 ACT_CON/ACT_TERM ----
    c.send_u(&STOPDT_ACT);
    let fs = c.recv(Duration::from_millis(300));
    assert!(fs.is_empty(), "STOPDT CON is U-frame, no I expected: {fs:?}");
    for (name, frame) in [
        ("GI", gi(20, 1, true)),
        ("GI no-IOA", gi(21, 1, false)),
        ("clock", clock(1, 6, true)),
        ("cmd", single_cmd(1, 6, 100)),
        ("C_TS_TA_1", ts_ta(1, 6, 0)),
    ] {
        c.send_i(&frame);
        let fs = c.recv(Duration::from_millis(350));
        assert!(fs.is_empty(), "{name} after STOPDT must be discarded (仅 S 确认), got {fs:?}");
    }

    // 重新 STARTDT → 可恢复: 先收到 M_EI_NA_1(nr 应已计入 STOPDT 后丢弃的 5 帧), 再 GI 正常
    c.send_u(&STARTDT_ACT);
    let fs = c.recv(Duration::from_millis(350));
    let ei = fs.iter().find(|f| f.type_id == 70).unwrap_or_else(|| panic!("M_EI after re-STARTDT: {fs:?}"));
    assert_eq!(ei.nr, 9, "slave must consume all discarded N(S) (3 pre-STARTDT + GI + 5 post-STOPDT)");
    c.send_i(&gi(20, 1, true));
    let fs = c.recv(Duration::from_millis(800));
    let (_, data, term) = gi_data_summary(&fs);
    assert!(term.is_some(), "GI after re-STARTDT must complete: {fs:?}");
    assert_eq!(set_of(&data).len(), 6);

    c.close();
    slave.stop().await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn short_bogus_length_prefix_does_not_lose_next_frame() {
    let (mut slave, port, _log) = spawn_slave().await;
    let mut c = Raw::connect(port);
    let _ = c.startdt();

    // 垃圾 + 非法短长度(68 03 AA BB) + 合法 GI 帧: 旧实现会吞掉合法帧的 0x68 导致丢帧
    let mut wire = vec![0x00u8, 0x68, 0x03, 0xAA, 0xBB];
    let mut f = vec![0x68, (4 + gi(20, 1, true).len()) as u8];
    f.extend_from_slice(&(c.ns << 1).to_le_bytes());
    f.extend_from_slice(&(c.nr << 1).to_le_bytes());
    f.extend_from_slice(&gi(20, 1, true));
    wire.extend_from_slice(&f);
    c.ns = (c.ns + 1) & 0x7FFF;
    c.send_raw(&wire);
    let fs = c.recv(Duration::from_millis(800));
    let (_, data, term) = gi_data_summary(&fs);
    assert!(term.is_some(), "GI after bogus prefix must complete: {fs:?}");
    assert_eq!(set_of(&data).len(), 6);

    c.close();
    slave.stop().await.ok();
}

/// C8 回归: 对端不 ACK、80 个周期点(k=12 后每个点 wait_window 1s)时,
/// stop() 必须快速返回(旧实现要等剩余点位逐个超时 ~68s; startdt_gating 70s 根因)。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_is_prompt_when_peer_never_acks_cyclic_frames() {
    let port = free_port();
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(), port, ..Default::default()
    });
    slave.add_station(Station::with_default_points(1, "T", 10)).await.unwrap(); // 8 类 × 10 = 80 点
    slave.set_cyclic_config(1, CyclicConfig { enabled: true, interval_ms: 50 }).await.unwrap();
    slave.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    let mut c = Raw::connect(port);
    c.send_u(&STARTDT_ACT);
    // 只发 STARTDT, 不读不 ACK; 让周期任务进入 k 满后的逐点 1s wait_window。
    tokio::time::sleep(Duration::from_millis(400)).await;
    let t0 = Instant::now();
    slave.stop().await.ok();
    let elapsed = t0.elapsed();
    assert!(elapsed < Duration::from_millis(2500), "slave.stop() took {elapsed:?} with non-ACKing peer; cyclic/GI tasks must observe stop promptly");
    c.close();
}

//! 审计探针：主站对不标准子站行为的实际兼容性（STARTDT 缺失、无 ACT_CON/ACT_TERM、STARTDT 前数据、异常 COT）。
//! 2026-12-16 全盘审计新增；打印实测矩阵，供报告与后续兼容选项/回归使用。

use iec104sim_core::master::{MasterConfig, MasterConnection, MasterState};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn iframe(ns: u16, nr: u16, asdu: &[u8]) -> Vec<u8> {
    let nss = ns << 1;
    let nrs = nr << 1;
    let mut v = vec![0x68, (4 + asdu.len()) as u8, nss as u8, (nss >> 8) as u8, nrs as u8, (nrs >> 8) as u8];
    v.extend_from_slice(asdu);
    v
}

fn single_point_asdu(ioa: u32, value: bool, cot: u8, ca: u16) -> Vec<u8> {
    let mut v = vec![1u8, 0x01, cot, 0x00];
    v.extend_from_slice(&ca.to_le_bytes());
    v.extend_from_slice(&ioa.to_le_bytes()[..3]);
    v.push(if value { 0x01 } else { 0x00 });
    v
}

fn mei_asdu(ca: u16) -> Vec<u8> {
    let mut v = vec![70u8, 0x01, 0x04, 0x00];
    v.extend_from_slice(&ca.to_le_bytes());
    v.extend_from_slice(&[0, 0, 0, 0]); // IOA=0 + COI=0
    v
}

/// 读取一个完整 APDU（阻塞，带读超时）。
fn read_apdu(stream: &mut std::net::TcpStream, pending: &mut Vec<u8>, timeout_ms: u64) -> Option<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_millis(timeout_ms))).ok();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms * 4);
    loop {
        if pending.len() >= 2 && pending[0] == 0x68 {
            let len = pending[1] as usize + 2;
            if pending.len() >= len {
                let f = pending.drain(..len).collect();
                return Some(f);
            }
        }
        if Instant::now() >= deadline { return None; }
        let mut buf = [0u8; 512];
        match stream.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(_) => {
                if Instant::now() >= deadline { return None; }
            }
        }
    }
}

struct Peer {
    port: u16,
    stop: mpsc::Sender<()>,
    join: Option<thread::JoinHandle<()>>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}

fn spawn_peer<F>(f: F) -> Peer
where F: FnOnce(std::net::TcpStream, mpsc::Receiver<()>) + Send + 'static {
    let port = free_port();
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let (tx, rx) = mpsc::channel();
    let join = thread::spawn(move || {
        listener.set_nonblocking(true).ok();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut stream = None;
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((s, _)) => { stream = Some(s); break; }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        if let Some(s) = stream { f(s, rx); }
    });
    Peer { port, stop: tx, join: Some(join) }
}

async fn wait_data(master: &MasterConnection, ms: u64) -> usize {
    let deadline = Instant::now() + Duration::from_millis(ms);
    loop {
        let data = master.received_data.read().await;
        let n = data.ca_map(1).map(|m| m.len()).unwrap_or(0);
        if n > 0 || Instant::now() >= deadline { return n; }
        drop(data);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_master_quirky_slave_matrix() {
    // A) 子站忽略 STARTDT，只自发上送（先 M_EI + 数据）
    let peer = spawn_peer(|mut s, _stop| {
        let mut pending = Vec::new();
        // 读 STARTDT ACT（不回复）
        let _ = read_apdu(&mut s, &mut pending, 500);
        thread::sleep(Duration::from_millis(100));
        let _ = s.write_all(&iframe(0, 0, &mei_asdu(1)));
        let _ = s.write_all(&iframe(1, 0, &single_point_asdu(100, true, 20, 1)));
        thread::sleep(Duration::from_secs(5));
    });
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(), port: peer.port, common_address: 1,
        t1: 1, t2: 1, t3: 30, ..Default::default()
    });
    master.connect().await.expect("connect A");
    let n = wait_data(&master, 800).await;
    let init = master.is_initialized();
    let gi = master.send_interrogation(1).await;
    eprintln!("[matrix A] ignore-STARTDT: spontaneous points={n}, M_EI={init}, send_GI={:?}", gi.as_ref().err().map(|e| e.to_string()));
    assert_eq!(n, 1, "spontaneous data before STARTDT should still be stored");
    assert!(init, "M_EI before STARTDT should be observed");
    assert!(gi.as_ref().unwrap_err().to_string().contains("STARTDT"), "default standard mode must wait STARTDT CON");
    let _ = master.disconnect().await;
    drop(peer);

    // A2) 兼容开关：require_startdt_con=false 时，忽略 STARTDT 的子站也可发 GI/收数据。
    let peer = spawn_peer(|mut s, _stop| {
        let mut pending = Vec::new();
        let _ = read_apdu(&mut s, &mut pending, 500);
        thread::sleep(Duration::from_millis(80));
        let _ = s.write_all(&iframe(0, 0, &mei_asdu(1)));
        // 等待 GI 命令，收到后回一条数据（不要求 STARTDT 握手）
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            if let Some(f) = read_apdu(&mut s, &mut pending, 300) {
                if f.len() >= 7 && f[2] & 0x01 == 0 && f[6] == 100 {
                    let _ = s.write_all(&iframe(1, 0, &single_point_asdu(101, true, 20, 1)));
                    break;
                }
            }
        }
        thread::sleep(Duration::from_secs(2));
    });
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(), port: peer.port, common_address: 1,
        t1: 2, t2: 2, t3: 30, require_startdt_con: false, ..Default::default()
    });
    master.connect().await.expect("connect A2");
    tokio::time::sleep(Duration::from_millis(250)).await;
    let gi = master.send_interrogation(1).await;
    let n = wait_data(&master, 1200).await;
    eprintln!("[matrix A2] compat STARTDT: points={n}, send_GI={:?}", gi.as_ref().err().map(|e| e.to_string()));
    assert!(gi.is_ok(), "require_startdt_con=false should allow GI without STARTDT CON");
    assert!(n >= 1, "GI response should be stored in compat mode");
    let _ = master.disconnect().await;
    drop(peer);

    // B) 子站正常回 STARTDT_CON，但 GI 只回数据、不发 ACT_CON/ACT_TERM
    let peer = spawn_peer(|mut s, _stop| {
        let mut pending = Vec::new();
        if let Some(f) = read_apdu(&mut s, &mut pending, 1000) {
            if f.len() >= 6 && f[2] == 0x07 {
                let _ = s.write_all(&[0x68, 0x04, 0x0B, 0, 0, 0]);
                let _ = s.write_all(&iframe(0, 0, &mei_asdu(1)));
            }
        }
        // 读 GI 命令（可能先收到 TESTFR 等，跳过 U 帧）
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if let Some(f) = read_apdu(&mut s, &mut pending, 400) {
                if f.len() >= 7 && f[2] & 0x01 == 0 && f[6] == 100 {
                    // 仅回数据 I 帧（COT=20），无 ACT_CON / ACT_TERM
                    let _ = s.write_all(&iframe(1, 1, &single_point_asdu(101, true, 20, 1)));
                    break;
                }
            }
        }
        thread::sleep(Duration::from_secs(3));
    });
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(), port: peer.port, common_address: 1,
        t1: 2, t2: 2, t3: 30, ..Default::default()
    });
    master.connect().await.expect("connect B");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let gi = master.send_interrogation(1).await;
    let n = wait_data(&master, 1200).await;
    eprintln!("[matrix B] no-ACT_CON/ACT_TERM: send_GI={:?}, points={n}", gi.as_ref().err().map(|e| e.to_string()));
    assert!(gi.is_ok(), "master should tolerate GI response without ACT_CON/ACT_TERM");
    assert_eq!(n, 1, "GI data without ACT_CON should still be stored");
    let _ = master.disconnect().await;
    drop(peer);

    // C) 子站先发数据、后回 STARTDT_CON（非标顺序）
    let peer = spawn_peer(|mut s, _stop| {
        let mut pending = Vec::new();
        let _ = read_apdu(&mut s, &mut pending, 500);
        // STARTDT 前先发数据
        let _ = s.write_all(&iframe(0, 0, &single_point_asdu(102, true, 3, 1)));
        thread::sleep(Duration::from_millis(200));
        let _ = s.write_all(&[0x68, 0x04, 0x0B, 0, 0, 0]);
        let _ = s.write_all(&iframe(1, 0, &mei_asdu(1)));
        thread::sleep(Duration::from_secs(4));
    });
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(), port: peer.port, common_address: 1,
        t1: 2, t2: 2, t3: 30, ..Default::default()
    });
    master.connect().await.expect("connect C");
    let n = wait_data(&master, 1200).await;
    let gi = master.send_interrogation(1).await;
    eprintln!("[matrix C] data-before-STARTDT_CON: points={n}, M_EI={}, send_GI={:?}", master.is_initialized(), gi.as_ref().err().map(|e| e.to_string()));
    assert!(n >= 1, "data arriving before STARTDT CON should be stored");
    assert!(master.is_initialized(), "M_EI arriving after data should still mark initialized");
    assert!(gi.is_ok(), "GI should work once STARTDT CON arrives");
    let _ = master.disconnect().await;
    drop(peer);

    // D) 子站只在 STARTDT_CON 后接受 GI，但不 ACK 我方 I 帧（无 N(R) 推进）→ k 窗口后发送失败
    let peer = spawn_peer(|mut s, _stop| {
        let mut pending = Vec::new();
        if let Some(f) = read_apdu(&mut s, &mut pending, 1000) {
            if f.len() >= 6 && f[2] == 0x07 {
                let _ = s.write_all(&[0x68, 0x04, 0x0B, 0, 0, 0]);
                let _ = s.write_all(&iframe(0, 0, &mei_asdu(1)));
            }
        }
        // 收 I 帧但不回 S/不推进 N(R)，仅保持读
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) {
            let _ = read_apdu(&mut s, &mut pending, 300);
        }
    });
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(), port: peer.port, common_address: 1,
        t1: 1, t2: 1, t3: 30, k: 2, w: 1, ..Default::default()
    });
    master.connect().await.expect("connect D");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut outcomes = Vec::new();
    for _ in 0..4 {
        let r = master.send_interrogation(1).await;
        outcomes.push(match r { Ok(()) => "ok".to_string(), Err(e) => format!("err:{e}") });
    }
    eprintln!("[matrix D] no-ACK slave (k=2,t1=1): GI outcomes={outcomes:?}, state={:?}", master.state());
    assert_eq!(outcomes[0], "ok");
    assert_eq!(outcomes[1], "ok");
    assert!(outcomes[2].contains("k 窗口等待 ACK 超时") && outcomes[3].contains("k 窗口等待 ACK 超时"), "k window full must fail with ACK timeout: {outcomes:?}");
    assert_eq!(master.state(), MasterState::Connected, "no-ACK slave does not auto-disconnect (documented limitation)");
    let _ = master.disconnect().await;
    drop(peer);
}

//! 审计用：把随机/畸形 I 帧通过真实 TCP 喂给 MasterConnection，验证接收线程不 panic、
//! 不因畸形 ASDU 卡死，且后续合法 M_EI_NA_1 仍能被处理。2026-12-16 全盘审计新增。

use iec104sim_core::master::{MasterConfig, MasterConnection, MasterState};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self { Self(seed.max(1)) }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        self.0 = x; x
    }
    fn byte(&mut self) -> u8 { (self.next() >> 24) as u8 }
    fn below(&mut self, n: usize) -> usize { (self.next() as usize) % n }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn make_iframe(ns: u16, nr: u16, asdu: &[u8]) -> Vec<u8> {
    let len = (4 + asdu.len()) as u8;
    let ns2 = ns << 1;
    let nr2 = nr << 1;
    let mut v = vec![0x68, len, ns2 as u8, (ns2 >> 8) as u8, nr2 as u8, (nr2 >> 8) as u8];
    v.extend_from_slice(asdu);
    v
}

fn make_asdu(type_id: u8, vsq: u8, cot: u8, ca: u16, body: &[u8]) -> Vec<u8> {
    let mut v = vec![type_id, vsq, cot, 0x00];
    v.extend_from_slice(&ca.to_le_bytes());
    v.extend_from_slice(body);
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fuzz_master_receiver_handles_malformed_asdus_and_stays_alive() {
    let port = free_port();
    let mut rng = Rng::new(0xF022_1040_2026_1216);
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut ns: u16 = 0;
    let nr: u16 = 0;
    // 5000 个随机/半结构化 ASDU 的 I 帧；部分 type/VSQ 落在常见遥测/控制类型上
    let interesting = [1u8, 3, 9, 11, 13, 15, 20, 30, 31, 34, 35, 36, 37, 38, 45, 46, 47, 48, 49, 50, 58, 59, 60, 61, 62, 63, 64, 70, 71, 72, 100, 250];
    for i in 0..5000usize {
        let len = rng.below(120);
        let mut asdu = vec![0u8; len];
        for b in asdu.iter_mut() { *b = rng.byte(); }
        if !asdu.is_empty() {
            if i % 3 != 0 {
                asdu[0] = interesting[rng.below(interesting.len())];
                if asdu.len() >= 2 {
                    asdu[1] = (rng.byte() & 0x7F) | if rng.below(2) == 0 { 0x80 } else { 0 };
                }
                if asdu.len() >= 3 { asdu[2] = rng.byte() & 0x7F; }
                // CA 多为 1，让部分帧命中 configured_cas/解析路径
                if asdu.len() >= 6 {
                    asdu[4] = 1; asdu[5] = 0;
                }
            }
        }
        frames.push(make_iframe(ns, nr, &asdu));
        ns = (ns + 1) & 0x7FFF;
    }
    // 末尾放一条合法 M_EI_NA_1（type=70, VSQ=1, COT=4, CA=1, IOA=0, COI=0）
    let mei = make_asdu(70, 0x01, 0x04, 1, &[0x00, 0x00, 0x00, 0x00]);
    let mei_ns = ns;
    frames.push(make_iframe(mei_ns, nr, &mei));

    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let sender = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(200))).ok();
        // 等 STARTDT ACT（可能先收到别的；按帧扫描）
        let mut buf = [0u8; 512];
        let mut pending = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut handshaked = false;
        while Instant::now() < deadline && !handshaked {
            if let Ok(n) = stream.read(&mut buf) {
                pending.extend_from_slice(&buf[..n]);
                let mut off = 0;
                while pending.len() - off >= 2 {
                    if pending[off] != 0x68 { off += 1; continue; }
                    let l = pending[off + 1] as usize + 2;
                    if pending.len() - off < l { break; }
                    if l >= 3 && pending[off + 2] == 0x07 {
                        handshaked = true;
                    }
                    off += l;
                }
                pending.drain(..off);
            }
        }
        // STARTDT CON
        let _ = stream.write_all(&[0x68, 0x04, 0x0B, 0x00, 0x00, 0x00]);
        // 连续发随机帧；期间偶发读掉主站发的 S/TESTFR，避免其写缓冲阻塞
        for (idx, f) in frames.iter().enumerate() {
            if stream.write_all(f).is_err() { break; }
            if idx % 50 == 0 {
                let _ = stream.read(&mut buf);
            }
            if idx % 20 == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        // 保持连接，直到测试结束
        thread::sleep(Duration::from_secs(5));
    });

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        t1: 5,
        t2: 2,
        t3: 10,
        k: 12,
        w: 8,
        ..Default::default()
    });
    master.connect().await.expect("connect to fuzz peer");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut got_init = false;
    while Instant::now() < deadline {
        if master.is_initialized() { got_init = true; break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(master.state(), MasterState::Connected, "master left Connected after fuzz frames");
    assert!(got_init, "master receiver stopped processing before trailing valid M_EI_NA_1 (possible panic/stall on malformed ASDU)");
    master.disconnect().await.ok();
    drop(sender);
}

//! 审计回归：从站 STARTDT/STOPDT 门控、未知 CA、非标无 IOA GI/CI 兼容。
//! 2026-12-16 全盘审计新增（对应 IEC104 审计高/中危项）。
//! 断言：未 STARTDT / STOPDT 后 I 帧仅回 S 确认、不执行业务、不回半截 ACT_CON；
//! 未知 CA 的 GI/CI/对时/控制统一 COT=46N；未知 IOA 控制 COT=47N。

use iec104sim_core::slave::{SlaveServer, SlaveTransportConfig, Station};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout, Duration};

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn gi_frame(ns: u16, nr: u16, ca: u16) -> Vec<u8> {
    let nss = ns << 1;
    let nrs = nr << 1;
    let ca_b = ca.to_le_bytes();
    // 标准 C_IC_NA_1: type=100, VSQ=1, COT=6, CA, IOA=0, QOI=20
    vec![0x68, 0x0E, nss as u8, (nss >> 8) as u8, nrs as u8, (nrs >> 8) as u8,
         100, 1, 6, 0, ca_b[0], ca_b[1], 0, 0, 0, 20]
}

async fn read_frames(stream: &mut TcpStream, wait_ms: u64) -> Vec<Vec<u8>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    if let Ok(Ok(n)) = timeout(Duration::from_millis(wait_ms), stream.read(&mut tmp)).await {
        if n > 0 {
            buf.extend_from_slice(&tmp[..n]);
        }
    }
    let short = tokio::time::Instant::now() + Duration::from_millis(120);
    while tokio::time::Instant::now() < short {
        let mut t2 = [0u8; 1024];
        match timeout(short - tokio::time::Instant::now(), stream.read(&mut t2)).await {
            Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&t2[..n]),
            _ => break,
        }
    }
    let mut out = Vec::new();
    let mut off = 0;
    while off + 2 <= buf.len() {
        if buf[off] != 0x68 { off += 1; continue; }
        let fl = buf[off + 1] as usize + 2;
        if off + fl > buf.len() { break; }
        out.push(buf[off..off + fl].to_vec());
        off += fl;
    }
    out
}

fn describe(frames: &[Vec<u8>]) -> Vec<String> {
    frames.iter().map(|f| {
        if f.len() < 6 { return format!("short {:02X?}", f); }
        let c = f[2];
        if c & 0x03 == 0x03 { return format!("U ctrl=0x{c:02X}"); }
        if c & 0x01 == 0x01 { return format!("S ctrl=0x{c:02X}"); }
        let ty = f.get(6).copied().unwrap_or(0);
        let cot = f.get(8).copied().unwrap_or(0) & 0x3F;
        let pn = if f.get(8).copied().unwrap_or(0) & 0x40 != 0 { "N" } else { "P" };
        format!("I type={ty} COT={cot}{pn} len={}", f.len())
    }).collect()
}

fn assert_only_s(frames: &[Vec<u8>], what: &str) {
    assert!(!frames.is_empty(), "{what}: expected at least an S-frame ack");
    for f in frames {
        assert!(
            f.len() >= 6 && (f[2] & 0x03) == 0x01,
            "{what}: must only ack with S-frame, got {:?}",
            describe(std::slice::from_ref(f))
        );
    }
}

fn assert_i_cot(frames: &[Vec<u8>], ty: u8, cot: u8, neg: bool, what: &str) {
    let found = frames.iter().any(|f| {
        f.len() >= 12
            && (f[2] & 0x01) == 0
            && f[6] == ty
            && (f[8] & 0x3F) == cot
            && ((f[8] & 0x40) != 0) == neg
    });
    assert!(found, "{what}: expected I type={ty} COT={cot}{} in {:?}", if neg { "N" } else { "P" }, describe(frames));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slave_gates_iframes_until_startdt_and_rejects_unknown_ca() {
    let port = free_port();
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    slave.add_station(Station::with_default_points(1, "probe", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(250)).await;

    // 1) STARTDT 前发 GI：只回 S 确认，不得回 ACT_CON/数据/ACT_TERM
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(&gi_frame(0, 0, 1)).await.unwrap();
        let frames = read_frames(&mut s, 700).await;
        eprintln!("[probe] before STARTDT, GI -> {:?}", describe(&frames));
        assert_only_s(&frames, "GI before STARTDT");
        s.shutdown().await.ok();
    }
    // 2) STARTDT → STOPDT → GI：仍只回 S 确认（不得半截 ACT_CON）
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(&[0x68, 0x04, 0x07, 0, 0, 0]).await.unwrap();
        let f1 = read_frames(&mut s, 500).await;
        assert!(f1.iter().any(|f| f.len() >= 6 && f[2] == 0x0B), "STARTDT CON missing: {:?}", describe(&f1));
        assert!(f1.iter().any(|f| f.len() >= 7 && f[2] & 0x01 == 0 && f[6] == 70), "M_EI_NA_1 missing: {:?}", describe(&f1));
        s.write_all(&[0x68, 0x04, 0x13, 0, 0, 0]).await.unwrap();
        let f2 = read_frames(&mut s, 500).await;
        assert!(f2.iter().any(|f| f.len() >= 6 && f[2] == 0x23), "STOPDT CON missing: {:?}", describe(&f2));
        sleep(Duration::from_millis(150)).await;
        s.write_all(&gi_frame(0, 0, 1)).await.unwrap();
        let f3 = read_frames(&mut s, 700).await;
        eprintln!("[probe] after STOPDT, GI -> {:?}", describe(&f3));
        assert_only_s(&f3, "GI after STOPDT");
        s.shutdown().await.ok();
    }
    // 3) STARTDT 前对时：只回 S 确认，不得执行/回 COT=7
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut cs = vec![0x68, 0x00, 0x00, 0x00, 0x00, 0x00, 103, 1, 6, 0, 1, 0, 0, 0, 0];
        cs.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        cs[1] = (cs.len() - 2) as u8;
        s.write_all(&cs).await.unwrap();
        let frames = read_frames(&mut s, 600).await;
        eprintln!("[probe] before STARTDT, clock sync -> {:?}", describe(&frames));
        assert_only_s(&frames, "clock sync before STARTDT");
        s.shutdown().await.ok();
    }
    // 4) STARTDT 后：未知 CA 的 GI/CI/对时/控制统一 COT=46N；未知 IOA 控制 COT=47N。
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(&[0x68, 0x04, 0x07, 0, 0, 0]).await.unwrap();
        let _ = read_frames(&mut s, 500).await;
        // GI CA=99 (NS=0)
        s.write_all(&gi_frame(0, 0, 99)).await.unwrap();
        let f = read_frames(&mut s, 700).await;
        eprintln!("[probe] GI CA=99 -> {:?}", describe(&f));
        assert_i_cot(&f, 100, 46, true, "GI unknown CA");
        // CI CA=99 (type 101, QCC=5; NS=1)
        s.write_all(&[0x68, 0x0E, 0x02, 0, 0, 0, 101, 1, 6, 0, 99, 0, 0, 0, 0, 5]).await.unwrap();
        let f = read_frames(&mut s, 700).await;
        eprintln!("[probe] CI CA=99 -> {:?}", describe(&f));
        assert_i_cot(&f, 101, 46, true, "CI unknown CA");
        // 对时 CA=99 (type 103; NS=2)
        let mut cs = vec![0x68, 0x00, 0x04, 0, 0, 0, 103, 1, 6, 0, 99, 0, 0, 0, 0];
        cs.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0]);
        cs[1] = (cs.len() - 2) as u8;
        s.write_all(&cs).await.unwrap();
        let f = read_frames(&mut s, 700).await;
        eprintln!("[probe] clock sync CA=99 -> {:?}", describe(&f));
        assert_i_cot(&f, 103, 46, true, "clock sync unknown CA");
        // C_SC_NA_1 CA=99 (NS=3)
        s.write_all(&[0x68, 0x0E, 0x06, 0, 0, 0, 45, 1, 6, 0, 99, 0, 1, 0, 0, 1]).await.unwrap();
        let f = read_frames(&mut s, 700).await;
        eprintln!("[probe] C_SC CA=99 -> {:?}", describe(&f));
        assert_i_cot(&f, 45, 46, true, "C_SC unknown CA");
        // C_SC_NA_1 CA=1 IOA=9999 (NS=4)
        s.write_all(&[0x68, 0x0E, 0x08, 0, 0, 0, 45, 1, 6, 0, 1, 0, 0x0F, 0x27, 0x00, 1]).await.unwrap();
        let f = read_frames(&mut s, 700).await;
        eprintln!("[probe] C_SC CA=1 IOA=9999 -> {:?}", describe(&f));
        assert_i_cot(&f, 45, 47, true, "C_SC unknown IOA");
        s.shutdown().await.ok();
    }
    slave.stop().await.ok();
}

//! 审计用：与独立参考实现 lib60870-C 的真实互通测试（默认 ignore，需先构建 lib60870）。
//! 运行：LIB60870_BIN_DIR=/tmp/audit/lib60870/lib60870-C/build/examples \
//!       cargo test -p iec104sim-core --test audit_interop_lib60870 -- --ignored --nocapture
//! 2026-12-16 全盘审计新增。

use iec104sim_core::master::{MasterConfig, MasterConnection};
use iec104sim_core::slave::{SlaveServer, SlaveTransportConfig, Station};
use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin_dir() -> PathBuf {
    PathBuf::from(std::env::var("LIB60870_BIN_DIR").unwrap_or_else(|_| {
        "/tmp/audit/lib60870/lib60870-C/build/examples".to_string()
    }))
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_readable(port: u16, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// 方向 A：本仓库从站 SlaveServer ← lib60870 simple_client（参考主站，CA=1，标准 GI）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires lib60870 binaries (LIB60870_BIN_DIR)"]
async fn our_slave_interoperates_with_lib60870_client() {
    let port = free_port();
    let mut slave = SlaveServer::new(SlaveTransportConfig {
        bind_address: "127.0.0.1".into(),
        port,
        ..Default::default()
    });
    slave.add_station(Station::with_default_points(1, "lib60870-interop", 4)).await.unwrap();
    slave.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let bin = bin_dir().join("cs104_client/simple_client");
    let mut child = Command::new(&bin)
        .args(["127.0.0.1", &port.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lib60870 simple_client");
    // 给客户端 ~12s 完成（2s STARTDT + 5s GI + 收尾）
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        out.push_str(&s);
    }
    let _ = child.wait();
    eprintln!("--- lib60870 simple_client output ---\n{out}\n--- end ---");
    assert!(out.contains("Connection established"), "lib60870 client failed to connect: {out}");
    assert!(out.contains("Received STARTDT_CON"), "lib60870 client did not receive STARTDT_CON: {out}");
    assert!(out.contains("RECVD ASDU type:"), "no ASDU received by lib60870 client from our slave: {out}");
    // 标准 GI 应至少带回单点/双点/测量值等过程量
    assert!(out.contains("M_SP_NA_1") || out.contains("M_ME_"), "GI data missing in output: {out}");
    slave.stop().await.ok();
}

/// 方向 B：本仓库主站 MasterConnection → lib60870 simple_server（参考从站，监听 2404，CA=1）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires lib60870 binaries and free TCP port 2404"]
async fn our_master_interoperates_with_lib60870_server() {
    let bin = bin_dir().join("cs104_server/cs104_server");
    let child = Command::new(&bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lib60870 cs104_server");
    let _guard = ChildGuard(child);
    assert!(wait_readable(2404, 3000), "lib60870 server not listening on 2404");

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".into(),
        port: 2404,
        common_address: 1,
        ..Default::default()
    });
    master.connect().await.expect("connect to lib60870 server");
    // 等 M_EI_NA_1/STARTDT 完成
    tokio::time::sleep(Duration::from_millis(600)).await;
    master.send_interrogation(1).await.expect("send GI to lib60870 server");
    // 等参考从站分帧上送
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut got_any = false;
    while Instant::now() < deadline {
        let data = master.received_data.read().await;
        if data.ca_map(1).map(|m| !m.is_empty()).unwrap_or(false) {
            got_any = true;
            break;
        }
        drop(data);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(got_any, "master did not store any data from lib60870 server after GI (STARTDT/M_EI/GI interop issue)");
    master.disconnect().await.ok();
}

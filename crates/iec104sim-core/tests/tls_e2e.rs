// 本文件的验证依赖 tcpdump/tshark 抓包与 SIGTERM(libc::kill),均为 unix 工具链;
// Windows 上没有等价物,整个测试二进制在 Windows 编译为空。
#![cfg(unix)]

use iec104sim_core::data_point::DataPointValue;
use iec104sim_core::master::{MasterConfig, MasterConnection, TlsConfig};
use iec104sim_core::slave::{
    ProtocolTimingConfig, RemoteOperationConfig, SlaveServer, SlaveTlsConfig, SlaveTransportConfig, Station,
};
use iec104sim_core::types::AsduTypeId;
use std::process::Command;
use tokio::time::{sleep, Duration};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

// =========================================================================
// Tool availability check
// =========================================================================

fn check_tools_available() -> bool {
    let tcpdump_ok = Command::new("tcpdump").arg("--version").output().is_ok();
    let tshark_ok = Command::new("tshark").arg("--version").output().is_ok();
    if !tcpdump_ok {
        eprintln!("SKIP: tcpdump not found in PATH");
    }
    if !tshark_ok {
        eprintln!("SKIP: tshark not found in PATH. Install with: brew install wireshark");
    }
    tcpdump_ok && tshark_ok
}

// =========================================================================
// Module: cert_gen — Dynamic certificate generation with rcgen
// =========================================================================

mod common;
use common::cert_gen;

// =========================================================================
// Verification test: cert generation
// =========================================================================

#[test]
fn test_cert_generation() {
    let certs = cert_gen::generate();
    assert!(certs.ca_cert_pem.contains("BEGIN CERTIFICATE"));
    assert!(certs.server_cert_pem.contains("BEGIN CERTIFICATE"));
    assert!(certs.server_key_pem.contains("BEGIN PRIVATE KEY"));
    assert!(certs.client_cert_pem.contains("BEGIN CERTIFICATE"));
    assert!(certs.client_key_pem.contains("BEGIN PRIVATE KEY"));

    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());
    assert!(paths.ca_cert.exists());
    assert!(paths.server_cert.exists());
    assert!(paths.server_key.exists());
    assert!(paths.server_pkcs12.exists());
    assert!(paths.client_cert.exists());
    assert!(paths.client_key.exists());
    assert!(paths.client_pkcs12.exists());
}

// =========================================================================
// Module: capture — Packet capture with tcpdump + analysis with tshark
// =========================================================================

mod capture {
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};

    pub struct PacketCapture {
        child: Child,
        pub pcap_path: PathBuf,
    }

    /// Start tcpdump capturing on loopback for the given port.
    pub fn start(test_name: &str, port: u16) -> Result<PacketCapture, String> {
        let pcap_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pcap");
        std::fs::create_dir_all(&pcap_dir).map_err(|e| format!("create pcap dir: {}", e))?;

        let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S");
        let pcap_path = pcap_dir.join(format!("{}_{}.pcap", test_name, timestamp));

        // 环回网卡名: macOS 是 lo0, Linux 是 lo(旧代码写死 lo0 → Linux 上抓不到包,
        // 表现为 "No ClientHello found in pcap")。
        let loopback = if cfg!(target_os = "macos") { "lo0" } else { "lo" };
        let child = Command::new("tcpdump")
            .args([
                "-i", loopback,
                "-w", pcap_path.to_str().unwrap(),
                "-s", "0",
                &format!("port {}", port),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn tcpdump: {} (need BPF permissions — try: brew install --cask wireshark)", e))?;

        Ok(PacketCapture { child, pcap_path })
    }

    impl PacketCapture {
        /// Stop capturing. Sends SIGTERM and waits for tcpdump to flush.
        pub fn stop(&mut self) -> Result<(), String> {
            unsafe {
                libc::kill(self.child.id() as i32, libc::SIGTERM);
            }
            self.child.wait().map_err(|e| format!("wait tcpdump: {}", e))?;
            std::thread::sleep(std::time::Duration::from_millis(200));
            Ok(())
        }
    }

    /// Assert that the pcap contains a valid TLS session:
    /// 1. TLS handshake present (ClientHello + ServerHello)
    /// 2. No plaintext IEC 104 frames visible
    /// 3. Encrypted application data present
    pub fn assert_tls_encrypted(pcap_path: &Path, port: u16) {
        let pcap = pcap_path.to_str().unwrap();

        // 1. Check TLS handshake exists
        let output = Command::new("tshark")
            .args(["-r", pcap, "-Y", "tls.handshake", "-T", "fields", "-e", "tls.handshake.type"])
            .output()
            .expect("failed to run tshark");
        let handshake_types = String::from_utf8_lossy(&output.stdout);
        assert!(
            handshake_types.contains("1"),
            "No ClientHello found in pcap: {}\ntshark output: {}",
            pcap, handshake_types
        );
        assert!(
            handshake_types.contains("2"),
            "No ServerHello found in pcap: {}\ntshark output: {}",
            pcap, handshake_types
        );

        // 2. Check no plaintext IEC 104 is visible
        let output = Command::new("tshark")
            .args(["-r", pcap, "-Y", "iec60870_104", "-T", "fields", "-e", "frame.number"])
            .output()
            .expect("failed to run tshark");
        let iec104_frames = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert!(
            iec104_frames.is_empty(),
            "Plaintext IEC 104 frames leaked through TLS! pcap: {}\nFrame numbers: {}",
            pcap, iec104_frames
        );

        // 3. Check encrypted application data exists
        let output = Command::new("tshark")
            .args([
                "-r", pcap,
                "-Y", &format!("tls.record.content_type == 23 && tcp.port == {}", port),
                "-T", "fields", "-e", "frame.number",
            ])
            .output()
            .expect("failed to run tshark");
        let app_data = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert!(
            !app_data.is_empty(),
            "No encrypted application data found in pcap: {}",
            pcap
        );

        eprintln!("  TLS assertions passed. pcap: {}", pcap);
    }
}

// =========================================================================
// Test: One-way TLS handshake (server auth only)
// =========================================================================
// multi_thread flavor needed: master.connect() does blocking TLS I/O inside
// the async context; without extra threads the slave's async accept() loop
// would be starved and the handshake would time out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要抓包权限(tcpdump 抓环回, 需 root/CAP_NET_RAW); 已验证: sudo 下 --ignored 全绿"]
async fn test_tls_handshake_one_way() {
    if !check_tools_available() { return; }

    let port = free_port();
    let certs = cert_gen::generate();
    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());

    // Start slave with TLS enabled, no client cert required.
    // Use PKCS#12 for identity — native-tls on macOS cannot import ECDSA keys
    // via from_pkcs8 (Security framework limitation).
    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        tls: SlaveTlsConfig {
            enabled: true,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
            require_client_cert: false,
            pkcs12_file: paths.server_pkcs12.to_str().unwrap().to_string(),
            pkcs12_password: cert_gen::PKCS12_PASS.to_string(),
        },
    ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave.add_station(Station::with_default_points(1, "TLS Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    // Start packet capture
    let mut cap = capture::start("tls_handshake_one_way", port)
        .expect("failed to start capture");
    sleep(Duration::from_millis(500)).await;

    // Connect master with TLS, trusting our CA
    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: String::new(),
            key_file: String::new(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    let connect_result = master.connect().await;
    assert!(connect_result.is_ok(), "TLS connection should succeed: {:?}", connect_result.err());
    sleep(Duration::from_millis(500)).await;

    // Disconnect and stop capture
    master.disconnect().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    slave.stop().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    cap.stop().expect("failed to stop capture");

    // Protocol assertions
    capture::assert_tls_encrypted(&cap.pcap_path, port);
}

// =========================================================================
// Test: Mutual TLS handshake (server + client auth)
// =========================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_tls_handshake_mtls() {
    // 双向 TLS(IEC 62351-3): 从站 require_client_cert=true 走 rustls 校验客户端证书。
    // 1) 带客户端证书的主站 → 握手成功; 2) 不带客户端证书的主站 → 被拒绝。
    let port = free_port();
    let certs = cert_gen::generate();
    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        tls: SlaveTlsConfig {
            enabled: true,
            cert_file: paths.server_cert.to_str().unwrap().to_string(),
            key_file: paths.server_key.to_str().unwrap().to_string(),
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            require_client_cert: true,
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
        },
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave.add_station(Station::with_default_points(1, "mTLS Test", 2)).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    // 1) 带客户端证书(PEM 身份)的主站:握手成功
    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: paths.client_cert.to_str().unwrap().to_string(),
            key_file: paths.client_key.to_str().unwrap().to_string(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    });
    let r = master.connect().await;
    assert!(r.is_ok(), "带客户端证书的 mTLS 连接应成功: {:?}", r.err());
    sleep(Duration::from_millis(300)).await;
    master.disconnect().await.unwrap();

    // 2) 不带客户端证书的主站:必须被拒绝(握手失败)
    let mut bad = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: String::new(),
            key_file: String::new(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    });
    let bad_r = bad.connect().await;
    // TLS 1.3 下客户端握手可能先"成功", 服务端的拒绝(证书校验失败)alert 稍后才到;
    // 所以判定"被拒"允许三种表现: connect 直接失败 / 状态掉出 Connected / 总召收不到数据。
    let mut rejected = bad_r.is_err();
    if !rejected {
        sleep(Duration::from_millis(600)).await;
        rejected = !matches!(bad.state(), iec104sim_core::master::MasterState::Connected);
    }
    if !rejected {
        let _ = bad.send_interrogation(1).await;
        sleep(Duration::from_millis(800)).await;
        let data = bad.received_data.read().await;
        rejected = data.ca_map(1).map(|m| m.len() == 0).unwrap_or(true);
    }
    assert!(rejected, "无客户端证书的主站必须被拒绝");
    let _ = bad.disconnect().await;

    let _ = slave.stop().await;
}

// =========================================================================
// Helper: Run GI + spontaneous + control protocol checks
// =========================================================================

async fn run_protocol_checks(slave: &SlaveServer, master: &MasterConnection) {
    // --- 1. General Interrogation ---
    master.send_interrogation(1).await.unwrap();
    sleep(Duration::from_millis(1000)).await;

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after GI");
        assert!(map.get(100, AsduTypeId::MSpNa1).is_some(), "IOA=100 (SP) should exist after GI");
        assert!(map.get(200, AsduTypeId::MMeNc1).is_some(), "IOA=200 (Float) should exist after GI");
    }

    // --- 2. Spontaneous (Change-of-State) ---
    {
        let mut stations = slave.stations.write().await;
        let st = stations.get_mut(&1).unwrap();
        let point = st.data_points.get_mut(100, AsduTypeId::MSpNa1).unwrap();
        point.value = DataPointValue::SinglePoint { value: true };
    }
    slave.queue_spontaneous(1, &[(100, AsduTypeId::MSpNa1)]).await;
    sleep(Duration::from_millis(1000)).await;

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after spontaneous");
        let point = map.get(100, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: true },
            "Master should receive spontaneous update: SP=true");
    }

    // --- 3. Control Command (single point) — QU=0, COT=6 (activation) ---
    master.send_single_command(100, false, false, 1, 0, 6).await.unwrap();
    sleep(Duration::from_millis(1000)).await;

    {
        let stations = slave.stations.read().await;
        let point = stations.get(&1).unwrap().data_points.get(100, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: false },
            "Slave data point should be updated by control command");
    }

    {
        let data = master.received_data.read().await;
        let map = data.ca_map(1).expect("CA=1 map should exist after writeback");
        let point = map.get(100, AsduTypeId::MSpNa1).unwrap();
        assert_eq!(point.value, DataPointValue::SinglePoint { value: false },
            "Master should see control writeback via COT=3");
    }
}

// =========================================================================
// Test: Full IEC 104 protocol over one-way TLS
// =========================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要抓包权限(tcpdump 抓环回, 需 root/CAP_NET_RAW); 已验证: sudo 下 --ignored 全绿"]
async fn test_tls_full_protocol() {
    if !check_tools_available() { return; }

    let port = free_port();
    let certs = cert_gen::generate();
    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        tls: SlaveTlsConfig {
            enabled: true,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
            require_client_cert: false,
            pkcs12_file: paths.server_pkcs12.to_str().unwrap().to_string(),
            pkcs12_password: cert_gen::PKCS12_PASS.to_string(),
        },
    ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    let mut station = Station::new(1, "TLS Protocol Test");
    station.batch_add_points(100, 1, AsduTypeId::MSpNa1, "SP").unwrap();
    station.batch_add_points(200, 1, AsduTypeId::MMeNc1, "FL").unwrap();
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let mut cap = capture::start("tls_full_protocol", port)
        .expect("failed to start capture");
    sleep(Duration::from_millis(500)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: String::new(),
            key_file: String::new(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    run_protocol_checks(&slave, &master).await;

    master.disconnect().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    slave.stop().await.unwrap();
    sleep(Duration::from_millis(300)).await;
    cap.stop().expect("failed to stop capture");

    capture::assert_tls_encrypted(&cap.pcap_path, port);
}

// =========================================================================
// Test: Full IEC 104 protocol over mutual TLS
// =========================================================================
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_tls_mtls_full_protocol() {
    // 双向 TLS 下的完整 104 流程(GI + 变位 + 遥控)。
    let port = free_port();
    let certs = cert_gen::generate();
    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        tls: SlaveTlsConfig {
            enabled: true,
            cert_file: paths.server_cert.to_str().unwrap().to_string(),
            key_file: paths.server_key.to_str().unwrap().to_string(),
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            require_client_cert: true,
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
        },
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    let mut station = Station::new(1, "mTLS Protocol Test");
    station.batch_add_points(100, 1, AsduTypeId::MSpNa1, "SP").unwrap();
    station.batch_add_points(200, 1, AsduTypeId::MMeNc1, "FL").unwrap();
    slave.add_station(station).await.unwrap();
    slave
        .set_remote_ops(RemoteOperationConfig {
            auto_map_commands: true,
            ..Default::default()
        })
        .await;
    slave.start().await.unwrap();
    sleep(Duration::from_millis(400)).await;

    let mut master = MasterConnection::new(MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: paths.client_cert.to_str().unwrap().to_string(),
            key_file: paths.client_key.to_str().unwrap().to_string(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    });
    master.connect().await.unwrap();
    sleep(Duration::from_millis(500)).await;

    run_protocol_checks(&slave, &master).await;

    master.disconnect().await.unwrap();
    let _ = slave.stop().await;
}

// =========================================================================
// Test: TLS 从站正确处理主站 S 帧 (P1-1 回归)
// =========================================================================
// 背景: TLS 从站分派路径原先只有 U 帧/I 帧分支,S 帧(ctrl1&0x03==0x01)被静默
// 丢弃 → 主站只回 S 帧确认时从站 ack_ssn 永不前进,k 窗口在 TLS 上失效
// (wait_window 只能靠 1s 强制放行兜底,每次批量上送都白等 1 秒)。
// 复现路径选 spontaneous 上送(TLS 的 GI 走 send_gi_response_blocking 整批直发,
// 不经 wait_window,故不受影响):从站 k=2,发 250 个逐点帧(SP 段超 253B
// 上限,自动打包回退逐点)后 in_flight=250 ≥ k,第二批必须等主站 S 帧把
// ack_ssn 推进到 500(N(R)=250,移位形式)才能立即放行。
// 修复后 ack_ssn 应迅速爬升到 500;修复前永远停在 0。
// 本测试不需要 tcpdump/tshark(区别于同文件其他抓包用例)。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tls_sframe_ack_opens_k_window() {
    let port = free_port();
    let certs = cert_gen::generate();
    let tmp = tempfile::tempdir().unwrap();
    let paths = cert_gen::write_to_dir(&certs, tmp.path());

    let transport = SlaveTransportConfig {
        bind_address: "127.0.0.1".to_string(),
        port,
        tls: SlaveTlsConfig {
            enabled: true,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
            require_client_cert: false,
            pkcs12_file: paths.server_pkcs12.to_str().unwrap().to_string(),
            pkcs12_password: cert_gen::PKCS12_PASS.to_string(),
        },
        ..Default::default()
    };
    let mut slave = SlaveServer::new(transport);
    slave
        .set_protocol_timing(ProtocolTimingConfig {
            t0: 30, t1: 2, t2: 1, t3: 3, k: 2, w: 1,
        })
        .await;
    let mut station = Station::new(1, "TLS SFrame");
    station.batch_add_points(100, 500, AsduTypeId::MSpNa1, "SP").unwrap();
    slave.add_station(station).await.unwrap();
    slave.start().await.unwrap();
    sleep(Duration::from_millis(300)).await;

    let config = MasterConfig {
        target_address: "127.0.0.1".to_string(),
        port,
        common_address: 1,
        t1: 2,
        t2: 1,
        t3: 3,
        k: 12,
        w: 8,
        tls: TlsConfig {
            enabled: true,
            ca_file: paths.ca_cert.to_str().unwrap().to_string(),
            cert_file: String::new(),
            key_file: String::new(),
            pkcs12_file: String::new(),
            pkcs12_password: String::new(),
            accept_invalid_certs: false,
            accept_invalid_hostnames: false,
            version: iec104sim_core::master::TlsVersionPolicy::default(),
        },
        ..Default::default()
    };
    let mut master = MasterConnection::new(config);
    master.connect().await.expect("TLS 连接应成功");
    sleep(Duration::from_millis(300)).await;

    // 250 点(COT=3 变位上送)→ 250 个逐点帧,in_flight=250 ≥ k=2。
    let first: Vec<(u32, AsduTypeId)> = (100..350).map(|ioa| (ioa, AsduTypeId::MSpNa1)).collect();
    slave.queue_spontaneous(1, &first).await;

    // 主站 w=8 收到 8 帧即强制回 S 帧;修复后从站 ack_ssn 应爬升到 500。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut ack_ssn = 0u16;
    loop {
        ack_ssn = slave.peer_ack_ssn().await.unwrap_or(0);
        if ack_ssn >= 500 || tokio::time::Instant::now() >= deadline {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    // 250 自发帧(+STARTDT 后 M_EI)全部被主站 S 帧确认 → ack_ssn ≥ 500(移位形式)。
    assert!(
        ack_ssn >= 500,
        "TLS 从站未处理主站 S 帧确认:ack_ssn 停在 {} (期望 ≥500),k 窗口失效",
        ack_ssn
    );

    // ack_ssn 推进后 k 窗口打开,第二批 250 点无需等待即发出,且全部送达。
    let second: Vec<(u32, AsduTypeId)> = (350..600).map(|ioa| (ioa, AsduTypeId::MSpNa1)).collect();
    slave.queue_spontaneous(1, &second).await;

    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut seen = 0usize;
    loop {
        {
            let data = master.received_data.read().await;
            seen = data.ca_map(1).map(|m| m.len()).unwrap_or(0);
        }
        if seen >= 500 || tokio::time::Instant::now() >= deadline2 {
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        seen, 500,
        "TLS 下 spontaneous 应送达全部 500 点(仅收到 {} 点)",
        seen
    );

    master.disconnect().await.unwrap();
    slave.stop().await.unwrap();
}

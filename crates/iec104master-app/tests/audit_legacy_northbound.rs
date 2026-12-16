//! 2026-12 审计回归:北向 MQTT / Influx 的背压、死锁、落盘去重与热更新边界。
//!
//! 对应用例(见 /tmp/audit/legacy-protocols.md):
//! - MQTT 突发 > requests channel 容量(512)时旧实现 publish().await 永久阻塞;
//! - MQTT 连接期间热改 host 不生效(旧实现只在断线后才读新配置);
//! - MQTT QoS1 落盘补发在 publish 入队时即推进游标 → 断线丢 PUBACK 时丢数据;
//! - Influx 队列满时旧实现直接丢(dropped_lines)而不是落盘(与 G3/KNOWN 描述不符);
//! - Influx 停用时旧实现清空内存批(buf)且不计数(静默丢已采数据)。

use iec104master_app_lib::influx_spool::LineSpool;
use iec104master_app_lib::scada_influx::{InfluxConfig, InfluxSink, StorageBackend};
use iec104master_app_lib::scada_mqtt::{MqttConfig, MqttSink};
use iec104master_app_lib::scada_runtime::EngineeredPoint;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn sample_point(point_id: i32) -> EngineeredPoint {
    EngineeredPoint {
        point_id,
        name: "有功功率".into(),
        category: "YC".into(),
        asdu_type_id: 13,
        value: "50".into(),
        value_num: 50.0,
        raw: "100.000".into(),
        unit: "MW".into(),
        quality: "OK".into(),
        quality_bad: false,
        timestamp: None,
        link_id: "L1".into(),
        protocol: "iec104".into(),
        transient: None,
        counter_carry: None,
        counter_sequence: None,
        counter_adjusted: None,
    }
}

fn tmp_spool(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("audit_northbound_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn mqtt_cfg(port: u16, enabled: bool, qos: u8) -> MqttConfig {
    MqttConfig {
        enabled,
        host: "127.0.0.1".into(),
        port,
        username: String::new(),
        password: String::new(),
        client_id: format!("audit-client-{}", port),
        topic_prefix: "scada".into(),
        keep_alive_s: 5,
        qos,
    }
}

// ---------------------------------------------------------------------------
// 最小 MQTT 3.1.1 broker mock
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct BrokerOpts {
    ack: bool,
    /// 仅第 0 个连接: 收到第 n 条 PUBLISH 后不 PUBACK 直接关连接(模拟断线丢确认)。
    fail_first_conn_after: Option<usize>,
}

struct TestBroker {
    port: u16,
    delivered: Arc<Mutex<Vec<Vec<u8>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl TestBroker {
    async fn start(opts: BrokerOpts) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let conns = Arc::new(AtomicUsize::new(0));
        let d = delivered.clone();
        let c = conns.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let idx = c.fetch_add(1, Ordering::SeqCst);
                let d = d.clone();
                let opts = opts.clone();
                tokio::spawn(async move { broker_conn(stream, idx, opts, d).await });
            }
        });
        Self { port, delivered, task }
    }

    fn payloads(&self) -> Vec<Vec<u8>> {
        self.delivered.lock().unwrap().clone()
    }

    fn unique_ids(&self) -> HashSet<i64> {
        let mut ids = HashSet::new();
        for payload in self.payloads() {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) {
                if let Some(id) = v["pointId"].as_i64() {
                    ids.insert(id);
                }
            }
        }
        ids
    }
}

impl Drop for TestBroker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn broker_conn(
    mut s: TcpStream,
    conn_idx: usize,
    opts: BrokerOpts,
    delivered: Arc<Mutex<Vec<Vec<u8>>>>,
) {
    let mut publish_count = 0usize;
    loop {
        let mut first = [0u8; 1];
        if s.read_exact(&mut first).await.is_err() {
            return;
        }
        let first = first[0];
        let mut rem = 0usize;
        let mut mult = 1usize;
        loop {
            let mut b = [0u8; 1];
            if s.read_exact(&mut b).await.is_err() {
                return;
            }
            rem += (b[0] & 0x7F) as usize * mult;
            mult *= 128;
            if b[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0u8; rem];
        if s.read_exact(&mut body).await.is_err() {
            return;
        }
        match first >> 4 {
            1 => {
                // CONNECT → CONNACK
                if s.write_all(&[0x20, 0x02, 0x00, 0x00]).await.is_err() {
                    return;
                }
            }
            3 => {
                // PUBLISH
                let qos = (first >> 1) & 0x03;
                let tl = u16::from_be_bytes([body[0], body[1]]) as usize;
                let pkid_at = 2 + tl;
                let payload_at = pkid_at + if qos > 0 { 2 } else { 0 };
                let payload = body[payload_at..].to_vec();
                delivered.lock().unwrap().push(payload);
                publish_count += 1;
                if conn_idx == 0 {
                    if let Some(n) = opts.fail_first_conn_after {
                        if publish_count >= n {
                            return; // 不回 PUBACK 直接断链
                        }
                    }
                }
                if opts.ack && qos == 1 {
                    let id = [body[pkid_at], body[pkid_at + 1]];
                    if s.write_all(&[0x40, 0x02, id[0], id[1]]).await.is_err() {
                        return;
                    }
                } else if opts.ack && qos == 2 {
                    let id = [body[pkid_at], body[pkid_at + 1]];
                    if s.write_all(&[0x50, 0x02, id[0], id[1]]).await.is_err() {
                        return;
                    }
                }
            }
            6 => {
                // PUBREL → PUBCOMP
                let id = [body[0], body[1]];
                let _ = s.write_all(&[0x70, 0x02, id[0], id[1]]).await;
            }
            12 => {
                let _ = s.write_all(&[0xD0, 0x00]).await;
            }
            14 => return,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// MQTT 用例
// ---------------------------------------------------------------------------

/// 突发 1500 条(> requests channel 512):旧实现会在一个分支里 publish().await
/// 排空队列,事件循环得不到 poll,channel 满后永久阻塞;sink 线程挂死、broker 只收到 ~512 条。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_burst_over_request_channel_does_not_deadlock() {
    let broker = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: None }).await;
    let dir = tmp_spool("burst");
    let sink = MqttSink::new_with_spool_dir(mqtt_cfg(broker.port, true, 1), dir.clone());
    for i in 0..1500 {
        let mut p = sample_point(i + 1);
        p.point_id = i + 1;
        sink.push_point("RTU001", &p);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let ids = broker.unique_ids();
        let st = sink.stats();
        if ids.len() == 1500 && st.spool_pending == 0 {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "1500 条突发发布未在 15s 内完成(旧实现 >512 条即死锁): 已投递唯一 {} 条, broker 收到 {} 条, stats={:?}",
                ids.len(),
                broker.payloads().len(),
                st
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let st = sink.stats();
    assert_eq!(st.dropped, 0, "不应丢消息: {st:?}");
    assert!(st.ok_publishes >= 1500, "ok_publishes 应 ≥1500: {st:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 连接期间热改 broker host:旧实现只在断线后才读新配置 → 仍往旧 broker 发。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_hot_config_change_reconnects_to_new_broker() {
    let broker_a = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: None }).await;
    let broker_b = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: None }).await;
    let dir = tmp_spool("hotcfg");
    let sink = MqttSink::new_with_spool_dir(mqtt_cfg(broker_a.port, true, 1), dir.clone());
    sink.push_point("RTU001", &sample_point(1));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if broker_a.unique_ids().contains(&1) {
            break;
        }
        assert!(Instant::now() < deadline, "初始连接应把 point 1 发到 broker A");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // 热改到 broker B(保持 enabled)。
    sink.update_config(mqtt_cfg(broker_b.port, true, 1));
    sink.push_point("RTU001", &sample_point(2));
    sink.push_point("RTU001", &sample_point(3));
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ids = broker_b.unique_ids();
        if ids.contains(&2) && ids.contains(&3) {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "热更新 host 后未重连到 broker B: B 收到 {:?}, A 收到 {:?}, stats={:?}",
                broker_b.unique_ids(),
                broker_a.unique_ids(),
                sink.stats()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// QoS1 落盘补发: 首次连接收到第 1 条 PUBLISH 后不回 PUBACK 直接断链。
/// 落盘游标必须等 PUBACK 才推进 → 重连后 3 条都应补发(at-least-once);
/// 旧实现在 publish 入队时即推进游标 → 首次断链后 3 条全部丢失。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_spool_replay_waits_for_puback_before_advancing_cursor() {
    let dir = tmp_spool("atleastonce");
    {
        let sp = LineSpool::new(dir.clone(), 4 * 1024 * 1024, 64 * 1024 * 1024);
        sp.append(&[
            r#"{"t":"audit/1","p":"m1"}"#.to_string(),
            r#"{"t":"audit/1","p":"m2"}"#.to_string(),
            r#"{"t":"audit/1","p":"m3"}"#.to_string(),
        ])
        .unwrap();
    }
    let broker = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: Some(1) }).await;
    let sink = MqttSink::new_with_spool_dir(mqtt_cfg(broker.port, true, 1), dir.clone());
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let unique: HashSet<String> = broker
            .payloads()
            .into_iter()
            .map(|p| String::from_utf8_lossy(&p).to_string())
            .collect();
        let st = sink.stats();
        if unique.len() == 3 && st.spool_pending == 0 {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "断线丢 PUBACK 后未重放全部 3 条: 已收到 {:?}, stats={:?}",
                unique,
                st
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let st = sink.stats();
    assert!(st.err_connections >= 1, "应发生一次断连: {st:?}");
    assert!(st.replayed >= 3, "3 条都应经落盘补发: {st:?}");
    assert_eq!(st.dropped, 0, "不应丢消息: {st:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 顺序(并发审计 R1): 盘上 300 行旧消息 + 内存队列 100 条新消息, 逐条 PUBACK(QoS1)。
/// 必须严格"旧→新": 盘上未发完/未确认期间不得抢先发布内存新消息。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_spool_old_messages_precede_memory_new_messages() {
    let dir = tmp_spool("mqtt_order");
    {
        let sp = LineSpool::new(dir.clone(), 4 * 1024 * 1024, 64 * 1024 * 1024);
        let old: Vec<String> = (0..300)
            .map(|i| format!(r#"{{"t":"audit/old","p":"old-{i:03}"}}"#))
            .collect();
        sp.append(&old).unwrap();
    }
    let broker = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: None }).await;
    let sink = MqttSink::new_with_spool_dir(mqtt_cfg(broker.port, true, 1), dir.clone());
    for i in 0..100 {
        let p = sample_point(1000 + i);
        sink.push_point("RTU001", &p);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if broker.payloads().len() >= 400 {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "盘上 300 + 内存 100 条未在 15s 内发完: got {} 条, stats={:?}",
                broker.payloads().len(),
                sink.stats()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let payloads = broker.payloads();
    assert_eq!(payloads.len(), 400, "应恰好收到 400 条(300 旧 + 100 新), 实际 {}", payloads.len());
    for i in 0..300 {
        let got = String::from_utf8_lossy(&payloads[i]).to_string();
        assert_eq!(
            got,
            format!("old-{i:03}"),
            "第 {i} 条应为盘上旧消息 old-{i:03};旧的未发完/未确认前不得先发新消息(实际 {got})"
        );
    }
    for i in 0..100 {
        let v: serde_json::Value = serde_json::from_slice(&payloads[300 + i]).expect("新消息应为 JSON");
        let pid = v["pointId"].as_i64().unwrap();
        assert_eq!(
            pid,
            1000 + i as i64,
            "第 {} 条应为内存新消息 pointId={}; 实际 {pid}(旧→新顺序被破坏)",
            300 + i,
            1000 + i
        );
    }
    let st = sink.stats();
    assert_eq!(st.spool_pending, 0, "补发完盘上应清空: {st:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 非法主题毒丸: station_id 含 MQTT 通配符 '#' → 主题 scada/ST#1/1 非法。
/// 旧实现: try_publish 报 Request 错 → 落盘 → 重放又报错 → RunEnd::Error 重连死循环,
/// 后续所有正常消息被队头毒丸卡死。修复: 非法主题直接丢弃计数(不落盘), 正常消息继续发。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_invalid_topic_is_dropped_without_poisoning_sink() {
    let broker = TestBroker::start(BrokerOpts { ack: true, fail_first_conn_after: None }).await;
    let dir = tmp_spool("poison");
    let sink = MqttSink::new_with_spool_dir(mqtt_cfg(broker.port, true, 1), dir.clone());
    // 非法主题(通配符 #)。
    sink.push_point("ST#1", &sample_point(1));
    // 后面的正常消息必须照常送达。
    sink.push_point("RTU001", &sample_point(2));
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if broker.unique_ids().contains(&2) {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "非法主题消息卡死了 MQTT sink(合法消息 pointId=2 未送达): broker={:?}, stats={:?}",
                broker.unique_ids(),
                sink.stats()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // 再补一条正常消息, 证明 sink 持续可用。
    sink.push_point("RTU001", &sample_point(3));
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if broker.unique_ids().contains(&3) {
            break;
        }
        if Instant::now() > deadline {
            panic!("后续正常消息未送达: broker={:?}, stats={:?}", broker.unique_ids(), sink.stats());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let st = sink.stats();
    assert!(st.dropped >= 1, "非法主题消息应计入 dropped: {st:?}");
    assert!(!broker.unique_ids().contains(&1));
    assert_eq!(st.spool_pending, 0, "非法主题不得留在落盘队列: {st:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Influx 用例
// ---------------------------------------------------------------------------

struct SlowBackend {
    writes: Arc<AtomicUsize>,
    ok_lines: Arc<AtomicUsize>,
    delay: Duration,
    seen: Arc<Mutex<Vec<String>>>,
}

impl StorageBackend for SlowBackend {
    fn kind(&self) -> &'static str {
        "slow"
    }
    fn write(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig, body: &str) -> Result<(), String> {
        let w = self.writes.fetch_add(1, Ordering::SeqCst);
        if w == 0 {
            std::thread::sleep(self.delay);
        }
        self.ok_lines.fetch_add(body.lines().count(), Ordering::SeqCst);
        self.seen.lock().unwrap().push(body.to_string());
        Ok(())
    }
    fn test(&self, _agent: &ureq::Agent, _cfg: &InfluxConfig) -> Result<String, String> {
        Ok("slow (OK)".into())
    }
}

fn influx_cfg(enabled: bool) -> InfluxConfig {
    InfluxConfig {
        storage_type: "influx".into(),
        enabled,
        url: "http://127.0.0.1:8086".into(),
        query_url: None,
        vm_cluster: false,
        sync_storage: false,
        database: "scada".into(),
        username: String::new(),
        password: String::new(),
        snapshot_interval_s: 0,
    }
}

/// 队列满(20000): 旧实现直接 dropped_lines++ 丢弃(与 KNOWN "满队列时落盘" 不符);
/// 修复后应落盘补发, 不丢。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn influx_full_queue_spills_to_spool_instead_of_dropping() {
    let writes = Arc::new(AtomicUsize::new(0));
    let ok_lines = Arc::new(AtomicUsize::new(0));
    let backend = Box::new(SlowBackend {
        writes: writes.clone(),
        ok_lines: ok_lines.clone(),
        delay: Duration::from_millis(1800),
        seen: Arc::new(Mutex::new(Vec::new())),
    });
    let sink = InfluxSink::new_with_backend_in(influx_cfg(true), backend, tmp_spool("full"));
    sink.push_point("RTU001", sample_point(1), 1);
    // 等第一次 flush 进入阻塞写(1s 后)。
    let deadline = Instant::now() + Duration::from_secs(5);
    while writes.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "首冲未开始");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 写入线程被后端阻塞期间灌入 25000 条(通道容量 20000) → 溢出 5000 条。
    for i in 0..25000 {
        sink.push_point("RTU001", sample_point(i + 1), 1_000 + i as i64);
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let st = sink.stats();
    assert_eq!(
        st.dropped_lines, 0,
        "队列满应落盘而不是丢弃(旧实现 dropped={}): {st:?}",
        st.dropped_lines
    );
    assert!(
        st.spooled_lines >= 5000,
        "溢出的 5000 条应落盘(spooled): {st:?}"
    );
}

/// 本地 HTTP mock Influx(1.x /write): 累计收到的行协议行数。
fn spawn_http_influx(counter: Arc<AtomicUsize>, stop_after: usize) -> (SocketAddr, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let h = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut conn) = stream else { break };
            conn.set_read_timeout(Some(Duration::from_secs(3))).ok();
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let Ok(n) = conn.read(&mut chunk) else { return };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_len = head
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let Ok(n) = conn.read(&mut chunk) else { return };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = &buf[header_end..header_end + content_len];
            let got = std::str::from_utf8(body).map(|s| s.lines().count()).unwrap_or(0);
            counter.fetch_add(got, Ordering::SeqCst);
            let _ = conn.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
            if counter.load(Ordering::SeqCst) >= stop_after {
                return;
            }
        }
    });
    (addr, h)
}

/// 顺序(并发审计 R2): 后端阻塞期间队列溢出, 恢复后写入必须保持 0,1,2,... 顺序。
/// 旧实现满队列时落盘"当前最新一条"、通道里仍是更旧数据 → 恢复后 spool 先发新、
/// 通道再发旧, 顺序反转。修复后溢出从队首切最旧一批落盘, 恢复后严格递增。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn influx_overflow_preserves_order_after_recovery() {
    let writes = Arc::new(AtomicUsize::new(0));
    let ok_lines = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let backend = Box::new(SlowBackend {
        writes: writes.clone(),
        ok_lines: ok_lines.clone(),
        delay: Duration::from_millis(1500),
        seen: seen.clone(),
    });
    let dir = tmp_spool("influx_order");
    let sink = InfluxSink::new_with_backend_in(influx_cfg(true), backend, dir.clone());
    // 第 0 条: 触发首冲并在后端阻塞 1.5s。
    sink.push_point("RTU001", sample_point(0), 1_000);
    let deadline = Instant::now() + Duration::from_secs(5);
    while writes.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "首冲未开始");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 阻塞期间灌入 25000 条(id 1..=25000) → 队列上限 20000, 溢出 6000 条(3 批)。
    for i in 1..=25000i32 {
        sink.push_point("RTU001", sample_point(i), 1_000 + i as i64);
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    {
        let st = sink.stats();
        assert_eq!(st.dropped_lines, 0, "溢出应落盘不丢: {st:?}");
        assert!(st.spooled_lines >= 5000, "应有一批溢出落到盘上: {st:?}");
    }
    // 等全部 25001 条写完(后端恢复后补发 spool + 队列)。
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if ok_lines.load(Ordering::SeqCst) >= 25001 {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "恢复后未写完 25001 条: ok_lines={}, stats={:?}",
                ok_lines.load(Ordering::SeqCst),
                sink.stats()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let bodies = seen.lock().unwrap().clone();
    let mut ids: Vec<i32> = Vec::new();
    for b in &bodies {
        for line in b.lines() {
            let Some(after) = line.split("point_id=").nth(1) else {
                panic!("行协议应含 point_id, 实际行: {line:?} (body 前 200 字符: {:?})", &b.chars().take(200).collect::<String>());
            };
            let num: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            ids.push(num.parse::<i32>().expect("point_id 应为整数"));
        }
    }
    let expected: Vec<i32> = (0..=25000).collect();
    assert_eq!(ids.len(), expected.len(), "应写入 25001 行, 实际 {} 行", ids.len());
    if ids != expected {
        let first_bad = ids.iter().zip(expected.iter()).position(|(a, b)| a != b).unwrap_or(0);
        panic!(
            "恢复后写入顺序错乱(第 {first_bad} 行起): 实际 {:?}..., 期望 {:?}...",
            &ids[first_bad..(first_bad + 8).min(ids.len())],
            &expected[first_bad..(first_bad + 8).min(expected.len())]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 停用 Influx 时,内存批里已采到的行不得静默丢弃:应落盘,重新启用后补发。
/// (用本地 HTTP mock 作为 Influx 后端,验证真实行协议送达行数。)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn influx_disable_preserves_buffered_lines_for_replay() {
    let received_lines = Arc::new(AtomicUsize::new(0));
    let (addr, server) = spawn_http_influx(received_lines.clone(), 5);
    let dir = tmp_spool("disable");
    let mut cfg = influx_cfg(true);
    cfg.url = format!("http://{addr}");
    let sink = InfluxSink::new(cfg.clone());
    for i in 0..5 {
        sink.push_point("RTU001", sample_point(i + 1), 2_000 + i as i64);
    }
    // 立即停用(远早于 1s 冲批间隔): 此时 5 行在内存批/队列中, 停用后必须落盘保留,
    // 不得像旧实现那样 buf.clear()+排空通道直接丢。
    let mut off = cfg.clone();
    off.enabled = false;
    sink.update_config(off);
    tokio::time::sleep(Duration::from_millis(400)).await;
    // 重新启用 → 5 行应从落盘补发(已采数据不丢)。
    sink.update_config(cfg);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if received_lines.load(Ordering::SeqCst) >= 5 {
            break;
        }
        if Instant::now() > deadline {
            panic!(
                "停用期间缓冲的 5 行丢失(旧实现 buf.clear() 静默丢): 收到 {} 行, stats={:?}",
                received_lines.load(Ordering::SeqCst),
                sink.stats()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        sink.stats().dropped_lines == 0,
        "停用再启用不应丢行: {:?}",
        sink.stats()
    );
    let _ = server.join();
    let _ = std::fs::remove_dir_all(&dir);
}

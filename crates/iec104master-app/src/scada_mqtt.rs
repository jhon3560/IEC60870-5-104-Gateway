//! MQTT 北向数据输出 sink(与 scada_influx.rs 平级)。
//!
//! 定位: MQTT 是**北向输出**(把采集到的 EngineeredPoint 发布到 broker),不实现
//! ProtocolMaster,而是独立的 `MqttSink`(InfluxSink 同款设计)。
//!
//! 设计:
//! - **rumqttc AsyncClient + EventLoop**,独立写线程(自带 current_thread tokio runtime);
//! - **有界缓冲**: broker 不可用时丢弃并计数,网关内存有上界(与 InfluxSink 同款降级);
//! - **主题**: `{topic_prefix}/{station_id}/{point_id}`,默认前缀 `scada`;
//! - **载荷**: EngineeredPoint 的 JSON(camelCase,与前端序列化一致);
//! - **配置**: 存 SQLite app_settings(`mqtt_config`),运行时热更新(开关/地址/账号改动立即生效);
//! - 数据源: 复用 dispatch 路径,变位点与 InfluxSink 平行 push。

use crate::scada_runtime::EngineeredPoint;
use rumqttc::{AsyncClient, Event, MqttOptions, QoS};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

/// 有界缓冲上限: broker 不可用超出即丢,避免内存膨胀。
const CHANNEL_CAP: usize = 20_000;
/// 断连重连退避。
const RECONNECT_DELAY: Duration = Duration::from_millis(1000);
/// 停用时清空/等待周期。
const IDLE_POLL: Duration = Duration::from_millis(200);
/// MQTT 落盘缓冲: 单段 4MB 滚动, 总量上限 64MB(超限丢最旧段并计数)。
const SPOOL_SEG_BYTES: u64 = 4 * 1024 * 1024;
const SPOOL_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 落盘目录: 环境变量 SCADA_MQTT_SPOOL_DIR 优先, 否则平台数据目录 iec104sim/mqtt_spool。
fn default_spool_dir() -> std::path::PathBuf {
    if let Ok(d) = std::env::var("SCADA_MQTT_SPOOL_DIR") {
        if !d.trim().is_empty() {
            return std::path::PathBuf::from(d);
        }
    }
    let base = if cfg!(target_os = "windows") {
        std::env::var("LOCALAPPDATA")
            .or_else(|_| std::env::var("APPDATA"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else if cfg!(target_os = "macos") {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Library/Application Support"))
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::env::var("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::env::var("HOME")
                    .map(|h| std::path::PathBuf::from(h).join(".local/share"))
                    .unwrap_or_else(|_| std::path::PathBuf::from("."))
            })
    };
    base.join("iec104sim").join("mqtt_spool")
}

/// 落盘行格式: 一条消息一行 JSON `{"t":"<topic>","p":"<payload 文本>"}`。
#[derive(serde::Serialize, serde::Deserialize)]
struct SpooledMsg {
    t: String,
    p: String,
}

fn msg_to_spool_line(msg: &MqttMsg) -> Option<String> {
    let p = String::from_utf8(msg.payload.clone()).ok()?;
    serde_json::to_string(&SpooledMsg { t: msg.topic.clone(), p }).ok()
}

fn spool_line_to_msg(line: &str) -> Option<MqttMsg> {
    let m: SpooledMsg = serde_json::from_str(line).ok()?;
    Some(MqttMsg { topic: m.t, payload: m.p.into_bytes() })
}

fn default_client_id() -> String { "iec104sim-gateway".into() }
fn default_topic_prefix() -> String { "scada".into() }
fn default_keep_alive() -> u64 { 60 }
fn default_qos() -> u8 { 1 }
fn default_port() -> u16 { 1883 }

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MqttConfig {
    /// 总开关。
    pub enabled: bool,
    /// broker 地址(IP/主机名,不含端口)。
    pub host: String,
    /// broker 端口。
    #[serde(default = "default_port")]
    pub port: u16,
    /// 用户名(空 = 匿名)。
    pub username: String,
    /// 密码。
    pub password: String,
    /// MQTT 客户端 ID。
    #[serde(default = "default_client_id")]
    pub client_id: String,
    /// 主题前缀,实际主题 {prefix}/{station_id}/{point_id}。
    #[serde(default = "default_topic_prefix")]
    pub topic_prefix: String,
    /// keep-alive 秒。
    #[serde(default = "default_keep_alive")]
    pub keep_alive_s: u64,
    /// 发布 QoS: 0 最多一次 / 1 至少一次(默认) / 2 恰好一次。
    /// 旧实现硬编码 AtMostOnce: 断线/拥塞时消息静默丢, 不保证送达(2026-12 审计 G1)。
    #[serde(default = "default_qos")]
    pub qos: u8,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: "127.0.0.1".into(),
            port: 1883,
            username: String::new(),
            password: String::new(),
            client_id: default_client_id(),
            topic_prefix: default_topic_prefix(),
            keep_alive_s: default_keep_alive(),
            qos: default_qos(),
        }
    }
}

impl MqttConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() {
            return Err("broker 地址不能为空".into());
        }
        // P1-19: SSRF 目标校验 —— 拦截明显不合理的连接目标(见 reject_ssrf_host)。
        crate::scada_influx::reject_ssrf_host(&self.host)?;
        if self.port == 0 {
            return Err("broker 端口不能为 0".into());
        }
        if self.topic_prefix.trim().is_empty() {
            return Err("主题前缀不能为空".into());
        }
        if self.qos > 2 {
            return Err(format!("QoS 只能是 0/1/2, 实际 {}", self.qos));
        }
        Ok(())
    }

    /// 完整发布主题: {topic_prefix}/{station_id}/{point_id}。
    pub fn topic(&self, station_id: &str, point_id: i32) -> String {
        format!(
            "{}/{}/{}",
            self.topic_prefix.trim_end_matches('/'),
            station_id,
            point_id
        )
    }

    fn mqtt_options(&self) -> MqttOptions {
        let mut opts = MqttOptions::new(self.client_id.clone(), self.host.clone(), self.port);
        opts.set_keep_alive(Duration::from_secs(self.keep_alive_s.max(5)))
            .set_clean_session(true)
            .set_request_channel_capacity(512);
        if !self.username.is_empty() {
            opts.set_credentials(self.username.clone(), self.password.clone());
        }
        opts
    }
}

// ---------------------------------------------------------------------------
// 统计
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MqttStats {
    /// 成功发布的条数。
    pub ok_publishes: u64,
    /// 发布失败次数。
    pub err_publishes: u64,
    /// 连接失败/断连次数。
    pub err_connections: u64,
    /// 因缓冲满或 broker 不可用被丢弃的条数。
    pub dropped: u64,
    /// 最后一次错误信息。
    pub last_error: String,
    /// 最后一次成功发布时间(Unix 秒)。
    pub last_ok_at: Option<u64>,
    /// 缓冲满/断连时落盘的消息条数(累计)。
    pub spooled: u64,
    /// 从磁盘补发成功的条数(累计)。
    pub replayed: u64,
    /// 当前磁盘上待发布的条数。
    pub spool_pending: u64,
}

// ---------------------------------------------------------------------------
// Sink
// ---------------------------------------------------------------------------

/// 待发布消息。
struct MqttMsg {
    topic: String,
    payload: Vec<u8>,
}

pub struct MqttSink {
    cfg: Arc<RwLock<MqttConfig>>,
    tx: mpsc::Sender<MqttMsg>,
    stats: Arc<RwLock<MqttStats>>,
    spool: Arc<crate::influx_spool::LineSpool>,
}

impl MqttSink {
    pub fn new(cfg: MqttConfig) -> Arc<Self> {
        Self::new_with_spool_dir(cfg, default_spool_dir())
    }

    /// 指定落盘目录(单测/运维用)。
    pub fn new_with_spool_dir(cfg: MqttConfig, spool_dir: std::path::PathBuf) -> Arc<Self> {
        let cfg = Arc::new(RwLock::new(cfg));
        let stats = Arc::new(RwLock::new(MqttStats::default()));
        let spool = Arc::new(crate::influx_spool::LineSpool::new(spool_dir, SPOOL_SEG_BYTES, SPOOL_MAX_BYTES));
        let (tx, rx) = mpsc::channel::<MqttMsg>(CHANNEL_CAP);
        let sink = Arc::new(Self { cfg: cfg.clone(), tx, stats: stats.clone(), spool: spool.clone() });

        let cfg_t = cfg.clone();
        let stats_t = stats.clone();
        let spool_t = spool.clone();
        std::thread::Builder::new()
            .name("scada-mqtt-sink".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build mqtt sink runtime");
                rt.block_on(mqtt_loop(rx, cfg_t, stats_t, spool_t));
            })
            .expect("failed to spawn mqtt sink thread");
        sink
    }

    /// 热更新配置。
    pub fn update_config(&self, cfg: MqttConfig) {
        *self.cfg.write().unwrap() = cfg;
    }

    pub fn config(&self) -> MqttConfig {
        self.cfg.read().unwrap().clone()
    }

    pub fn stats(&self) -> MqttStats {
        self.stats.read().unwrap().clone()
    }

    /// 变位点推送: 序列化 EngineeredPoint → JSON,发主题 {prefix}/{station}/{point_id}。
    pub fn push_point(&self, station_id: &str, p: &EngineeredPoint) {
        if !self.cfg.read().unwrap().enabled {
            return;
        }
        let Ok(payload) = serde_json::to_vec(p) else {
            return;
        };
        let topic = self.cfg.read().unwrap().topic(station_id, p.point_id);
        let msg = MqttMsg { topic, payload };
        match self.tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(msg)) => {
                // 内存队列满: 落盘而不是丢(丢会静默少数据)。
                self.spill(&[msg]);
            }
            Err(TrySendError::Closed(_)) => {}
        }
    }

    /// 把若干消息写到磁盘落盘缓冲(失败则退回计数丢弃)。
    fn spill(&self, msgs: &[MqttMsg]) {
        let lines: Vec<String> = msgs.iter().filter_map(msg_to_spool_line).collect();
        if lines.is_empty() {
            return;
        }
        match self.spool.append(&lines) {
            Ok(()) => {
                let mut st = self.stats.write().unwrap();
                st.spooled += lines.len() as u64;
                st.spool_pending = self.spool.pending().map(|(n, _)| n as u64).unwrap_or(0);
            }
            Err(e) => {
                log::warn!("MQTT 落盘失败({}): {e}", self.spool.dir().display());
                self.stats.write().unwrap().dropped += lines.len() as u64;
            }
        }
    }

    /// 测试 broker 连接(不保留连接): 尝试 TCP 连接 + MQTT CONNECT/CONNACK 往返。
    pub fn test(cfg: &MqttConfig) -> Result<String, String> {
        cfg.validate()?;
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect((cfg.host.as_str(), cfg.port))
            .map_err(|e| format!("连接失败: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .ok();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .ok();
        // MQTT 3.1.1 CONNECT(客户端标识 + 可选用户名/密码)。
        let client_id = cfg.client_id.as_bytes();
        let mut payload = Vec::new();
        payload.extend_from_slice(&(client_id.len() as u16).to_be_bytes());
        payload.extend_from_slice(client_id);
        if !cfg.username.is_empty() {
            let u = cfg.username.as_bytes();
            let p = cfg.password.as_bytes();
            payload.extend_from_slice(&(u.len() as u16).to_be_bytes());
            payload.extend_from_slice(u);
            payload.extend_from_slice(&(p.len() as u16).to_be_bytes());
            payload.extend_from_slice(p);
        }
        let flags: u8 = if cfg.username.is_empty() { 0x02 } else { 0xC2 };
        // MQTT varint 编码 remaining length(协议头 2 字节 + 载荷)。
        let mut packet = vec![0x10u8];
        let rem = 10 + payload.len();
        let mut r = rem;
        loop {
            let mut b = (r % 128) as u8;
            r /= 128;
            if r > 0 {
                b |= 0x80;
            }
            packet.push(b);
            if r == 0 {
                break;
            }
        }
        packet.extend_from_slice(&[0x00, 0x04, b'M', b'Q', b'T', b'T', flags, 0x3C]);
        packet.extend_from_slice(&payload);
        stream
            .write_all(&packet)
            .map_err(|e| format!("发送 CONNECT 失败: {e}"))?;
        let mut buf = [0u8; 4];
        stream
            .read_exact(&mut buf)
            .map_err(|e| format!("等待 CONNACK 失败: {e}"))?;
        if buf[0] != 0x20 {
            return Err(format!("非法 CONNACK 头: 0x{:02X}", buf[0]));
        }
        let return_code = buf[3];
        match return_code {
            0 => Ok("MQTT broker (CONNACK 0)".into()),
            1 => Err("连接被拒绝: 协议版本不支持".into()),
            2 => Err("连接被拒绝: 客户端标识非法".into()),
            3 => Err("连接被拒绝: broker 不可用".into()),
            4 => Err("连接被拒绝: 用户名/密码错误".into()),
            5 => Err("连接被拒绝: 未授权".into()),
            other => Err(format!("连接被拒绝: 未知返回码 {other}")),
        }
    }
}

/// 独立写线程主循环(current_thread tokio runtime):
/// 驱动 EventLoop(连接/保活/自动重连),同时把有界缓冲中的消息 publish 出去;
/// broker 不可用 → 计数 + 清空缓冲(丢弃)+ 退避重连。
async fn mqtt_loop(
    mut rx: mpsc::Receiver<MqttMsg>,
    cfg: Arc<RwLock<MqttConfig>>,
    stats: Arc<RwLock<MqttStats>>,
    spool: Arc<crate::influx_spool::LineSpool>,
) {
    // 启动时把盘上积压条数刷进统计。
    refresh_pending(&spool, &stats);
    loop {
        let cfg_now = cfg.read().unwrap().clone();
        if !cfg_now.enabled {
            // 停用: 清空管道与内存,不发 broker(盘上积压保留, 重新启用后补发)。
            while rx.try_recv().is_ok() {}
            tokio::time::sleep(IDLE_POLL).await;
            continue;
        }

        let (client, mut eventloop) = AsyncClient::new(cfg_now.mqtt_options(), 512);
        // 首次 poll 建立连接(CONNECT/CONNACK,超时由 connection_timeout 控制)。
        match eventloop.poll().await {
            Ok(Event::Incoming(_)) | Ok(Event::Outgoing(_)) => {}
            Err(e) => {
                let mut st = stats.write().unwrap();
                st.err_connections += 1;
                st.last_error = e.to_string();
                drop(st);
                // broker 不可用: 把管道里的消息落盘, 不要丢。
                let mut batch = Vec::new();
                while let Ok(m) = rx.try_recv() {
                    batch.push(m);
                }
                if !batch.is_empty() {
                    let lines: Vec<String> = batch.iter().filter_map(msg_to_spool_line).collect();
                    if spool.append(&lines).is_ok() {
                        let mut st = stats.write().unwrap();
                        st.spooled += lines.len() as u64;
                        st.spool_pending = spool.pending().map(|(n, _)| n as u64).unwrap_or(0);
                    } else {
                        let mut st = stats.write().unwrap();
                        st.dropped += lines.len() as u64;
                    }
                }
                tokio::time::sleep(RECONNECT_DELAY).await;
                continue;
            }
        }

        // 已连接主循环: 事件循环(保活/重连)+ 消息发布并行驱动。
        // 循环返回 Some(错误) → 断连;None → 继续。
        let run_error: Option<String> = 'run: loop {
            let step = tokio::select! {
                ev = eventloop.poll() => match ev {
                    Ok(_) => None,
                    Err(e) => Some(e.to_string()),
                },
                _ = tokio::time::sleep(Duration::from_millis(50)) => {
                    let mut failed: Option<String> = None;
                    // 每次取当前配置的 QoS(热更新即时生效)。
                    let qos = match cfg.read().unwrap().qos {
                        0 => QoS::AtMostOnce,
                        2 => QoS::ExactlyOnce,
                        _ => QoS::AtLeastOnce,
                    };
                    // (1) 先补发盘上积压(保序: 旧消息先出)。
                    loop {
                        let (lines, cursor) = match spool.peek_batch(64) {
                            Ok(v) => v,
                            Err(e) => {
                                log::warn!("MQTT 落盘缓冲读取失败: {e}");
                                break;
                            }
                        };
                        let Some(cursor) = cursor else { break };
                        let mut failed_here = false;
                        let mut sent = 0usize;
                        for line in &lines {
                            let Some(msg) = spool_line_to_msg(line) else {
                                sent += 1; // 坏行直接跳过(写游标时不阻塞)
                                continue;
                            };
                            match client.publish(msg.topic, qos, false, msg.payload).await {
                                Ok(()) => {
                                    sent += 1;
                                    let mut st = stats.write().unwrap();
                                    st.ok_publishes += 1;
                                    st.replayed += 1;
                                    st.last_ok_at = Some(chrono::Utc::now().timestamp() as u64);
                                    st.last_error.clear();
                                }
                                Err(e) => {
                                    let mut st = stats.write().unwrap();
                                    st.err_publishes += 1;
                                    st.last_error = e.to_string();
                                    failed = Some(e.to_string());
                                    failed_here = true;
                                    break;
                                }
                            }
                        }
                        // 只推进实际发出去的条数(失败时保留剩余)。
                        if sent > 0 {
                            // 逐行游标: 这里按整批 ack 语义简化 —— 用已发条数重新计算游标。
                            let _ = advance_by(&spool, &lines[..sent]);
                        }
                        if failed_here {
                            break;
                        }
                        if lines.len() < 64 {
                            break; // 本轮已读完
                        }
                    }
                    if failed.is_none() {
                        // (2) 再发内存队列里的新消息; 发布失败则把剩余落盘。
                        while let Ok(msg) = rx.try_recv() {
                            match client.publish(msg.topic.clone(), qos, false, msg.payload.clone()).await {
                                Ok(()) => {
                                    let mut st = stats.write().unwrap();
                                    st.ok_publishes += 1;
                                    st.last_ok_at = Some(chrono::Utc::now().timestamp() as u64);
                                    st.last_error.clear();
                                }
                                Err(e) => {
                                    let mut st = stats.write().unwrap();
                                    st.err_publishes += 1;
                                    st.last_error = e.to_string();
                                    drop(st);
                                    // 失败的消息与其余积压全部落盘。
                                    let mut batch = vec![msg];
                                    while let Ok(m) = rx.try_recv() {
                                        batch.push(m);
                                    }
                                    let lines: Vec<String> = batch.iter().filter_map(msg_to_spool_line).collect();
                                    if spool.append(&lines).is_ok() {
                                        let mut st = stats.write().unwrap();
                                        st.spooled += lines.len() as u64;
                                    } else {
                                        let mut st = stats.write().unwrap();
                                        st.dropped += lines.len() as u64;
                                    }
                                    failed = Some(e.to_string());
                                    break;
                                }
                            }
                        }
                    }
                    refresh_pending(&spool, &stats);
                    failed
                }
            };
            match step {
                Some(e) => break 'run Some(e),
                None => continue 'run,
            }
        };
        // 断连: 计数 + 把管道里剩余消息落盘 + 退避重连。
        {
            let mut st = stats.write().unwrap();
            st.err_connections += 1;
            if let Some(e) = run_error {
                st.last_error = e;
            }
            drop(st);
            let mut batch = Vec::new();
            while let Ok(m) = rx.try_recv() {
                batch.push(m);
            }
            if !batch.is_empty() {
                let lines: Vec<String> = batch.iter().filter_map(msg_to_spool_line).collect();
                if spool.append(&lines).is_ok() {
                    let mut st = stats.write().unwrap();
                    st.spooled += lines.len() as u64;
                } else {
                    let mut st = stats.write().unwrap();
                    st.dropped += lines.len() as u64;
                }
            }
            refresh_pending(&spool, &stats);
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

/// 把"已发送的前 n 行"从落盘缓冲确认掉: 重新从游标读 n 行算出新游标再 ack。
fn advance_by(spool: &crate::influx_spool::LineSpool, sent_lines: &[String]) {
    if sent_lines.is_empty() {
        return;
    }
    match spool.peek_batch(sent_lines.len()) {
        Ok((_, Some(cursor))) => {
            if let Err(e) = spool.ack(cursor) {
                log::warn!("MQTT 落盘游标推进失败: {e}");
            }
        }
        Ok((_, None)) => {}
        Err(e) => log::warn!("MQTT 落盘读取失败: {e}"),
    }
}

fn refresh_pending(spool: &crate::influx_spool::LineSpool, stats: &Arc<RwLock<MqttStats>>) {
    let pending = spool.pending().map(|(n, _)| n as u64).unwrap_or(0);
    stats.write().unwrap().spool_pending = pending;
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 单测专用落盘目录(每个用例独立, 结束即删)。
    fn tmp_spool(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("scada_mqtt_spool_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn sample_point() -> EngineeredPoint {
        EngineeredPoint {
            point_id: 1,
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

    #[test]
    fn topic_join_format() {
        let cfg = MqttConfig::default();
        assert_eq!(cfg.topic("RTU001", 1), "scada/RTU001/1");
        assert_eq!(cfg.topic("ST/1", 7), "scada/ST/1/7");
        let mut cfg2 = MqttConfig::default();
        cfg2.topic_prefix = "scada/".into();
        assert_eq!(cfg2.topic("RTU001", 2), "scada/RTU001/2");
    }

    /// EngineeredPoint → JSON 序列化(camelCase 字段,point_id/category 等关键字段)。
    #[test]
    fn point_serializes_to_json() {
        let p = sample_point();
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("\"pointId\":1"), "got {json}");
        assert!(json.contains("\"category\":\"YC\""), "got {json}");
        assert!(json.contains("\"valueNum\":50.0"), "got {json}");
        assert!(json.contains("\"name\":\"有功功率\""), "got {json}");
        // 可反序列化回原值。
        let back: EngineeredPoint = serde_json::from_str(&json).unwrap();
        assert_eq!(back.point_id, 1);
        assert_eq!(back.category, "YC");
        assert_eq!(back.value_num, 50.0);
    }

    #[test]
    fn config_validation() {
        assert!(MqttConfig::default().validate().is_ok());
        let mut c = MqttConfig::default();
        c.host = "".into();
        assert!(c.validate().is_err());
        c.host = "127.0.0.1".into();
        c.port = 0;
        assert!(c.validate().is_err());
        c.port = 1883;
        // P1-19: broker 地址同样过 SSRF 校验(云元数据等拒绝)。
        c.host = "169.254.169.254".into();
        assert!(c.validate().is_err(), "元数据地址不应通过校验");
        c.host = "192.168.1.50".into();
        assert!(c.validate().is_ok(), "局域网地址应通过校验");
        c.topic_prefix = "".into();
        assert!(c.validate().is_err());
    }

    /// 最小 MQTT broker mock(TCP): CONNECT→CONNACK(0x20 0x02 0x00 0x00),
    /// PINGREQ→PINGRESP;收集收到的 PUBLISH 报文(topic + payload)供断言。
    struct MockBroker {
        port: u16,
        handle: std::thread::JoinHandle<(Vec<String>, Vec<Vec<u8>>)>,
    }

    impl MockBroker {
        fn start() -> Self {
            Self::start_n(1)
        }
        /// 收集 `expected` 条 PUBLISH 后退出(QoS1 会回 PUBACK)。
        fn start_n(expected: usize) -> Self {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            let handle = std::thread::spawn(move || {
                let (mut conn, _) = server.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                conn.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut topics = Vec::new();
                let mut payloads = Vec::new();
                let mut reasm: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                'outer: loop {
                    let n = conn.read(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    reasm.extend_from_slice(&chunk[..n]);
                    // 粘包拆包(remaining length 为 varint)。
                    loop {
                        if reasm.len() < 2 {
                            break;
                        }
                        // 解析 remaining length(MQTT varint,最多 4 字节)。
                        let mut rem: usize = 0;
                        let mut mult: usize = 1;
                        let mut idx = 1usize;
                        loop {
                            if reasm.len() <= idx {
                                break; // 需更多数据
                            }
                            let byte = reasm[idx];
                            rem += (byte & 0x7F) as usize * mult;
                            mult *= 128;
                            idx += 1;
                            if byte & 0x80 == 0 {
                                break;
                            }
                        }
                        if rem > 0 && reasm.len() < idx + rem {
                            break; // 包体未完整
                        }
                        if reasm.len() < idx {
                            break;
                        }
                        let packet: Vec<u8> = reasm.drain(..idx + rem).collect();
                        match packet[0] >> 4 {
                            1 => {
                                // CONNECT → CONNACK
                                conn.write_all(&[0x20, 0x02, 0x00, 0x00]).unwrap();
                            }
                            3 => {
                                // PUBLISH: 解 topic + payload。
                                let body = &packet[idx..];
                                let tl = u16::from_be_bytes([body[0], body[1]]) as usize;
                                let topic = String::from_utf8_lossy(&body[2..2 + tl]).to_string();
                                let qos = (packet[0] >> 1) & 0x03;
                                let (payload, pkt_id) = if qos == 1 && body.len() >= 2 + tl + 2 {
                                    let id = u16::from_be_bytes([body[2 + tl], body[3 + tl]]);
                                    (body[4 + tl..].to_vec(), Some(id))
                                } else {
                                    (body[2 + tl..].to_vec(), None)
                                };
                                // QoS1 → PUBACK(否则客户端会卡在未确认)。
                                if let Some(id) = pkt_id {
                                    let ab = id.to_be_bytes();
                                    conn.write_all(&[0x40, 0x02, ab[0], ab[1]]).unwrap();
                                }
                                topics.push(topic);
                                payloads.push(payload);
                                if topics.len() >= expected {
                                    break 'outer;
                                }
                            }
                            12 => {
                                // PINGREQ → PINGRESP
                                conn.write_all(&[0xD0, 0x00]).unwrap();
                            }
                            _ => {}
                        }
                    }
                }
                let _ = &mut reasm; // 防御空警告
                (topics, payloads)
            });
            Self { port, handle }
        }
        fn port(&self) -> u16 {
            self.port
        }
        fn join(self) -> (Vec<String>, Vec<Vec<u8>>) {
            self.handle.join().unwrap()
        }
    }

    /// 端到端: 起最小 broker mock,MqttSink push_point → 收到对应主题与 JSON 载荷。
    #[test]
    fn sink_publishes_to_broker() {
        let broker = MockBroker::start();
        let cfg = MqttConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port: broker.port(),
            username: String::new(),
            password: String::new(),
            client_id: "test-client".into(),
            topic_prefix: "scada".into(),
            keep_alive_s: 5,
            qos: 1,
        };
        let sink = MqttSink::new_with_spool_dir(cfg, tmp_spool("mqtt"));
        sink.push_point("RTU001", &sample_point());

        // 等 sink 线程连接 + 发布。
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let st = sink.stats();
            if st.ok_publishes > 0 {
                break;
            }
            if st.err_connections > 0 || st.err_publishes > 0 {
                panic!("发布失败: {:?}", st);
            }
            if std::time::Instant::now() > deadline {
                panic!("等待发布超时: {:?}", st);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let (topics, payloads) = broker.join();
        assert_eq!(topics, vec!["scada/RTU001/1"]);
        assert_eq!(payloads.len(), 1);
        let json = String::from_utf8_lossy(&payloads[0]).to_string();
        assert!(json.contains("\"pointId\":1"), "got {json}");
        assert!(json.contains("\"category\":\"YC\""), "got {json}");

        let stats = sink.stats();
        assert_eq!(stats.ok_publishes, 1);
        assert!(stats.last_ok_at.is_some());
    }

    /// 降级: broker 不可用 → publish 失败计数 + 缓冲清空(丢弃计数),不阻塞调用方。
    #[test]
    fn sink_drops_when_broker_down() {
        // 先占一个端口,立即释放(无监听 → 连接拒绝)。
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = MqttConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port,
            username: String::new(),
            password: String::new(),
            client_id: "down-client".into(),
            topic_prefix: "scada".into(),
            keep_alive_s: 5,
            qos: 1,
        };
        let sink = MqttSink::new_with_spool_dir(cfg, tmp_spool("down"));
        // 大量 push: 连接失败期间超出有界缓冲即丢。
        for i in 0..100 {
            let mut p = sample_point();
            p.point_id = i as i32 + 100;
            sink.push_point("RTU001", &p);
        }
        std::thread::sleep(Duration::from_millis(1500));
        let st = sink.stats();
        assert!(st.err_connections > 0, "连接失败应被计数: {st:?}");
        assert!(!st.last_error.is_empty());
        // broker 不可用时消息应落盘(spooled > 0), 而不是静默丢弃。
        assert!(st.spooled > 0, "断连期间的消息应落盘: {st:?}");
        assert_eq!(st.dropped, 0, "落盘成功就不该丢: {st:?}");
    }

    /// 落盘缓冲: broker 不可用 → 消息落盘; broker 恢复(新 sink 指向同一目录)→ 自动补发。
    #[test]
    fn messages_spool_when_broker_down_and_replay_when_up() {
        let dir = tmp_spool("spool_cycle");
        // 1) 不可达端口: 3 条消息应落盘。
        let dead_port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg_down = MqttConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port: dead_port,
            username: String::new(),
            password: String::new(),
            client_id: "down-spool".into(),
            topic_prefix: "scada".into(),
            keep_alive_s: 5,
            qos: 1,
        };
        let sink = MqttSink::new_with_spool_dir(cfg_down, dir.clone());
        for i in 0..3 {
            let mut p = sample_point();
            p.point_id = i + 1;
            sink.push_point("RTU001", &p);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let st = sink.stats();
            if st.spooled >= 3 {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "等待落盘超时: {st:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
        let st = sink.stats();
        assert_eq!(st.spooled, 3, "{st:?}");
        assert_eq!(st.dropped, 0, "{st:?}");

        // 2) broker 上线(新 sink 同一落盘目录): 启动后应自动补发 3 条。
        let broker = MockBroker::start_n(3);
        let cfg_up = MqttConfig {
            enabled: true,
            host: "127.0.0.1".into(),
            port: broker.port(),
            username: String::new(),
            password: String::new(),
            client_id: "up-spool".into(),
            topic_prefix: "scada".into(),
            keep_alive_s: 5,
            qos: 1,
        };
        let sink2 = MqttSink::new_with_spool_dir(cfg_up, dir.clone());
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let st = sink2.stats();
            if st.replayed >= 3 {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "等待补发超时: {st:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
        let (topics, _payloads) = broker.join();
        assert_eq!(topics.len(), 3, "应补发 3 条: {topics:?}");
        let st = sink2.stats();
        assert_eq!(st.replayed, 3, "{st:?}");
        assert_eq!(st.spool_pending, 0, "补发完磁盘应清空: {st:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

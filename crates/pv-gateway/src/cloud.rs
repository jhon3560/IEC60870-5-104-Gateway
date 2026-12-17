//! 用户云通道：JSON 文件（离线/联调）或 MQTT/TLS（一发双收中的用户云通道）。
use crate::control::{parse_action, CommandRequest, CommandSource};
use crate::runtime::{now_ms, Runtime};
use rumqttc::{AsyncClient, Event, EventLoop, MqttOptions, Packet, QoS, Transport};
use serde_json::json;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

pub fn spawn_cloud(rt: Arc<Runtime>) -> Vec<JoinHandle<()>> {
    let mode = rt.config.cloud.mode.clone();
    match mode.as_str() {
        "off" => {
            let mut cs = rt.cloud_status.write().unwrap();
            cs.mode = "off".into();
            cs.connected = false;
            Vec::new()
        }
        "file" => {
            let rt2 = rt.clone();
            vec![tokio::spawn(async move {
                run_file(rt2).await;
            })]
        }
        "mqtt" => match build_client(&rt) {
            Ok((client, eventloop)) => {
                let mut handles = Vec::new();
                let rt_e = rt.clone();
                let client_e = client.clone();
                handles.push(tokio::spawn(async move {
                    run_eventloop(rt_e, client_e, eventloop).await;
                }));
                let rt_t = rt.clone();
                handles.push(tokio::spawn(async move {
                    run_mqtt_telemetry(rt_t, client).await;
                }));
                if rt.config.cloud.control_enabled {
                    log::info!(
                        "云端 MQTT 远控下行主题: {}/down/control",
                        rt.config.cloud.topic_prefix
                    );
                }
                handles
            }
            Err(e) => {
                rt.record_event("alarm", "cloud", format!("MQTT 初始化失败: {e}"), None);
                let mut cs = rt.cloud_status.write().unwrap();
                cs.last_error = Some(e);
                cs.connected = false;
                Vec::new()
            }
        },
        other => {
            rt.record_event("alarm", "cloud", format!("未知 cloud.mode={other}"), None);
            Vec::new()
        }
    }
}

fn build_client(rt: &Runtime) -> Result<(AsyncClient, EventLoop), String> {
    let m = &rt.config.cloud.mqtt;
    let mut opts = MqttOptions::new(m.client_id.clone(), m.host.clone(), m.port);
    opts.set_keep_alive(Duration::from_secs(m.keep_alive_secs.max(5) as u64));
    if !m.username.is_empty() {
        opts.set_credentials(m.username.clone(), m.password.clone());
    }
    if m.tls {
        let ca = std::fs::read(&m.ca_file)
            .map_err(|e| format!("读取 MQTT CA 失败 {}: {e}", m.ca_file))?;
        let client_auth = if !m.cert_file.is_empty() && !m.key_file.is_empty() {
            let cert =
                std::fs::read(&m.cert_file).map_err(|e| format!("读取客户端证书失败: {e}"))?;
            let key = std::fs::read(&m.key_file).map_err(|e| format!("读取客户端私钥失败: {e}"))?;
            Some((cert, key))
        } else {
            None
        };
        opts.set_transport(Transport::tls(ca, client_auth, None));
    }
    let (client, eventloop) = AsyncClient::new(opts, 128);
    Ok((client, eventloop))
}

async fn run_file(rt: Arc<Runtime>) -> std::convert::Infallible {
    let path = rt.config.cloud.file_path.clone();
    let interval = Duration::from_millis(rt.config.cloud.interval_ms.max(200));
    if let Some(parent) = std::path::Path::new(&path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    loop {
        tokio::time::sleep(interval).await;
        let payload = rt.telemetry_payload();
        let line = match serde_json::to_string(&payload) {
            Ok(s) => s,
            Err(e) => {
                set_cloud_error(&rt, format!("JSON 序列化失败: {e}"));
                continue;
            }
        };
        let res = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| {
                writeln!(f, "{line}")?;
                f.flush()
            });
        match res {
            Ok(()) => {
                let mut cs = rt.cloud_status.write().unwrap();
                cs.connected = true;
                cs.published += 1;
                cs.last_publish_ms = now_ms();
                cs.last_error = None;
            }
            Err(e) => set_cloud_error(&rt, format!("写入云端 JSON 文件失败: {e}")),
        }
    }
}

fn set_cloud_error(rt: &Runtime, msg: String) {
    let mut cs = rt.cloud_status.write().unwrap();
    cs.connected = false;
    cs.last_error = Some(msg);
}

async fn run_mqtt_telemetry(rt: Arc<Runtime>, client: AsyncClient) {
    let interval = Duration::from_millis(rt.config.cloud.interval_ms.max(200));
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut events = rt.event_tx.subscribe();
    let prefix = rt.config.cloud.topic_prefix.clone();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let payload = rt.telemetry_payload();
                if let Ok(bytes) = serde_json::to_vec(&payload) {
                    match client.publish(format!("{prefix}/telemetry"), QoS::AtLeastOnce, false, bytes).await {
                        Ok(()) => {
                            let mut cs = rt.cloud_status.write().unwrap();
                            cs.published += 1; cs.last_publish_ms = now_ms(); cs.last_error = None;
                        }
                        Err(e) => set_cloud_error(&rt, format!("MQTT 发布失败: {e}")),
                    }
                }
            }
            ev = events.recv() => {
                if let Ok(ev) = ev {
                    if let Ok(bytes) = serde_json::to_vec(&ev) {
                        let _ = client.publish(format!("{prefix}/event"), QoS::AtLeastOnce, false, bytes).await;
                    }
                }
            }
        }
    }
}

async fn run_eventloop(rt: Arc<Runtime>, client: AsyncClient, mut eventloop: EventLoop) {
    let down_topic = format!("{}/down/control", rt.config.cloud.topic_prefix);
    let mut subscribed = false;
    loop {
        match eventloop.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                log::info!("云端 MQTT 已连接");
                {
                    let mut cs = rt.cloud_status.write().unwrap();
                    cs.connected = true;
                    cs.last_error = None;
                }
                if rt.config.cloud.control_enabled {
                    match client.subscribe(down_topic.clone(), QoS::AtLeastOnce).await {
                        Ok(()) => subscribed = true,
                        Err(e) => {
                            rt.record_event("warn", "cloud", format!("订阅云端下行失败: {e}"), None)
                        }
                    }
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                if !subscribed {
                    subscribed = true;
                }
                if p.topic == down_topic && rt.config.cloud.control_enabled {
                    let rt2 = rt.clone();
                    let client2 = client.clone();
                    let payload = p.payload.to_vec();
                    tokio::spawn(async move {
                        handle_downlink(rt2, client2, payload).await;
                    });
                }
            }
            Ok(_) => {}
            Err(e) => {
                {
                    let mut cs = rt.cloud_status.write().unwrap();
                    cs.connected = false;
                    cs.last_error = Some(format!("MQTT 连接错误: {e}"));
                }
                log::warn!("云端 MQTT 错误: {e}");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

async fn handle_downlink(rt: Arc<Runtime>, client: AsyncClient, payload: Vec<u8>) {
    let prefix = rt.config.cloud.topic_prefix.clone();
    let v: serde_json::Value = match serde_json::from_slice(&payload) {
        Ok(v) => v,
        Err(e) => {
            publish_reply(&client, &prefix, "", false, &format!("JSON 解析失败: {e}")).await;
            return;
        }
    };
    let cmd_id = v
        .get("cmdId")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    if !rt.config.cloud.control_enabled {
        publish_reply(&client, &prefix, &cmd_id, false, "云端远控未启用").await;
        return;
    }
    let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
    let target = v.get("target").and_then(|x| x.as_str());
    let value = v.get("value").and_then(|x| x.as_f64());
    let (act, tgt) = match parse_action(action, target, value) {
        Ok(v) => v,
        Err(e) => {
            publish_reply(&client, &prefix, &cmd_id, false, &e).await;
            return;
        }
    };
    let req = CommandRequest {
        id: cmd_id.clone(),
        source: CommandSource::Cloud,
        action: act,
        target: tgt,
        actor: "cloud-mqtt".into(),
    };
    let rt2 = rt.clone();
    let client2 = client.clone();
    let prefix2 = prefix.clone();
    let cid = cmd_id.clone();
    tokio::spawn(async move {
        match rt2.execute_command(req).await {
            Ok(rec) => publish_reply(&client2, &prefix2, &cid, true, &rec.message).await,
            Err(e) => publish_reply(&client2, &prefix2, &cid, false, &e).await,
        }
    });
}

async fn publish_reply(client: &AsyncClient, prefix: &str, cmd_id: &str, ok: bool, message: &str) {
    let body = json!({ "cmdId": cmd_id, "ok": ok, "message": message, "ts": now_ms() });
    if let Ok(bytes) = serde_json::to_vec(&body) {
        let _ = client
            .publish(format!("{prefix}/reply"), QoS::AtLeastOnce, false, bytes)
            .await;
    }
}

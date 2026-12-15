//! IEC 60870-5-102(电能累计量传输)从站模拟器(步骤2)。
//!
//! 复用步骤1 的 [`crate::iec102`] 编解码(`encode_iec102_frame` / `decode_iec102_frame`),
//! 以及 IEC 60870-5-104 的 APCI 帧语义(0x68 起始 / I/S/U 帧 / N(S)-N(R) 序号 /
//! STARTDT-STOPDT 握手 / 粘包拆包)。仅 ASDU 层按 IEC102 累计量语义处理:
//!
//! - 收到 `C_CI_NA_2`(104)召唤 → 回送 `M_IT_TA_2`(2)计费累计量;
//! - 收到 `C_CI_NI_2`(112)召唤 → 回送 `M_IT_TG_2`(8)运行累计量。
//!
//! 累计量值可配置(模拟若干 RRI 地址的电能量,如 RRI=258 值=12345)。

use crate::iec102::{
    decode_iec102_frame, encode_iec102_frame, AccumulatedQuantity, Iec102Asdu, Iec102Object,
    Iec102TypeId,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// IEC102 从站配置(监听地址 + 公共地址)。
#[derive(Debug, Clone)]
pub struct Iec102SlaveConfig {
    pub bind_address: String,
    pub port: u16,
    pub common_address: u16,
}

impl Default for Iec102SlaveConfig {
    fn default() -> Self {
        Self { bind_address: "0.0.0.0".to_string(), port: 2405, common_address: 1 }
    }
}

/// IEC102 从站模拟器。
pub struct Iec102SlaveServer {
    config: Iec102SlaveConfig,
    /// 计费累计量点表(rri → 对象)。C_CI_NA_2 召唤回送。
    billing: HashMap<u16, AccumulatedQuantity>,
    /// 运行累计量点表(rri → 对象)。C_CI_NI_2 召唤回送。
    runtime: HashMap<u16, AccumulatedQuantity>,
    shutdown: Arc<AtomicBool>,
    bounded: Arc<Mutex<Option<SocketAddr>>>,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Iec102SlaveServer {
    /// 新建从站,带一组默认演示累计量(计费 RRI=258 值=12345;运行 RRI=258 值=5678)。
    pub fn new(config: Iec102SlaveConfig) -> Self {
        let now = Some(chrono::Utc::now());
        let mut billing = HashMap::new();
        billing.insert(
            258,
            AccumulatedQuantity { rri: 258, value: 12345, value_bytes: 4, iv: false, cy: false, ca_adj: false, sequence: 0, timestamp: now },
        );
        let mut runtime = HashMap::new();
        runtime.insert(
            258,
            AccumulatedQuantity { rri: 258, value: 5678, value_bytes: 4, iv: false, cy: false, ca_adj: false, sequence: 0, timestamp: now },
        );
        Self {
            config,
            billing,
            runtime,
            shutdown: Arc::new(AtomicBool::new(false)),
            bounded: Arc::new(Mutex::new(None)),
            handle: Mutex::new(None),
        }
    }

    /// 添加(或覆盖)一个计费累计量点。
    pub fn add_billing_counter(&mut self, rri: u16, value: u32, value_bytes: u8) {
        self.billing.insert(rri, self.mk_count(rri, value, value_bytes));
    }

    /// 添加(或覆盖)一个运行累计量点。
    pub fn add_runtime_counter(&mut self, rri: u16, value: u32, value_bytes: u8) {
        self.runtime.insert(rri, self.mk_count(rri, value, value_bytes));
    }

    fn mk_count(&self, rri: u16, value: u32, value_bytes: u8) -> AccumulatedQuantity {
        AccumulatedQuantity {
            rri,
            value,
            value_bytes,
            iv: false,
            cy: false,
            ca_adj: false,
            sequence: 0,
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// 绑定并启动接收循环。返回后可通过 [`Self::addr`] 取实际监听地址(测试用)。
    pub async fn start(&mut self) -> Result<(), Iec102SlaveError> {
        let bind = format!("{}:{}", self.config.bind_address, self.config.port);
        let listener = TcpListener::bind(bind.as_str())
            .await
            .map_err(|e| Iec102SlaveError::Bind(e.to_string()))?;
        let bound = listener.local_addr().map_err(|e| Iec102SlaveError::Bind(e.to_string()))?;
        *self.bounded.lock().unwrap() = Some(bound);

        self.shutdown.store(false, Ordering::SeqCst);
        let billing = self.billing.clone();
        let runtime = self.runtime.clone();
        let ca = self.config.common_address;
        let shutdown = self.shutdown.clone();
        let handle = tokio::spawn(async move {
            loop {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept().await {
                    Ok((stream, _addr)) => {
                        let billing = billing.clone();
                        let runtime = runtime.clone();
                        let shutdown = shutdown.clone();
                        tokio::spawn(async move {
                            handle_conn(stream, billing, runtime, ca, shutdown).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        });
        *self.handle.lock().unwrap() = Some(handle);
        Ok(())
    }

    /// 停止监听(abort 接受循环与已建立连接)。
    pub async fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.lock().unwrap().take() {
            h.abort();
        }
    }

    /// 实际监听地址(bind 后有效)。
    pub async fn addr(&self) -> Option<SocketAddr> {
        self.bounded.lock().unwrap().clone()
    }
}

/// 处理单个连接:STARTDT 握手 → 识别召唤命令 → 回送累计量。
async fn handle_conn(
    mut stream: TcpStream,
    billing: HashMap<u16, AccumulatedQuantity>,
    runtime: HashMap<u16, AccumulatedQuantity>,
    ca: u16,
    shutdown: Arc<AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    let mut ssn = 0u16; // 我方 N(S)
    let mut rsn = 0u16; // 我方 N(R) = 期望对端 N(S)
    let mut started = false;
    let mut buf = [0u8; 8192];
    let mut reassembly: Vec<u8> = Vec::with_capacity(65536);

    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => break,
            Err(_) => continue, // 空闲
        };
        if n == 0 {
            break; // 对端关闭
        }
        reassembly.extend_from_slice(&buf[..n]);

        // 粘包拆包。
        loop {
            if !reassembly.is_empty() && reassembly[0] != 0x68 {
                if let Some(idx) = reassembly.iter().position(|b| *b == 0x68) {
                    reassembly.drain(..idx);
                    continue;
                }
                reassembly.clear();
                break;
            }
            if reassembly.len() < 2 {
                break;
            }
            let frame_len = reassembly[1] as usize + 2;
            if reassembly.len() < frame_len {
                break;
            }
            let frame: Vec<u8> = reassembly.drain(..frame_len).collect();
            if handle_frame(&mut stream, &frame, &mut ssn, &mut rsn, &mut started, &billing, &runtime, ca).await {
                // 连接已要求关闭。
                break;
            }
        }
    }
}

/// 处理一帧,返回 true 表示应关闭连接。
async fn handle_frame(
    stream: &mut TcpStream,
    frame: &[u8],
    ssn: &mut u16,
    rsn: &mut u16,
    started: &mut bool,
    billing: &HashMap<u16, AccumulatedQuantity>,
    runtime: &HashMap<u16, AccumulatedQuantity>,
    ca: u16,
) -> bool {
    if frame.len() < 6 || frame[0] != 0x68 {
        return false;
    }
    let ctrl1 = frame[2];
    // U 帧(STARTDT/STOPDT/TESTFR)。
    if ctrl1 & 0x03 == 0x03 {
        match ctrl1 {
            0x07 => { // STARTDT ACT
                *started = true;
                let _ = stream.write_all(&[0x68, 0x04, 0x0B, 0x00, 0x00, 0x00]).await;
            }
            0x13 => { // STOPDT ACT
                *started = false;
                let _ = stream.write_all(&[0x68, 0x04, 0x23, 0x00, 0x00, 0x00]).await;
            }
            0x43 => { // TESTFR ACT → CON
                let _ = stream.write_all(&[0x68, 0x04, 0x83, 0x00, 0x00, 0x00]).await;
            }
            _ => {}
        }
        return false;
    }
    // S 帧:仅更新我方 N(R)。
    if ctrl1 & 0x01 == 0x01 {
        let peer_nr = (u16::from_le_bytes([frame[4], frame[5]]) >> 1) & 0x7FFF;
        let _ = peer_nr; // 步骤2 不做 K-W 窗口硬化,仅作占位。
        return false;
    }
    // I 帧:解码召唤命令 → 回送累计量。
    if ctrl1 & 0x01 == 0x00 {
        if !*started {
            return false; // STARTDT 前不收 I 帧。
        }
        match decode_iec102_frame(frame) {
            Ok(parsed) => {
                *rsn = (parsed.peer_send_seq + 1) & 0x7FFF;
                let (resp_type, counters) = match parsed.asdu.type_id {
                    Iec102TypeId::CCiNa2 => (Iec102TypeId::MItTa2, billing), // 计费
                    Iec102TypeId::CCiNi2 => (Iec102TypeId::MItTg2, runtime), // 运行
                    _ => return false,
                };
                let objects: Vec<Iec102Object> =
                    counters.values().map(|q| Iec102Object::Accumulated(*q)).collect();
                if objects.is_empty() {
                    return false;
                }
                let resp = Iec102Asdu {
                    type_id: resp_type,
                    cause: 3, // 突发
                    common_address: ca,
                    sq: false,
                    objects,
                };
                let bytes = encode_iec102_frame(*ssn, *rsn, &resp);
                *ssn = (*ssn + 1) & 0x7FFF;
                let _ = stream.write_all(&bytes).await;
            }
            Err(_) => {}
        }
    }
    false
}

/// IEC102 从站错误。
#[derive(Debug, thiserror::Error)]
pub enum Iec102SlaveError {
    #[error("绑定失败: {0}")]
    Bind(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iec102::decode_iec102_frame;

    /// 按 0x68 长度字段读取一个完整 APDU。
    async fn read_apdu(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).await.unwrap();
        let fl = hdr[1] as usize + 2;
        let mut rest = vec![0u8; fl - 2];
        stream.read_exact(&mut rest).await.unwrap();
        let mut out = hdr.to_vec();
        out.extend_from_slice(&rest);
        out
    }

    /// 从站核验: STARTDT 握手 → C_CI_NA_2 召唤 → 回送 M_IT_TA_2 计费累计量。
    #[tokio::test]
    async fn slave_answers_billing_summons_with_m_it_ta_2() {
        let mut server = Iec102SlaveServer::new(Iec102SlaveConfig {
            bind_address: "127.0.0.1".into(),
            port: 0,
            common_address: 1,
        });
        server.start().await.unwrap();
        let addr = server.addr().await.unwrap();

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        // STARTDT ACT → CON。
        stream.write_all(&[0x68, 0x04, 0x07, 0x00, 0x00, 0x00]).await.unwrap();
        let con = read_apdu(&mut stream).await;
        assert_eq!(&con[..6], &[0x68, 0x04, 0x0B, 0x00, 0x00, 0x00], "应收到 STARTDT CON");

        // 下发 C_CI_NA_2 召唤。
        let req = Iec102Asdu {
            type_id: Iec102TypeId::CCiNa2,
            cause: 6,
            common_address: 1,
            sq: false,
            objects: vec![Iec102Object::Command { rri: 0 }],
        };
        let frame = encode_iec102_frame(0, 0, &req);
        stream.write_all(&frame).await.unwrap();

        // 读回响应 → 解码 → M_IT_TA_2 计费累计量,含 RRI=258 值=12345。
        let resp = read_apdu(&mut stream).await;
        let parsed = decode_iec102_frame(&resp).unwrap();
        assert_eq!(parsed.asdu.type_id, Iec102TypeId::MItTa2);
        assert_eq!(parsed.asdu.common_address, 1);
        let mut got = false;
        for obj in &parsed.asdu.objects {
            if let Iec102Object::Accumulated(q) = obj {
                if q.rri == 258 {
                    assert_eq!(q.value, 12345);
                    assert_eq!(q.value_bytes, 4);
                    got = true;
                }
            }
        }
        assert!(got, "应收到 RRI=258 的计费累计量");

        server.stop().await;
    }

    /// 从站核验: C_CI_NI_2 召唤 → 回送 M_IT_TG_2 运行累计量。
    #[tokio::test]
    async fn slave_answers_runtime_summons_with_m_it_tg_2() {
        let mut server = Iec102SlaveServer::new(Iec102SlaveConfig {
            bind_address: "127.0.0.1".into(),
            port: 0,
            common_address: 1,
        });
        server.start().await.unwrap();
        let addr = server.addr().await.unwrap();

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(&[0x68, 0x04, 0x07, 0x00, 0x00, 0x00]).await.unwrap();
        let con = read_apdu(&mut stream).await;
        assert_eq!(con[2], 0x0B, "应收到 STARTDT CON");

        let req = Iec102Asdu {
            type_id: Iec102TypeId::CCiNi2,
            cause: 6,
            common_address: 1,
            sq: false,
            objects: vec![Iec102Object::Command { rri: 0 }],
        };
        let frame = encode_iec102_frame(0, 0, &req);
        stream.write_all(&frame).await.unwrap();

        let resp = read_apdu(&mut stream).await;
        let parsed = decode_iec102_frame(&resp).unwrap();
        assert_eq!(parsed.asdu.type_id, Iec102TypeId::MItTg2, "运行累计量召唤应回 M_IT_TG_2");
        let rri258 = parsed.asdu.objects.iter().find_map(|o| match o {
            Iec102Object::Accumulated(q) if q.rri == 258 => Some(q),
            _ => None,
        });
        assert_eq!(rri258.map(|q| q.value), Some(5678));

        server.stop().await;
    }
}

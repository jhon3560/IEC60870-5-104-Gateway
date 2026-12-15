//! IEC 60870-5-102 **标准链路层(FT1.2)** 从站模拟器 —— 电表/ERTU 侧。
//!
//! 与 [`crate::iec102_slave`] 的区别:`iec102_slave` 走的是「102 ASDU 套 104 APCI」
//! 的历史方言(0x68 + 4 字节控制域 + STARTDT)。本模块实现**标准 FT1.2**:
//!
//! ```text
//! 主站 → 表计  复位远方链路      固定帧 10 C A CS 16      (FC=0)
//! 表计 → 主站  确认              E5
//! 主站 → 表计  请求链路状态      固定帧 FC=9               → 表计回 固定帧 FC=11
//! 主站 → 表计  发送召唤命令      可变帧 FC=3 + ASDU(C_CI_NA_2) → 表计回 E5
//! 主站 → 表计  请求 1 级数据      固定帧 FC=10              → 表计回 可变帧 FC=8 + ASDU(ACD 表明还有)
//! 主站 → 表计  请求 2 级数据      固定帧 FC=11              → 无数据回 固定帧 FC=9
//! ```
//!
//! 传输层为 TCP(FT1.2 over TCP: 帧内容与串口 FT1.2 完全一致,只是链路换成 TCP),
//! 便于在没有串口/电表的机器上做端到端联调。

use crate::ft12::{self, fc, CTRL_ACD, CTRL_FCV};
use crate::iec102::{
    decode_iec102_asdu, AccumulatedQuantity, Iec102Asdu, Iec102Object, Iec102TypeId,
};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// FT1.2 从站配置。
#[derive(Debug, Clone)]
pub struct Iec102Ft12SlaveConfig {
    pub bind_address: String,
    pub port: u16,
    /// ASDU 公共地址(表计地址)。
    pub common_address: u16,
    /// FT1.2 链路地址(1 字节, 0..=254)。
    pub link_address: u8,
}

impl Default for Iec102Ft12SlaveConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0".into(),
            port: 2405,
            common_address: 1,
            link_address: 1,
        }
    }
}

/// FT1.2 从站错误。
#[derive(Debug, thiserror::Error)]
pub enum Iec102Ft12SlaveError {
    #[error("绑定失败: {0}")]
    Bind(String),
}

/// IEC102 FT1.2 从站模拟器。
pub struct Iec102Ft12SlaveServer {
    config: Iec102Ft12SlaveConfig,
    /// 计费累计量(rri → 对象), C_CI_NA_2 召唤时回送 M_IT_TA_2。
    billing: HashMap<u16, AccumulatedQuantity>,
    /// 运行累计量, C_CI_NI_2 召唤时回送 M_IT_TG_2。
    runtime: HashMap<u16, AccumulatedQuantity>,
    shutdown: Arc<AtomicBool>,
    bounded: Arc<Mutex<Option<SocketAddr>>>,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Iec102Ft12SlaveServer {
    pub fn new(config: Iec102Ft12SlaveConfig) -> Self {
        let now = Some(chrono::Utc::now());
        let mut billing = HashMap::new();
        billing.insert(
            258,
            AccumulatedQuantity {
                rri: 258, value: 12345, value_bytes: 4, iv: false, cy: false,
                ca_adj: false, sequence: 0, timestamp: now,
            },
        );
        let mut runtime = HashMap::new();
        runtime.insert(
            258,
            AccumulatedQuantity {
                rri: 258, value: 5678, value_bytes: 4, iv: false, cy: false,
                ca_adj: false, sequence: 0, timestamp: now,
            },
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

    pub fn add_billing_counter(&mut self, rri: u16, value: u32, value_bytes: u8) {
        self.billing.insert(rri, self.mk_count(rri, value, value_bytes));
    }

    pub fn add_runtime_counter(&mut self, rri: u16, value: u32, value_bytes: u8) {
        self.runtime.insert(rri, self.mk_count(rri, value, value_bytes));
    }

    fn mk_count(&self, rri: u16, value: u32, value_bytes: u8) -> AccumulatedQuantity {
        AccumulatedQuantity {
            rri, value, value_bytes, iv: false, cy: false, ca_adj: false,
            sequence: 0, timestamp: Some(chrono::Utc::now()),
        }
    }

    pub async fn start(&mut self) -> Result<(), Iec102Ft12SlaveError> {
        let bind = format!("{}:{}", self.config.bind_address, self.config.port);
        let listener = TcpListener::bind(bind.as_str())
            .await
            .map_err(|e| Iec102Ft12SlaveError::Bind(e.to_string()))?;
        let bound = listener.local_addr().map_err(|e| Iec102Ft12SlaveError::Bind(e.to_string()))?;
        *self.bounded.lock().unwrap() = Some(bound);
        self.shutdown.store(false, Ordering::SeqCst);
        let billing = self.billing.clone();
        let runtime = self.runtime.clone();
        let cfg = self.config.clone();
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
                        let cfg = cfg.clone();
                        tokio::spawn(async move {
                            handle_conn(stream, billing, runtime, cfg, shutdown).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        });
        *self.handle.lock().unwrap() = Some(handle);
        Ok(())
    }

    pub async fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.lock().unwrap().take() {
            h.abort();
        }
    }

    /// 实际监听地址(bind 后有效)。
    pub async fn addr(&self) -> Option<SocketAddr> {
        *self.bounded.lock().unwrap()
    }
}

/// 单连接处理:收 FT1.2 帧 → 按功能码应答。
async fn handle_conn(
    mut stream: TcpStream,
    billing: HashMap<u16, AccumulatedQuantity>,
    runtime: HashMap<u16, AccumulatedQuantity>,
    cfg: Iec102Ft12SlaveConfig,
    shutdown: Arc<AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut read_buf = [0u8; 512];
    // 1 级数据待取队列(召唤命令产生的 ASDU 应答)。
    let mut pending: VecDeque<Iec102Asdu> = VecDeque::new();
    // 从动站帧控制域:PRM=0, DIR=0。
    let secondary_ctrl = |fc_code: u8, acd: bool| -> u8 {
        fc_code | if acd { CTRL_ACD } else { 0 }
    };

    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_millis(300), stream.read(&mut read_buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(_)) => break,
            Err(_) => continue, // 空闲
        };
        buf.extend_from_slice(&read_buf[..n]);
        for frame in ft12::extract_frames(&mut buf) {
            // 只处理启动站(主站)发来的帧。
            if !frame.is_primary() {
                continue;
            }
            let Some(addr) = frame.addr() else { continue };
            if addr != cfg.link_address && addr != 255 {
                continue; // 不是发给本站的
            }
            let Some(fc_code) = frame.fc() else { continue };
            match fc_code {
                fc::RESET_REMOTE_LINK | fc::RESET_USER_PROCESS => {
                    pending.clear();
                    let _ = stream.write_all(&ft12::encode_single_ack()).await;
                }
                fc::TEST_LINK => {
                    let _ = stream.write_all(&ft12::encode_single_ack()).await;
                }
                fc::REQUEST_LINK_STATUS => {
                    let f = ft12::encode_fixed(secondary_ctrl(fc::LINK_STATUS, false), cfg.link_address);
                    let _ = stream.write_all(&f).await;
                }
                fc::REQUEST_CLASS1 | fc::REQUEST_ACCESS => {
                    match pending.pop_front() {
                        Some(asdu) => {
                            let more = !pending.is_empty();
                            let ctrl = secondary_ctrl(fc::USER_DATA, more);
                            if let Ok(bytes) = crate::iec102::encode_iec102_ft12(
                                ctrl, cfg.link_address, &asdu,
                            ) {
                                let _ = stream.write_all(&bytes).await;
                            }
                        }
                        None => {
                            // 无所请求的用户数据(固定帧, ACD=0)。
                            let f = ft12::encode_fixed(secondary_ctrl(fc::NO_USER_DATA, false), cfg.link_address);
                            let _ = stream.write_all(&f).await;
                        }
                    }
                }
                fc::REQUEST_CLASS2 => {
                    // 本站无 2 级数据。
                    let f = ft12::encode_fixed(secondary_ctrl(fc::NO_USER_DATA, false), cfg.link_address);
                    let _ = stream.write_all(&f).await;
                }
                fc::SEND_CONFIRM | fc::SEND_NO_REPLY => {
                    // 用户数据(召唤命令等)。
                    let user = frame.user();
                    match decode_iec102_asdu(user) {
                        Ok(asdu) => {
                            let reply: Option<Iec102Asdu> = match asdu.type_id {
                                Iec102TypeId::CCiNa2 => Some(Iec102Asdu {
                                    type_id: Iec102TypeId::MItTa2,
                                    cause: 3, // 突发
                                    common_address: cfg.common_address,
                                    sq: false,
                                    objects: billing
                                        .values()
                                        .map(|q| Iec102Object::Accumulated(*q))
                                        .collect(),
                                }),
                                Iec102TypeId::CCiNi2 => Some(Iec102Asdu {
                                    type_id: Iec102TypeId::MItTg2,
                                    cause: 3,
                                    common_address: cfg.common_address,
                                    sq: false,
                                    objects: runtime
                                        .values()
                                        .map(|q| Iec102Object::Accumulated(*q))
                                        .collect(),
                                }),
                                _ => None,
                            };
                            if let Some(r) = reply {
                                if !r.objects.is_empty() {
                                    pending.push_back(r);
                                }
                            }
                            if fc_code == fc::SEND_CONFIRM {
                                // 肯定确认;召唤数据随后由主站的 1 级数据请求取走。
                                let _ = stream.write_all(&ft12::encode_single_ack()).await;
                            }
                        }
                        Err(_) => {
                            if fc_code == fc::SEND_CONFIRM {
                                // 否定确认。
                                let f = ft12::encode_fixed(
                                    secondary_ctrl(fc::NACK, false) | CTRL_FCV,
                                    cfg.link_address,
                                );
                                let _ = stream.write_all(&f).await;
                            }
                        }
                    }
                }
                _ => {
                    // 其他功能码: 忽略(真实表计会回否定确认)。
                    if fc_code == fc::SEND_CONFIRM {
                        let f = ft12::encode_fixed(secondary_ctrl(fc::NACK, false), cfg.link_address);
                        let _ = stream.write_all(&f).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ft12::{encode_fixed, encode_variable, Ft12Frame, CTRL_DIR, CTRL_PRM};
    use crate::iec102::{encode_iec102_asdu, Iec102Asdu, Iec102Object, Iec102TypeId};

    async fn read_frame(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Ft12Frame> {
        let mut tmp = [0u8; 512];
        for _ in 0..20 {
            if let Ok(Some((f, used))) = ft12::parse_frame(buf) {
                buf.drain(..used);
                return Some(f);
            }
            match tokio::time::timeout(Duration::from_millis(200), stream.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        None
    }

    /// 端到端: 复位链路 → E5;发送 C_CI_NA_2 → E5;请求 1 级数据 → M_IT_TA_2(ACD=0);
    /// 再请求 → 无数据(FC=9)。
    #[tokio::test]
    async fn ft12_slave_serves_billing_counters() {
        let mut server = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
            bind_address: "127.0.0.1".into(),
            port: 0,
            common_address: 1,
            link_address: 5,
        });
        server.add_billing_counter(300, 999, 4);
        server.start().await.unwrap();
        let addr = server.addr().await.unwrap();

        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut buf = Vec::new();
        let dir_prm = CTRL_DIR | CTRL_PRM;

        // 复位链路 → E5
        s.write_all(&encode_fixed(dir_prm | fc::RESET_REMOTE_LINK, 5)).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut buf).await, Some(Ft12Frame::SingleAck));

        // 发送召唤命令(C_CI_NA_2)
        let cmd = Iec102Asdu {
            type_id: Iec102TypeId::CCiNa2,
            cause: 6,
            common_address: 1,
            sq: false,
            objects: vec![Iec102Object::Command { rri: 0 }],
        };
        let body = encode_iec102_asdu(&cmd);
        let frame = encode_variable(dir_prm | CTRL_FCV | fc::SEND_CONFIRM, 5, &body).unwrap();
        s.write_all(&frame).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut buf).await, Some(Ft12Frame::SingleAck));

        // 请求 1 级数据 → 可变帧 M_IT_TA_2(2 个计费累计量: 默认 258 + 新增 300)
        s.write_all(&encode_fixed(dir_prm | fc::REQUEST_CLASS1, 5)).await.unwrap();
        let f = read_frame(&mut s, &mut buf).await.expect("应收到数据帧");
        let Ft12Frame::Variable { ctrl, addr: a, user } = &f else {
            panic!("应为可变帧, 实际 {f:?}");
        };
        assert_eq!(*a, 5);
        assert_eq!(ctrl & CTRL_PRM, 0, "从动站帧 PRM 应为 0");
        assert_eq!(ctrl & 0x0F, fc::USER_DATA);
        let asdu = decode_iec102_asdu(user).unwrap();
        assert_eq!(asdu.type_id, Iec102TypeId::MItTa2);
        assert_eq!(asdu.objects.len(), 2, "应含 258 与 300 两个累计量");

        // 再请求 1 级数据 → 无数据(固定帧 FC=9)
        s.write_all(&encode_fixed(dir_prm | fc::REQUEST_CLASS1, 5)).await.unwrap();
        let f = read_frame(&mut s, &mut buf).await.expect("应收到无数据帧");
        match f {
            Ft12Frame::Fixed { ctrl, .. } => assert_eq!(ctrl & 0x0F, fc::NO_USER_DATA),
            other => panic!("应为固定帧, 实际 {other:?}"),
        }

        let _ = server.stop().await;
    }

    /// 链路状态请求 → 固定帧 FC=11。
    #[tokio::test]
    async fn ft12_slave_reports_link_status() {
        let mut server = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
            bind_address: "127.0.0.1".into(),
            port: 0,
            common_address: 1,
            link_address: 1,
        });
        server.start().await.unwrap();
        let addr = server.addr().await.unwrap();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut buf = Vec::new();
        s.write_all(&encode_fixed(CTRL_DIR | CTRL_PRM | fc::REQUEST_LINK_STATUS, 1)).await.unwrap();
        let f = read_frame(&mut s, &mut buf).await.unwrap();
        match f {
            Ft12Frame::Fixed { ctrl, addr } => {
                assert_eq!(addr, 1);
                assert_eq!(ctrl & CTRL_PRM, 0);
                assert_eq!(ctrl & 0x0F, fc::LINK_STATUS);
            }
            other => panic!("应为固定帧, 实际 {other:?}"),
        }
        let _ = server.stop().await;
    }
}

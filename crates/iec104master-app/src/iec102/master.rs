//! IEC102 主站驱动。复用 IEC104 的 APCI 传输(0x68 封装 / I/S/U 帧 / 序号 / STARTDT /
//! K-W 窗口 / T0-T3),仅 ASDU 层按 IEC102 语义处理。

use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::iec102::{
    decode_iec102_frame, encode_iec102_frame, Iec102Asdu, Iec102Error, Iec102Object, Iec102TypeId,
};
use iec104sim_core::master::{MasterError, MasterState, ProtocolState, SharedReceivedData};
use iec104sim_core::types::{AsduTypeId, QualityFlags};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, tcp::OwnedReadHalf, tcp::OwnedWriteHalf};
use tokio::sync::watch;

/// IEC102 主站配置(复用 IEC104 的协议时标参数)。
#[derive(Debug, Clone)]
pub struct Iec102Config {
    pub target_address: String,
    pub port: u16,
    pub common_address: u16,
    /// t0: 连接建立超时(秒)。
    pub t0: u32,
    /// t1: 等待已发 I 帧 ACK 或 TESTFR_CON 超时(秒)。
    pub t1: u32,
    /// t2: 收到 I 帧后延迟发 S 帧 ACK 超时(秒)。
    pub t2: u32,
    /// t3: 空闲超时发送 TESTFR_ACT(秒)。
    pub t3: u32,
    /// k: 未确认已发 I 帧上限。
    pub k: u16,
    /// w: 收到 I 帧数达到即强制发 S 帧 ACK。
    pub w: u16,
}

const STARTDT_ACT: [u8; 6] = [0x68, 0x04, 0x07, 0x00, 0x00, 0x00];
const TESTFR_ACT: [u8; 6] = [0x68, 0x04, 0x43, 0x00, 0x00, 0x00];
const STARTDT_CON: [u8; 6] = [0x68, 0x04, 0x0B, 0x00, 0x00, 0x00];
const STOPDT_ACT: [u8; 6] = [0x68, 0x04, 0x13, 0x00, 0x00, 0x00];
const TESTFR_CON: [u8; 6] = [0x68, 0x04, 0x83, 0x00, 0x00, 0x00];

struct Iec102Inner {
    config: Iec102Config,
    received_data: SharedReceivedData,
    state_tx: watch::Sender<MasterState>,
    /// 发送半部(TCP)。接收半部交给后台收包任务。
    write: tokio::sync::Mutex<Option<OwnedWriteHalf>>,
    /// 停止标志(disconnect/收包循环退出)。
    stop_flag: AtomicBool,
    recv_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 协议状态(SSN/RSN/startdt_acked/时标)。
    protocol: Mutex<ProtocolState>,
    /// 最早一个未确认 I 帧的发送时刻(仅当 pending_acks 非空时有效;0 = 无)。
    /// 用于 t1("等待已发 I 帧确认超时")判定。锁序: protocol → unacked_since。
    unacked_since: Mutex<Option<std::time::Instant>>,
}

/// IEC102 主站驱动。
pub struct Iec102Master {
    inner: Arc<Iec102Inner>,
}

impl Iec102Master {
    pub fn new(config: Iec102Config) -> Self {
        let (state_tx, _) = watch::channel(MasterState::Disconnected);
        let protocol = ProtocolState::new(
            Duration::from_secs(config.t1.max(1) as u64),
            Duration::from_secs(config.t2.max(1) as u64),
            Duration::from_secs(config.t3.max(1) as u64),
            config.k.max(1),
            config.w.max(1),
        );
        Self {
            inner: Arc::new(Iec102Inner {
                config,
                received_data: SharedReceivedData::default(),
                state_tx,
                write: tokio::sync::Mutex::new(None),
                stop_flag: AtomicBool::new(false),
                recv_handle: Mutex::new(None),
                protocol: Mutex::new(protocol),
                unacked_since: Mutex::new(None),
            }),
        }
    }

    /// 把一条 I 帧 APDU 解码并写入 received_data(KWH 类点)。
    /// 供单元测试直接喂帧(不经过网络)。
    pub async fn handle_apdu(&self, bytes: &[u8]) -> Result<Iec102Asdu, Iec102Error> {
        store_frame(&self.inner, bytes).await
    }
}

impl ProtocolMaster for Iec102Master {
    fn state(&self) -> MasterState {
        *self.inner.state_tx.borrow()
    }

    fn subscribe_state(&self) -> watch::Receiver<MasterState> {
        self.inner.state_tx.subscribe()
    }

    fn is_initialized(&self) -> bool {
        self.inner.protocol.lock().map(|p| p.startdt_acked).unwrap_or(false)
    }

    fn received_data(&self) -> &SharedReceivedData {
        &self.inner.received_data
    }

    fn connect(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if *inner.state_tx.borrow() == MasterState::Connected {
                return Err(MasterError::AlreadyConnected);
            }
            inner.state_tx.send_replace(MasterState::Connecting);
            let addr = format!("{}:{}", inner.config.target_address, inner.config.port);
            let timeout = Duration::from_secs(inner.config.t0.max(1) as u64);
            let stream = tokio::time::timeout(
                timeout,
                TcpStream::connect(addr.as_str()),
            )
            .await
            .map_err(|_| MasterError::ConnectionError("连接超时".into()))?
            .map_err(|e| MasterError::ConnectionError(format!("连接失败: {e}")))?;
            stream.set_nodelay(true).ok();

            // STARTDT ACT。
            let (mut r, mut w) = stream.into_split();
            w.write_all(&STARTDT_ACT).await
                .map_err(|e| MasterError::ConnectionError(format!("发送 STARTDT 失败: {e}")))?;

            // 等待 STARTDT CON。
            inner.stop_flag.store(false, Ordering::SeqCst);
            {
                let mut p = inner.protocol.lock().unwrap();
                *p = ProtocolState::new(
                    Duration::from_secs(inner.config.t1.max(1) as u64),
                    Duration::from_secs(inner.config.t2.max(1) as u64),
                    Duration::from_secs(inner.config.t3.max(1) as u64),
                    inner.config.k.max(1),
                    inner.config.w.max(1),
                );
            }
            let mut buf = [0u8; 1024];
            let deadline = tokio::time::Instant::now() + timeout;
            let mut acked = false;
            // 残留字节:STARTDT CON 之后的同段数据(如 M_EI_NA_2 / 首个 I 帧)必须
            // 原样交给收包循环 —— 旧实现只做 windows(6) 匹配后整段丢弃。
            let mut pending: Vec<u8> = Vec::new();
            while !acked {
                if tokio::time::Instant::now() >= deadline {
                    return Err(MasterError::ConnectionError("等待 STARTDT CON 超时".into()));
                }
                let n = match tokio::time::timeout(Duration::from_millis(100), r.read(&mut buf)).await {
                    Ok(Ok(n)) => n,
                    Ok(Err(e)) => {
                        return Err(MasterError::ConnectionError(format!("读失败: {e}")));
                    }
                    Err(_) => continue, // 读超时: 继续等待 CON
                };
                if n == 0 {
                    return Err(MasterError::ConnectionError("连接被对端关闭".into()));
                }
                pending.extend_from_slice(&buf[..n]);
                let mut pos = 0usize;
                let mut con_end: Option<usize> = None;
                while pos + 2 <= pending.len() {
                    if pending[pos] != 0x68 {
                        pos += 1;
                        continue;
                    }
                    let flen = pending[pos + 1] as usize + 2;
                    if pending.len() < pos + flen {
                        break;
                    }
                    if &pending[pos..pos + flen] == &STARTDT_CON {
                        con_end = Some(pos + flen);
                        break;
                    }
                    pos += flen;
                }
                if let Some(end) = con_end {
                    pending.drain(..end);
                    acked = true;
                }
            }
            inner.protocol.lock().unwrap().startdt_acked = true;
            *inner.write.lock().await = Some(w);
            inner.state_tx.send_replace(MasterState::Connected);

            // 后台收包循环。
            let recv_shared = inner.clone();
            let handle = tokio::spawn(async move { receive_loop(recv_shared, r, pending).await });
            *inner.recv_handle.lock().unwrap() = Some(handle);
            Ok(())
        })
    }

    fn disconnect(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.stop_flag.store(true, Ordering::SeqCst);
            if let Some(h) = inner.recv_handle.lock().unwrap().take() {
                h.abort();
            }
            if let Ok(mut p) = inner.protocol.lock() {
                p.startdt_acked = false;
            }
            if let Some(mut w) = inner.write.lock().await.take() {
                let _ = w.write_all(&STOPDT_ACT).await;
            }
            inner.state_tx.send_replace(MasterState::Disconnected);
            Ok(())
        })
    }

    fn refresh_all(
        &self,
        ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            // C_CI_NA_2: 读最老积分周期计费累计量。
            send_command(&inner, Iec102TypeId::CCiNa2, ca).await
        })
    }

    fn refresh_counters(
        &self,
        ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            // C_CI_NI_2: 读最老积分周期运行累计量。
            send_command(&inner, Iec102TypeId::CCiNi2, ca).await
        })
    }

    fn sync_clock(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { Err(MasterError::SendError("IEC102 无时钟同步命令".into())) })
    }

    fn send_control(
        &self,
        _kind: String,
        _ioa: u32,
        _value: f64,
        _select: bool,
        _qu: u8,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        Box::pin(async move { Err(MasterError::SendError("IEC102 无遥控命令".into())) })
    }
}

/// 后台收包循环: 0x68 粘包拆包 → STARTDT CON / TESTFR / I 帧(累计量)。
async fn receive_loop(inner: Arc<Iec102Inner>, mut r: OwnedReadHalf, initial: Vec<u8>) {
    let mut reasm = Vec::with_capacity(65536);
    reasm.extend_from_slice(&initial);
    let mut buf = [0u8; 8192];
    loop {
        if inner.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_millis(500), r.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => {
                inner.state_tx.send_replace(MasterState::Disconnected);
                break;
            }
            Err(_) => {
                // 空闲: 驱动 t2 延迟确认 / t3 心跳 / t1 断链判定。
                if !tick_idle(&inner).await {
                    break;
                }
                continue;
            }
        };
        if n == 0 {
            inner.state_tx.send_replace(MasterState::Disconnected);
            break;
        }
        reasm.extend_from_slice(&buf[..n]);
        // 拆包。
        loop {
            // 丢弃非 0x68 前缀。
            if !reasm.is_empty() && reasm[0] != 0x68 {
                if let Some(idx) = reasm.iter().position(|b| *b == 0x68) {
                    reasm.drain(..idx);
                    continue;
                }
                reasm.clear();
                break;
            }
            if reasm.len() < 2 {
                break;
            }
            let frame_len = reasm[1] as usize + 2;
            if reasm.len() < frame_len {
                break;
            }
            let frame: Vec<u8> = reasm.drain(..frame_len).collect();
            process_frame(&inner, &frame).await;
        }
    }
    // 收包循环退出(对端关闭/读错/t1 超时): STARTDT 状态随链路失效复位,
    // 否则崩溃后 supervisor/查询仍把链路当"已初始化"。
    if let Ok(mut p) = inner.protocol.lock() {
        p.startdt_acked = false;
    }
}

/// 处理一帧(U/S/I)。
///
/// 2026-12 审计修复:旧实现只认 STARTDT CON(0x0B)与 TESTFR ACT(0x43),
/// 对 TESTFR CON(0x83)与 S 帧直接忽略 —— 导致 t3 心跳后 t1 到点误判断链,
/// 且对端仅用 S 帧确认 I 帧时 pending_acks 永不释放(k 窗口满)。
async fn process_frame(inner: &Arc<Iec102Inner>, frame: &[u8]) {
    if frame.len() < 6 || frame[0] != 0x68 {
        return;
    }
    let ctrl1 = frame[2];
    // 任何合法帧都证明对端在线:刷新 last_rx 并清除 TESTFR 等待(TESTFR CON 也在此消化)。
    if let Ok(mut p) = inner.protocol.lock() {
        p.last_rx = std::time::Instant::now();
        p.test_pending_deadline = None;
    }
    // U 帧: STARTDT / STOPDT / TESTFR。
    if ctrl1 & 0x03 == 0x03 {
        match ctrl1 {
            0x0B => {
                // STARTDT CON
                if let Ok(mut p) = inner.protocol.lock() {
                    p.startdt_acked = true;
                }
            }
            0x13 | 0x23 => {
                // STOPDT ACT / CON: 停止数据传输。
                if let Ok(mut p) = inner.protocol.lock() {
                    p.startdt_acked = false;
                }
            }
            0x43 => {
                // TESTFR ACT → 回 CON。
                if let Some(w) = inner.write.lock().await.as_mut() {
                    let _ = w.write_all(&TESTFR_CON).await;
                }
            }
            _ => {} // 0x83 TESTFR CON: 活性已在上方刷新
        }
        return;
    }
    // S 帧: 只承载对端 N(R),释放已确认的 I 帧(k 窗口)。
    if ctrl1 & 0x03 == 0x01 {
        let peer_nr = (((frame[4] as u16) >> 1) | ((frame[5] as u16) << 7)) & 0x7FFF;
        if let Ok(mut p) = inner.protocol.lock() {
            observe_peer_nr(&mut p, peer_nr);
            if p.pending_acks.is_empty() {
                *inner.unacked_since.lock().unwrap() = None;
            }
        }
        return;
    }
    // I 帧 → 解码累计量。
    if ctrl1 & 0x01 == 0x00 {
        if let Err(e) = store_frame(inner, frame).await {
            log::warn!("IEC102 解码失败: {}", e);
        }
    }
}

/// 对端 N(R) 确认: 弹出所有已被确认的未决 I 帧序号(忽略超前/越界的 N(R))。
fn observe_peer_nr(p: &mut ProtocolState, peer_nr: u16) {
    while let Some(&front) = p.pending_acks.front() {
        if front != peer_nr && (peer_nr.wrapping_sub(front) & 0x7FFF) < 0x4000 {
            p.pending_acks.pop_front();
        } else {
            break;
        }
    }
}

/// 解码一条 IEC102 I 帧并把累计量对象写入 received_data(KWH 类)。
async fn store_frame(inner: &Arc<Iec102Inner>, frame: &[u8]) -> Result<Iec102Asdu, Iec102Error> {
    let parsed = decode_iec102_frame(frame)?;
    let now = std::time::Instant::now();
    // 序号与确认(2026-12 审计 E2):旧实现从不回 S 帧、也不做 t2 延迟确认,
    // 真实电表/ERTU 发满 k 帧后就会停发。这里做 V(R) 前进 + w/t2 确认 + 出队 ack。
    let mut ack_now: Option<u16> = None;
    if let Ok(mut p) = inner.protocol.lock() {
        p.last_rx = now;
        p.test_pending_deadline = None;
        if parsed.asdu.type_id == Iec102TypeId::MEiNa2 {
            p.initialized = true;
        }
        // 对端 N(R) → 释放我方 pending_acks(N(R) 超前于已发 N(S) 的忽略)。
        observe_peer_nr(&mut p, parsed.peer_recv_seq);
        if p.pending_acks.is_empty() {
            *inner.unacked_since.lock().unwrap() = None;
        }
        // V(R) 只前进(重复帧不回退,同 104 主站 M1)。
        let is_new = parsed.peer_send_seq == p.rsn
            || (parsed.peer_send_seq.wrapping_sub(p.rsn) & 0x7FFF) < 0x4000;
        if is_new {
            p.rsn = (parsed.peer_send_seq + 1) & 0x7FFF;
            p.unacked_received = p.unacked_received.saturating_add(1);
            if p.unacked_received >= p.w.max(1) {
                ack_now = Some(p.rsn);
                p.unacked_received = 0;
                p.pending_ack_deadline = None;
            } else if p.pending_ack_deadline.is_none() {
                p.pending_ack_deadline = Some(now + p.t2);
            }
        } else if p.pending_ack_deadline.is_none() {
            // 对端重传 = 它没收到确认:让 t2 兜底补一帧 S。
            p.pending_ack_deadline = Some(now + p.t2);
        }
    }
    if let Some(rsn) = ack_now {
        let _ = send_sframe(inner, rsn).await;
    }
    if parsed.asdu.type_id == Iec102TypeId::MEiNa2 {
        return Ok(parsed.asdu);
    }
    let ca = parsed.asdu.common_address;
    let mut rd = inner.received_data.write().await;
    for obj in &parsed.asdu.objects {
        if let Iec102Object::Accumulated(q) = obj {
            let dp = DataPoint {
                ioa: q.rri as u32,
                asdu_type: AsduTypeId::MItNa1,
                value: DataPointValue::IntegratedTotal {
                    value: q.value as i32,
                    carry: q.cy,
                    sequence: q.sequence,
                    adjusted: q.ca_adj,
                },
                quality: if q.iv { QualityFlags::invalid() } else { QualityFlags::good() },
                timestamp: q.timestamp.or_else(|| Some(chrono::Utc::now())),
                update_seq: 0,
                test: false,
                group: 0,
            };
            rd.insert(ca, dp);
        }
    }
    Ok(parsed.asdu)
}

/// 等待 STARTDT CON(上限 t0 秒)。
async fn wait_startdt_con(inner: &Arc<Iec102Inner>) -> Result<(), MasterError> {
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(inner.config.t0.max(1) as u64);
    loop {
        if inner.protocol.lock().map(|p| p.startdt_acked).unwrap_or(false) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(MasterError::ConnectionError("等待 STARTDT CON 超时".into()));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 下发一条召唤命令(C_CI_*_2)。
async fn send_command(inner: &Arc<Iec102Inner>, command: Iec102TypeId, ca: u16) -> Result<(), MasterError> {
    wait_startdt_con(inner).await?;
    // 先拿写锁再分配序号:两个并发召唤命令不会各自取号后乱序上发
    // (2026-12 审计 E4)。I 帧顺带捎上最新 N(R) 并清掉待确认记号。
    let mut w = inner.write.lock().await;
    let w = w.as_mut().ok_or(MasterError::NotConnected)?;
    let (ssn, rsn) = {
        let mut p = inner.protocol.lock().unwrap();
        if p.pending_acks.len() >= p.k.max(1) as usize {
            return Err(MasterError::SendError(format!(
                "k 窗口已满({} 帧未确认)", p.pending_acks.len()
            )));
        }
        let ssn = p.ssn;
        let was_empty = p.pending_acks.is_empty();
        p.ssn = (p.ssn + 1) & 0x7FFF;
        p.pending_acks.push_back(ssn);
        if was_empty {
            *inner.unacked_since.lock().unwrap() = Some(std::time::Instant::now());
        }
        p.unacked_received = 0;
        p.pending_ack_deadline = None;
        (ssn, p.rsn)
    };
    let asdu = Iec102Asdu {
        type_id: command,
        cause: 6, // activation
        common_address: ca,
        sq: false,
        objects: vec![Iec102Object::Command { rri: 0 }],
    };
    let frame = encode_iec102_frame(ssn, rsn, &asdu);
    w.write_all(&frame).await.map_err(|e| MasterError::SendError(e.to_string()))?;
    Ok(())
}

/// 发送一帧 S(仅承载我方 N(R) 确认)。
async fn send_sframe(inner: &Arc<Iec102Inner>, rsn: u16) -> bool {
    let nr = (rsn << 1).to_le_bytes();
    let frame = [0x68u8, 0x04, 0x01, 0x00, nr[0], nr[1]];
    let mut w = inner.write.lock().await;
    match w.as_mut() {
        Some(w) => w.write_all(&frame).await.is_ok(),
        None => false,
    }
}

/// 空闲时的协议定时器:t2 延迟确认 / t3 TESTFR 心跳 / t1 断链判定。
/// 返回 false = 链路已死(应退出收包循环)。
async fn tick_idle(inner: &Arc<Iec102Inner>) -> bool {
    let now = std::time::Instant::now();
    let (ack, test, dead, dead_reason) = {
        let Ok(mut p) = inner.protocol.lock() else { return false };
        // t1: 已发 I 帧超过 t1 仍未收到 N(R) 确认 → 链路失效(标准 t1 语义)。
        let unacked_expired = !p.pending_acks.is_empty()
            && inner
                .unacked_since
                .lock()
                .unwrap()
                .map(|t| now.saturating_duration_since(t) >= p.t1)
                .unwrap_or(false);
        if unacked_expired {
            (None, false, true, Some("t1 超时:已发 I 帧未被确认"))
        } else if p.test_pending_deadline.map(|d| now >= d).unwrap_or(false) {
            (None, false, true, Some("t1 超时:TESTFR ACT 后对端无响应"))
        } else if let Some(d) = p.pending_ack_deadline {
            if now >= d {
                p.unacked_received = 0;
                p.pending_ack_deadline = None;
                (Some(p.rsn), false, false, None)
            } else {
                (None, false, false, None)
            }
        } else if p.test_pending_deadline.is_none()
            && now.saturating_duration_since(p.last_rx) >= p.t3
        {
            p.test_pending_deadline = Some(now + p.t1);
            (None, true, false, None)
        } else {
            (None, false, false, None)
        }
    };
    if dead {
        inner.state_tx.send_replace(MasterState::Disconnected);
        log::warn!(
            "IEC102 链路断开:{}",
            dead_reason.unwrap_or("t1 超时")
        );
        return false;
    }
    if let Some(rsn) = ack {
        let _ = send_sframe(inner, rsn).await;
    }
    if test {
        let mut w = inner.write.lock().await;
        if let Some(w) = w.as_mut() {
            let _ = w.write_all(&TESTFR_ACT).await;
        }
    }
    true
}

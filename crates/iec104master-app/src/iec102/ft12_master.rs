//! IEC 60870-5-102 **标准 FT1.2 链路层**主站驱动(电表/ERTU 侧对接)。
//!
//! 与 [`super::Iec102Master`](「102 ASDU 套 104 APCI」历史方言)的区别见
//! [`iec104sim_core::ft12`] 模块头:标准 102 的链路层是 FT1.2 ——
//! 固定帧/可变帧/E5 单字符确认、链路地址、8 位校验和、FCB 交替位、1/2 级数据轮询,
//! **没有** STARTDT/k-w/15 位序号滑窗。
//!
//! 链路流程(非平衡式,主站是启动站):
//! ```text
//! 复位远方链路(固定帧 FC=0) → 等 E5
//! 周期:请求 2 级数据(FC=11) → 可变帧数据 / 固定帧「无数据」(FC=9) / E5
//! 召唤:发送用户数据(可变帧 FC=3, FCB 交替) → 等 E5 → 请求 1 级数据(FC=10) 逐帧取到 ACD=0
//! ```
//!
//! 传输层支持 TCP(网关/DTU 常见做法,FT1.2 帧原样承载)与串口(RS-485)。

use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::ft12::{self, fc, Ft12Frame, CTRL_DIR, CTRL_FCB, CTRL_FCV, CTRL_PRM};
use iec104sim_core::iec102::{
    decode_iec102_asdu, encode_iec102_asdu, Iec102Asdu, Iec102Object, Iec102TypeId,
};
use iec104sim_core::master::{MasterError, MasterState, SharedReceivedData};
use iec104sim_core::types::{AsduTypeId, QualityFlags};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// FT1.2 传输目标。
#[derive(Debug, Clone)]
pub enum Ft12Target {
    /// FT1.2 over TCP(网关/DTU)。
    Tcp { host: String, port: u16 },
    /// 串口(RS-485)。
    Serial {
        path: String,
        baud: u32,
        data_bits: u8,
        stop_bits: u8,
        parity: String,
    },
}

/// FT1.2 主站配置。
#[derive(Debug, Clone)]
pub struct Iec102Ft12Config {
    pub target: Ft12Target,
    /// FT1.2 链路地址(1 字节二级站地址, 0..=254, 255=广播)。
    pub link_address: u8,
    /// ASDU 公共地址(表计地址)。
    pub common_address: u16,
    /// 2 级数据轮询周期。
    pub poll_interval: Duration,
    /// 单次等待确认/响应的超时。
    pub timeout: Duration,
    /// 复位链路 / 发送用户数据的重试次数。
    pub max_retries: u8,
    /// 一次 1 级数据轮询最多取多少帧(防对端 ACD 永置位导致死循环)。
    pub max_class1_frames: u8,
}

impl Default for Iec102Ft12Config {
    fn default() -> Self {
        Self {
            target: Ft12Target::Tcp { host: "127.0.0.1".into(), port: 2405 },
            link_address: 1,
            common_address: 1,
            poll_interval: Duration::from_secs(1),
            timeout: Duration::from_secs(1),
            max_retries: 3,
            max_class1_frames: 16,
        }
    }
}

/// FT1.2 传输层抽象(串口/TCP 共用)。
trait Ft12Transport: Send {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<usize>> + Send + 'a>>;
    fn write<'a>(
        &'a mut self,
        bytes: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>>;
}

impl Ft12Transport for tokio::net::TcpStream {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<usize>> + Send + 'a>> {
        Box::pin(async move { tokio::io::AsyncReadExt::read(self, buf).await })
    }
    fn write<'a>(
        &'a mut self,
        bytes: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(async move { tokio::io::AsyncWriteExt::write_all(self, &bytes).await })
    }
}

impl Ft12Transport for tokio_serial::SerialStream {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> Pin<Box<dyn Future<Output = std::io::Result<usize>> + Send + 'a>> {
        Box::pin(async move { tokio::io::AsyncReadExt::read(self, buf).await })
    }
    fn write<'a>(
        &'a mut self,
        bytes: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(async move { tokio::io::AsyncWriteExt::write_all(self, &bytes).await })
    }
}

struct Ft12Inner {
    config: Iec102Ft12Config,
    received_data: SharedReceivedData,
    state_tx: watch::Sender<MasterState>,
    stop_flag: AtomicBool,
    /// 召唤命令队列(`refresh_all` / `refresh_counters` 投递,轮询任务消费)。
    cmd_tx: Mutex<Option<mpsc::UnboundedSender<Iec102Asdu>>>,
    poll_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 链路是否已复位成功(is_initialized)。
    link_up: AtomicBool,
}

/// FT1.2 主站驱动。
pub struct Iec102Ft12Master {
    inner: Arc<Ft12Inner>,
}

impl Iec102Ft12Master {
    pub fn new(config: Iec102Ft12Config) -> Self {
        let (state_tx, _) = watch::channel(MasterState::Disconnected);
        Self {
            inner: Arc::new(Ft12Inner {
                config,
                received_data: SharedReceivedData::default(),
                state_tx,
                stop_flag: AtomicBool::new(false),
                cmd_tx: Mutex::new(None),
                poll_handle: Mutex::new(None),
                link_up: AtomicBool::new(false),
            }),
        }
    }

    /// 直接喂一帧 FT1.2 帧做解码入库(单测/诊断用,不走网络)。
    pub async fn handle_frame(&self, frame: &Ft12Frame) -> Option<Iec102Asdu> {
        store_frame_bytes(&self.inner, frame.user()).await
    }
}

/// 解析可变帧用户数据(一条 ASDU)并入库。
async fn store_frame_bytes(inner: &Arc<Ft12Inner>, user: &[u8]) -> Option<Iec102Asdu> {
    let asdu = decode_iec102_asdu(user).ok()?;
    store_asdu(inner, &asdu).await;
    Some(asdu)
}

/// 把累计量对象写入 received_data(KWH 类点)。
async fn store_asdu(inner: &Arc<Ft12Inner>, asdu: &Iec102Asdu) {
    if asdu.type_id == Iec102TypeId::MEiNa2 {
        // 初始化结束: 102 链路无额外状态需要维护(链路是否可用看复位链路结果)。
        return;
    }
    let ca = asdu.common_address;
    let mut items: Vec<DataPoint> = Vec::new();
    for obj in &asdu.objects {
        if let Iec102Object::Accumulated(q) = obj {
            items.push(DataPoint {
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
            });
        }
    }
    if items.is_empty() {
        return;
    }
    let mut rd = inner.received_data.write().await;
    for dp in items {
        rd.insert(ca, dp);
    }
}

impl ProtocolMaster for Iec102Ft12Master {
    fn state(&self) -> MasterState {
        *self.inner.state_tx.borrow()
    }

    fn subscribe_state(&self) -> watch::Receiver<MasterState> {
        self.inner.state_tx.subscribe()
    }

    fn is_initialized(&self) -> bool {
        self.inner.link_up.load(Ordering::SeqCst)
    }

    fn received_data(&self) -> &SharedReceivedData {
        &self.inner.received_data
    }

    fn connect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if *inner.state_tx.borrow() == MasterState::Connected {
                return Err(MasterError::AlreadyConnected);
            }
            inner.state_tx.send_replace(MasterState::Connecting);
            inner.stop_flag.store(false, Ordering::SeqCst);
            inner.link_up.store(false, Ordering::SeqCst);

            // 建立传输层。
            let io: Box<dyn Ft12Transport + Send> = match &inner.config.target {
                Ft12Target::Tcp { host, port } => {
                    let addr = format!("{}:{}", host, port);
                    let s = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(&addr))
                        .await
                        .map_err(|_| MasterError::ConnectionError("连接超时".into()))?
                        .map_err(|e| MasterError::ConnectionError(format!("连接失败: {e}")))?;
                    s.set_nodelay(true).ok();
                    Box::new(s)
                }
                Ft12Target::Serial { path, baud, data_bits, stop_bits, parity } => {
                    let bits = match data_bits {
                        5 => tokio_serial::DataBits::Five,
                        6 => tokio_serial::DataBits::Six,
                        7 => tokio_serial::DataBits::Seven,
                        _ => tokio_serial::DataBits::Eight,
                    };
                    let stop = if *stop_bits == 2 {
                        tokio_serial::StopBits::Two
                    } else {
                        tokio_serial::StopBits::One
                    };
                    let par = match parity.to_ascii_lowercase().as_str() {
                        "odd" | "o" => tokio_serial::Parity::Odd,
                        "even" | "e" => tokio_serial::Parity::Even,
                        _ => tokio_serial::Parity::None,
                    };
                    let builder = tokio_serial::new(path, *baud)
                        .data_bits(bits)
                        .stop_bits(stop)
                        .parity(par)
                        .flow_control(tokio_serial::FlowControl::None);
                    let s = tokio_serial::SerialStream::open(&builder)
                        .map_err(|e| MasterError::ConnectionError(format!("串口打开失败({path}): {e}")))?;
                    Box::new(s)
                }
            };

            let (tx, rx) = mpsc::unbounded_channel::<Iec102Asdu>();
            *inner.cmd_tx.lock().unwrap() = Some(tx);
            let i = inner.clone();
            let handle = tokio::spawn(async move { poll_loop(i, io, rx).await });
            *inner.poll_handle.lock().unwrap() = Some(handle);
            Ok(())
        })
    }

    fn disconnect(&mut self) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.stop_flag.store(true, Ordering::SeqCst);
            inner.link_up.store(false, Ordering::SeqCst);
            if let Some(h) = inner.poll_handle.lock().unwrap().take() {
                h.abort();
            }
            *inner.cmd_tx.lock().unwrap() = None;
            inner.state_tx.send_replace(MasterState::Disconnected);
            Ok(())
        })
    }

    fn refresh_all(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move { enqueue_command(&inner, Iec102TypeId::CCiNa2, ca) })
    }

    fn refresh_counters(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move { enqueue_command(&inner, Iec102TypeId::CCiNi2, ca) })
    }

    fn sync_clock(&self, _ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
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

fn enqueue_command(inner: &Arc<Ft12Inner>, ty: Iec102TypeId, ca: u16) -> Result<(), MasterError> {
    let asdu = Iec102Asdu {
        type_id: ty,
        cause: 6, // 激活
        common_address: ca,
        sq: false,
        objects: vec![Iec102Object::Command { rri: 0 }],
    };
    let tx = inner.cmd_tx.lock().unwrap().clone();
    match tx {
        Some(tx) => tx
            .send(asdu)
            .map_err(|_| MasterError::SendError("轮询任务已退出".into())),
        None => Err(MasterError::NotConnected),
    }
}

// ---------------------------------------------------------------------------
// 轮询/链路状态机
// ---------------------------------------------------------------------------

/// 读一帧(超时返回 None);非法首字节逐个丢弃以重同步。
async fn read_frame(
    io: &mut Box<dyn Ft12Transport + Send>,
    buf: &mut Vec<u8>,
    timeout: Duration,
) -> Option<Ft12Frame> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match ft12::parse_frame(buf) {
            Ok(Some((f, used))) => {
                buf.drain(..used);
                return Some(f);
            }
            Ok(None) => {}
            Err(_) => {
                if !buf.is_empty() {
                    buf.remove(0);
                    continue;
                }
            }
        }
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return None;
        }
        let mut tmp = [0u8; 256];
        match tokio::time::timeout(remain, io.read(&mut tmp)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
            Ok(Ok(n)) => buf.extend_from_slice(&tmp[..n]),
        }
    }
}

/// 判断一帧是否算"肯定确认"。
fn is_ack(frame: &Ft12Frame) -> bool {
    match frame {
        Ft12Frame::SingleAck => true,
        Ft12Frame::Fixed { ctrl, .. } => ctrl & CTRL_PRM == 0 && ctrl & 0x0F == fc::ACK,
        // 个别表计直接回链路状态或数据帧,都说明收到了。
        Ft12Frame::Variable { ctrl, .. } => {
            ctrl & CTRL_PRM == 0 && matches!(ctrl & 0x0F, fc::USER_DATA)
        }
    }
}

/// 主循环:复位链路 → 周期轮询 2 级 → 命令通道触发 1 级轮询。
async fn poll_loop(
    inner: Arc<Ft12Inner>,
    mut io: Box<dyn Ft12Transport + Send>,
    mut cmd_rx: mpsc::UnboundedReceiver<Iec102Asdu>,
) {
    let cfg = inner.config.clone();
    let mut buf: Vec<u8> = Vec::with_capacity(512);
    let mut fcb = false;
    let start_prm = CTRL_DIR | CTRL_PRM;

    // ---- 复位远方链路 ----
    let mut up = false;
    for attempt in 0..cfg.max_retries.max(1) {
        if inner.stop_flag.load(Ordering::SeqCst) {
            return;
        }
        buf.clear();
        let f = ft12::encode_fixed(start_prm | fc::RESET_REMOTE_LINK, cfg.link_address);
        if io.write(f.to_vec()).await.is_err() {
            log::warn!("IEC102-FT12 复位链路写失败(第 {} 次)", attempt + 1);
            continue;
        }
        match read_frame(&mut io, &mut buf, cfg.timeout).await {
            Some(frame) if is_ack(&frame) => {
                up = true;
                break;
            }
            other => {
                log::warn!("IEC102-FT12 复位链路未获确认(第 {} 次): {:?}", attempt + 1, other);
            }
        }
    }
    if !up {
        inner.state_tx.send_replace(MasterState::Error);
        log::warn!("IEC102-FT12 链路复位失败,放弃本次连接");
        return;
    }
    inner.link_up.store(true, Ordering::SeqCst);
    inner.state_tx.send_replace(MasterState::Connected);

    let mut tick = tokio::time::interval(cfg.poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await; // 跳过 immediate first tick

    loop {
        if inner.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        // 停止走 disconnect() 的 abort, 这里不必再开轮询支路。
        tokio::select! {
            _ = tick.tick() => {
                if !poll_class2(&inner, &mut io, &mut buf, &cfg).await {
                    break;
                }
            }
            maybe = cmd_rx.recv() => {
                match maybe {
                    Some(asdu) => {
                        if !send_user_data(&inner, &mut io, &mut buf, &cfg, &mut fcb, &asdu).await {
                            break;
                        }
                        if !drain_class1(&inner, &mut io, &mut buf, &cfg).await {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }
    inner.link_up.store(false, Ordering::SeqCst);
}

/// 退出前把状态置为 Disconnected(轮询任务结束 = 链路断开,由 supervisor 重连)。
fn mark_down(inner: &Arc<Ft12Inner>, why: &str) {
    log::warn!("IEC102-FT12 链路断开: {why}");
    inner.link_up.store(false, Ordering::SeqCst);
    inner.state_tx.send_replace(MasterState::Disconnected);
}

/// 请求 2 级数据(周期轮询)。返回 false = 链路应重连。
async fn poll_class2(
    inner: &Arc<Ft12Inner>,
    io: &mut Box<dyn Ft12Transport + Send>,
    buf: &mut Vec<u8>,
    cfg: &Iec102Ft12Config,
) -> bool {
    let f = ft12::encode_fixed(CTRL_DIR | CTRL_PRM | fc::REQUEST_CLASS2, cfg.link_address);
    if io.write(f.to_vec()).await.is_err() {
        mark_down(inner, "写请求失败");
        return false;
    }
    let mut acd = false;
    match read_frame(io, buf, cfg.timeout).await {
        None => {
            // 无响应:可能只是空闲/对端不支持 2 级轮询,不算断链。
            return true;
        }
        Some(Ft12Frame::Fixed { ctrl, .. }) => {
            let code = ctrl & 0x0F;
            if ctrl & CTRL_PRM == 0 && code == fc::LINK_STATUS {
                acd = ctrl & 0x20 != 0;
            }
        }
        Some(Ft12Frame::Variable { user, .. }) => {
            // 2 级数据的应答:直接解析 ASDU 入库。
            let _ = store_frame_bytes(inner, &user).await;
        }
        Some(Ft12Frame::SingleAck) => {}
    }
    if acd {
        return drain_class1(inner, io, buf, cfg).await;
    }
    true
}

/// 发送用户数据(可变帧, FCB 交替),等确认。
async fn send_user_data(
    _inner: &Arc<Ft12Inner>,
    io: &mut Box<dyn Ft12Transport + Send>,
    buf: &mut Vec<u8>,
    cfg: &Iec102Ft12Config,
    fcb: &mut bool,
    asdu: &Iec102Asdu,
) -> bool {
    let body = encode_iec102_asdu(asdu);
    for attempt in 0..cfg.max_retries.max(1) {
        *fcb = !*fcb;
        let ctrl = CTRL_DIR
            | CTRL_PRM
            | if *fcb { CTRL_FCB } else { 0 }
            | CTRL_FCV
            | fc::SEND_CONFIRM;
        let frame = match ft12::encode_variable(ctrl, cfg.link_address, &body) {
            Ok(f) => f,
            Err(e) => {
                log::warn!("IEC102-FT12 编码用户数据失败: {e}");
                return true;
            }
        };
        buf.clear();
        if io.write(frame).await.is_err() {
            log::warn!("IEC102-FT12 发送用户数据写失败(第 {} 次)", attempt + 1);
            continue;
        }
        match read_frame(io, buf, cfg.timeout).await {
            Some(f) if is_ack(&f) => return true,
            Some(f) => {
                // 否定确认(FC=1)也重试;其他帧忽略后继续等(下一轮读)。
                log::warn!(
                    "IEC102-FT12 用户数据未获确认(第 {} 次): fc={:?}",
                    attempt + 1,
                    f.fc()
                );
            }
            None => {
                log::warn!("IEC102-FT12 用户数据等确认超时(第 {} 次)", attempt + 1);
            }
        }
    }
    // 重试用尽:不直接断链(可能对端只是忙),但也不报错;下一次召唤会再试。
    true
}

/// 轮询 1 级数据直到对端无数据/ACD=0。返回 false = 链路应重连。
async fn drain_class1(
    inner: &Arc<Ft12Inner>,
    io: &mut Box<dyn Ft12Transport + Send>,
    buf: &mut Vec<u8>,
    cfg: &Iec102Ft12Config,
) -> bool {
    for _ in 0..cfg.max_class1_frames.max(1) {
        let f = ft12::encode_fixed(CTRL_DIR | CTRL_PRM | fc::REQUEST_CLASS1, cfg.link_address);
        if io.write(f.to_vec()).await.is_err() {
            mark_down(inner, "写请求失败(1 级数据)");
            return false;
        }
        match read_frame(io, buf, cfg.timeout).await {
            None => return true,
            Some(Ft12Frame::SingleAck) => return true,
            Some(Ft12Frame::Fixed { ctrl, .. }) => {
                // 无所请求的用户数据 → 本轮结束。
                if ctrl & CTRL_PRM == 0 && ctrl & 0x0F == fc::NO_USER_DATA {
                    return true;
                }
                // 其他固定帧(链路状态等)也结束本轮。
                return true;
            }
            Some(Ft12Frame::Variable { ctrl, user, .. }) => {
                let _ = store_frame_bytes(inner, &user).await;
                // ACD=0 表示对端没有更多 1 级数据了。
                if ctrl & 0x20 == 0 {
                    return true;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use iec104sim_core::iec102::AccumulatedQuantity;

    #[test]
    fn default_config_is_sane() {
        let c = Iec102Ft12Config::default();
        assert_eq!(c.link_address, 1);
        assert_eq!(c.max_class1_frames, 16);
        assert!(c.timeout >= Duration::from_millis(200));
    }

    #[tokio::test]
    async fn handle_frame_decodes_and_stores_into_received_data() {
        // 直接喂一帧 M_IT_TA_2 的 ASDU 字节(不经网络)。
        let asdu = Iec102Asdu {
            type_id: Iec102TypeId::MItTa2,
            cause: 3,
            common_address: 7,
            sq: false,
            objects: vec![Iec102Object::Accumulated(AccumulatedQuantity {
                rri: 258,
                value: 4321,
                value_bytes: 4,
                iv: false,
                cy: false,
                ca_adj: false,
                sequence: 5,
                timestamp: None,
            })],
        };
        let body = encode_iec102_asdu(&asdu);
        let m = Iec102Ft12Master::new(Iec102Ft12Config::default());
        let frame = Ft12Frame::Variable {
            ctrl: fc::USER_DATA,
            addr: 1,
            user: body,
        };
        let out = m.handle_frame(&frame).await.expect("应解出 ASDU");
        assert_eq!(out.type_id, Iec102TypeId::MItTa2);
        let rd = m.inner.received_data.read().await;
        let p = rd.ca_map(7).unwrap().get(258, AsduTypeId::MItNa1).expect("KWH 点应入库");
        match p.value {
            DataPointValue::IntegratedTotal { value, sequence, .. } => {
                assert_eq!(value, 4321);
                assert_eq!(sequence, 5);
            }
            _ => panic!("应为 IntegratedTotal"),
        }
    }
}

//! IEC 60870-5-102 **标准链路层(FT1.2)+ 标准 ASDU** 主站驱动(电表/ERTU 侧对接)。
//!
//! 行为对照参考实现 `otfabric/go-iec60870-5`(`iec102/client` + `link/primary`):
//!
//! ```text
//! 复位远方链路(固定帧 FC=0, 不带 FCB)        → 等 E5 / 链路状态
//! 周期:请求 2 级数据(FC=11, FCV+FCB)         → 可变帧(ANSWER) / 固定帧 FC=9(无数据)
//! 召唤:发送用户数据(可变帧 FC=3, FCV+FCB)    → 等 E5 →
//!       连续请求 2 级数据, 直到收到请求镜像的 COT=10(激活终止)或拒绝(COT 13..18 / P/N)
//! 应答带 ACD 时追加一次 1 级数据请求(FC=10, FCV+FCB)
//! ```
//!
//! ASDU 用标准 102 布局([`iec104sim_core::iec102_std`]):`type|VSQ|cause|CA|record|对象|time a`。
//! 传输层支持串口(RS-485)与 FT1.2 over TCP。

use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::ft12::{self, fc, Ft12Frame, Ft12Params, Ft12Stream};
use iec104sim_core::iec102_std::{self as s102, cause, record, Body, Params};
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
    Serial { path: String, baud: u32, data_bits: u8, stop_bits: u8, parity: String },
}

/// FT1.2 主站配置。
#[derive(Debug, Clone)]
pub struct Iec102Ft12Config {
    pub target: Ft12Target,
    /// FT1.2 链路地址(宽度由 `link_addr_size` 决定)。
    pub link_address: u16,
    /// FT1.2 链路地址宽度: 0/1/2 字节(Beckhoff/REE/实测报文多为 2)。
    pub link_addr_size: u8,
    /// ASDU 公共地址(表计/计量点地址)。
    pub common_address: u16,
    /// 公共地址宽度: 1 或 2 字节。
    pub common_addr_size: u8,
    /// 召唤使用的记录地址(默认 1 = 结算周期起;11..13 积分周期;21..23 日;31..33 月;41..43 年)。
    pub record: u8,
    /// 召唤用的读命令类型(默认 104 C_CI_NA_2 最老周期)。
    /// 可选: 105/109/113/117(最老周期+地址范围, 用 range_first/range_last)、
    /// 106/110/114/118(指定过去周期, 用 range_first/range_last 作 From 地址)、
    /// 120..123(C_CI_NR_2..NU_2 时间范围, 需另给 from/to)。
    pub read_type: u8,
    /// 地址范围读的 First/Last(仅 read_type 为范围类时使用)。
    pub range_first: u8,
    pub range_last: u8,
    /// 表计 DFC=1(忙)时的退避等待, 退避后再发下一请求(默认 500ms)。
    pub dfc_backoff: Duration,
    /// 2 级数据轮询周期。
    pub poll_interval: Duration,
    /// 单次等待确认/应答的超时。
    pub timeout: Duration,
    /// 复位链路 / 发送用户数据的重试次数。
    pub max_retries: u8,
    /// 一次召唤最多轮询多少次 2 级数据(防对端 ACD 永置位)。
    pub max_frames: u8,
}

impl Default for Iec102Ft12Config {
    fn default() -> Self {
        Self {
            target: Ft12Target::Tcp { host: "127.0.0.1".into(), port: 2405 },
            link_address: 1,
            link_addr_size: 1,
            common_address: 1,
            common_addr_size: 2,
            record: record::ACCOUNTING_PERIOD,
            read_type: s102::type_id::C_CI_NA_2,
            range_first: 0,
            range_last: 0,
            dfc_backoff: Duration::from_millis(500),
            poll_interval: Duration::from_secs(1),
            timeout: Duration::from_secs(1),
            max_retries: 3,
            max_frames: 32,
        }
    }
}

impl Iec102Ft12Config {
    fn asdu_params(&self) -> Params {
        Params { common_addr_size: self.common_addr_size }
    }
    fn link_params(&self) -> Ft12Params {
        Ft12Params { addr_size: self.link_addr_size }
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
    /// 召唤命令队列(请求 ASDU)。
    cmd_tx: Mutex<Option<mpsc::UnboundedSender<s102::Asdu>>>,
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
    pub async fn handle_frame(&self, frame: &Ft12Frame) -> Option<s102::Asdu> {
        let p = self.inner.config.asdu_params();
        let asdu = s102::decode(frame.user(), p).ok()?;
        store_asdu(&self.inner, &asdu).await;
        Some(asdu)
    }
}

/// 把标准 102 的应答 ASDU 落进 received_data。
async fn store_asdu(inner: &Arc<Ft12Inner>, asdu: &s102::Asdu) {
    let ca = asdu.common_address;
    let mut items: Vec<DataPoint> = Vec::new();
    match &asdu.body {
        Body::IntegratedTotals { totals, time, .. } => {
            let ts = time.to_utc().or_else(|| Some(chrono::Utc::now()));
            for t in totals {
                items.push(DataPoint {
                    // 102 的信息对象地址是 1 字节;网关侧 point_id 直接用该地址。
                    ioa: t.addr as u32,
                    asdu_type: AsduTypeId::MItNa1,
                    value: DataPointValue::IntegratedTotal {
                        value: t.value as i32,
                        carry: s102::quality::carry(t.quality),
                        sequence: s102::quality::seq(t.quality),
                        adjusted: s102::quality::adjusted(t.quality),
                    },
                    quality: if s102::quality::invalid(t.quality) {
                        QualityFlags::invalid()
                    } else {
                        QualityFlags::good()
                    },
                    timestamp: ts,
                    update_seq: 0,
                    test: cause::test(asdu.cause),
                group: 0,
            });
            }
        }
        Body::SinglePoints(pts) => {
            for p in pts {
                items.push(DataPoint {
                    ioa: p.addr as u32,
                    asdu_type: AsduTypeId::MSpNa1,
                    value: DataPointValue::SinglePoint { value: p.on },
                    quality: QualityFlags::good(),
                    timestamp: p.time.to_utc().or_else(|| Some(chrono::Utc::now())),
                    update_seq: 0,
                    test: cause::test(asdu.cause),
                group: 0,
            });
            }
        }
        Body::ProductSpec(p) => {
            log::debug!(
                "IEC102-FT12 表计产品规格: 标准版本 {:#04x} 厂商 {} 产品 {}",
                p.standard, p.manufacturer, p.product
            );
        }
        Body::SystemTime(t) => {
            log::debug!("IEC102-FT12 表计系统时间: {:?}", t.to_utc());
        }
        _ => {}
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

            let io: Box<dyn Ft12Transport + Send> = match &inner.config.target {
                Ft12Target::Tcp { host, port } => {
                    let addr = format!("{}:{}", host, port);
                    let s = tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::net::TcpStream::connect(&addr),
                    )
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
                    let s = tokio_serial::SerialStream::open(&builder).map_err(|e| {
                        MasterError::ConnectionError(format!("串口打开失败({path}): {e}"))
                    })?;
                    Box::new(s)
                }
            };

            let (tx, rx) = mpsc::unbounded_channel::<s102::Asdu>();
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
        Box::pin(async move {
            let t = inner.config.read_type;
            enqueue_read(&inner, t, ca)
        })
    }

    fn refresh_counters(&self, ca: u16) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move { enqueue_read(&inner, s102::type_id::C_CI_NI_2, ca) })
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

fn enqueue_read(inner: &Arc<Ft12Inner>, read_type: u8, ca: u16) -> Result<(), MasterError> {
    let asdu = s102::Asdu {
        type_id: read_type,
        vsq_sq: false,
        cause: cause::ACTIVATION,
        common_address: ca,
        record: inner.config.record,
        body: Body::Read(s102::ReadRequest {
            type_id: read_type,
            first: inner.config.range_first,
            last: inner.config.range_last,
            ..Default::default()
        }),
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

/// 链路状态机(一次连接的会话)。
struct Session {
    io: Box<dyn Ft12Transport + Send>,
    stream: Ft12Stream,
    lp: Ft12Params,
    ap: Params,
    /// 每个二级站一个 FCB 位(本驱动只问一个站)。
    fcb: bool,
    /// 本连接的链路地址。
    addr: u16,
}

impl Session {
    /// 等下一帧(超时返回 None)。线路空闲后允许重新接受单字符 E5。
    async fn next_frame(&mut self, timeout: Duration) -> Option<Ft12Frame> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut tmp = [0u8; 256];
        loop {
            match self.stream.next_frame() {
                Ok(Some(f)) => return Some(f),
                Ok(None) => {}
                Err(_) => continue, // 解码器已带重同步
            }
            let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remain.is_zero() {
                // 超时仍残留半帧:丢弃残字节,否则下一次应答会被拼在残帧后面
                // (整帧校验失败被丢弃 → 连下一个好帧一起吞掉)。
                self.stream.reset();
                return None;
            }
            match tokio::time::timeout(remain, self.io.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => {
                    self.stream.reset();
                    return None;
                }
                Ok(Ok(n)) => self.stream.push(&tmp[..n]),
            }
        }
    }

    /// 发送一个固定帧(FCV 要求的三个功能码自动带上 FCB 交替)。
    async fn send_fixed(&mut self, fn_code: u8) -> std::io::Result<()> {
        let mut ctrl = ft12::CTRL_PRM | (fn_code & 0x0F);
        if ft12::fcv_required(fn_code) {
            self.fcb = !self.fcb;
            ctrl |= ft12::CTRL_FCV | if self.fcb { ft12::CTRL_FCB } else { 0 };
        }
        let bytes = ft12::encode_fixed_p(ctrl, self.addr, self.lp)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()))?;
        self.io.write(bytes).await
    }

    /// 发送用户数据(可变帧 FC=3, FCV+FCB),等确认。
    ///
    /// 2026-12 审计修复:重试同一报文时 FCB **必须保持不变**(标准:对端据此识别
    /// 重复帧并重发上次应答,只执行一次);旧实现在重试循环里每次再翻转 FCB,
    /// 标准从站会把重试当新报文重复执行(重复召唤/重复入队)。
    /// 另外不再把"可变数据帧"简单当 ACK 丢弃 —— 部分表计直接用数据帧应答
    /// SEND_CONFIRM(不回 E5),旧实现会把该帧吞掉导致数据丢失。
    async fn send_user_data(&mut self, body: &[u8], timeout: Duration, retries: u8) -> SendOutcome {
        let ctrl = self.next_fcb_ctrl(fc::SEND_CONFIRM);
        let Ok(frame) = ft12::encode_variable_p(ctrl, self.addr, body, self.lp) else {
            return SendOutcome::EncodeFailed;
        };
        for _ in 0..retries.max(1) {
            if self.io.write(frame.clone()).await.is_err() {
                continue;
            }
            match self.next_frame(timeout).await {
                Some(f) if is_ack(&f) => return SendOutcome::Ack,
                Some(f) if is_secondary_user_data(&f) => return SendOutcome::Data(f),
                Some(_) | None => continue,
            }
        }
        SendOutcome::NoAck
    }

    /// 取一个带 FCV+FCB 的控制域并翻转 FCB。
    fn next_fcb_ctrl(&mut self, fn_code: u8) -> u8 {
        self.fcb = !self.fcb;
        ft12::CTRL_PRM
            | (fn_code & 0x0F)
            | ft12::CTRL_FCV
            | if self.fcb { ft12::CTRL_FCB } else { 0 }
    }
}

/// 发送用户数据的结果。
enum SendOutcome {
    /// 收到 E5 或固定帧肯定确认(ACK/LINK_STATUS)。
    Ack,
    /// 非标表计直接以可变数据帧应答(含数据/终止),需要交给 ASDU 处理而不能丢。
    Data(Ft12Frame),
    /// 重试用尽仍无肯定确认(兼容:仍继续尝试拉取 2 级应答,不立即判死链)。
    NoAck,
    /// 请求 ASDU 无法编码(超长等),无需再轮询。
    EncodeFailed,
}

/// 判断一帧能否算作对主站请求的"肯定确认"。
fn is_ack(frame: &Ft12Frame) -> bool {
    match frame {
        Ft12Frame::SingleAck => true,
        // 肯定确认(FC=0);部分表计以链路状态(FC=11)代替 E5,也视为收到。
        Ft12Frame::Fixed { ctrl, .. } => {
            ctrl & ft12::CTRL_PRM == 0
                && matches!(ctrl & 0x0F, fc::ACK | fc::LINK_STATUS)
        }
        // 可变数据帧不算 ACK:它承载真实应答,由 is_secondary_user_data 单独处理。
        Ft12Frame::Variable { .. } => false,
    }
}

/// 从动站发来的用户数据帧(PRM=0, FC=8)。
fn is_secondary_user_data(frame: &Ft12Frame) -> bool {
    matches!(
        frame,
        Ft12Frame::Variable { ctrl, .. }
            if ctrl & ft12::CTRL_PRM == 0 && ctrl & 0x0F == fc::USER_DATA
    )
}

fn mark_down(inner: &Arc<Ft12Inner>, why: &str) {
    log::warn!("IEC102-FT12 链路断开: {why}");
    inner.link_up.store(false, Ordering::SeqCst);
    inner.state_tx.send_replace(MasterState::Disconnected);
}

/// 主循环:复位链路 → 周期轮询 2 级 → 命令通道触发"发请求 + 收应答"。
async fn poll_loop(
    inner: Arc<Ft12Inner>,
    io: Box<dyn Ft12Transport + Send>,
    mut cmd_rx: mpsc::UnboundedReceiver<s102::Asdu>,
) {
    let cfg = inner.config.clone();
    let ap = cfg.asdu_params();
    let lp = cfg.link_params();
    let mut s = Session {
        io,
        stream: Ft12Stream::new(lp),
        lp,
        ap,
        fcb: false,
        addr: cfg.link_address,
    };

    // ---- 复位远方链路(FC=0, 不带 FCB/FCV) ----
    let mut up = false;
    for _ in 0..cfg.max_retries.max(1) {
        if inner.stop_flag.load(Ordering::SeqCst) {
            return;
        }
        if s.send_fixed(fc::RESET_REMOTE_LINK).await.is_err() {
            continue;
        }
        match s.next_frame(cfg.timeout).await {
            Some(f) if is_ack(&f) => {
                up = true;
                break;
            }
            other => log::warn!("IEC102-FT12 复位链路未获确认: {:?}", other),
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
        tokio::select! {
            _ = tick.tick() => {
                if !poll_class2_once(&inner, &mut s).await {
                    break;
                }
            }
            maybe = cmd_rx.recv() => {
                match maybe {
                    Some(req) => {
                        if !run_request(&inner, &mut s, &req).await {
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

/// 处理一条应答 ASDU。
async fn handle_asdu(
    inner: &Arc<Ft12Inner>,
    ap: Params,
    bytes: &[u8],
    pending: &mut Option<s102::Asdu>,
) -> HandleOutcome {
    let Ok(asdu) = s102::decode(bytes, ap) else {
        return HandleOutcome::None;
    };
    let code = cause::code(asdu.cause);
    if cause::refusal(asdu.cause) {
        log::warn!(
            "IEC102-FT12 请求被拒绝: type={} COT={} CA={} record={}",
            s102::type_id::name(asdu.type_id), code, asdu.common_address, asdu.record
        );
        return HandleOutcome::Ended;
    }
    match code {
        cause::ACTIVATION_CON => {
            log::debug!("IEC102-FT12 激活确认 type={}", s102::type_id::name(asdu.type_id));
            HandleOutcome::Continue
        }
        cause::ACTIVATION_TERM => {
            if pending.as_ref().map(|r| s102::mirrors(&asdu, r)).unwrap_or(false) {
                log::debug!("IEC102-FT12 激活终止 type={}", s102::type_id::name(asdu.type_id));
            }
            HandleOutcome::Ended
        }
        _ => {
            // 数据(REQUEST/SPONTANEOUS):入库。
            store_asdu(inner, &asdu).await;
            HandleOutcome::Continue
        }
    }
}

enum HandleOutcome {
    /// 应答继续(还有后续帧)。
    Continue,
    /// 应答结束(终止帧/拒绝)。
    Ended,
    /// 解不出 ASDU / 无关帧。
    None,
}

/// 从站控制域的 DFC(表计忙): 置位时主站应暂停发请求, 等设备腾出缓冲再继续。
fn frame_dfc(ctrl: u8) -> bool {
    ctrl & ft12::CTRL_PRM == 0 && ctrl & ft12::CTRL_DFC != 0
}

/// 收到 DFC=1 后退避等待(不打断链路, 只是让表计喘口气)。
async fn backoff_if_dfc(inner: &Arc<Ft12Inner>, ctrl: u8) {
    if frame_dfc(ctrl) {
        let d = inner.config.dfc_backoff;
        log::debug!("IEC102-FT12 对端 DFC=1(表计忙), 退避 {:?}", d);
        tokio::time::sleep(d).await;
    }
}

/// 请求一次 2 级数据并处理应答。返回 false = 链路应重连。
async fn poll_class2_once(inner: &Arc<Ft12Inner>, s: &mut Session) -> bool {
    let cfg = inner.config.clone();
    if s.send_fixed(fc::REQUEST_CLASS2).await.is_err() {
        mark_down(inner, "写请求失败");
        return false;
    }
    match s.next_frame(cfg.timeout).await {
        None => true, // 空闲/对端不支持 2 级轮询,不算断链
        Some(Ft12Frame::SingleAck) | Some(Ft12Frame::Fixed { .. }) => {
            // 固定帧:无数据(FC=9)或链路状态;ACD 时再取 1 级数据。
            true
        }
        Some(Ft12Frame::Variable { ctrl, user, .. }) => {
            let acd = ctrl & ft12::CTRL_PRM == 0 && ctrl & ft12::CTRL_ACD != 0;
            let mut pending = None;
            let _ = handle_asdu(inner, s.ap, &user, &mut pending).await;
            if frame_dfc(ctrl) {
                backoff_if_dfc(inner, ctrl).await;
            } else if acd {
                let _ = poll_class1_once(inner, s).await;
            }
            true
        }
    }
}

/// 请求一次 1 级数据(收到 ACD 时)。
async fn poll_class1_once(inner: &Arc<Ft12Inner>, s: &mut Session) -> bool {
    let cfg = inner.config.clone();
    if s.send_fixed(fc::REQUEST_CLASS1).await.is_err() {
        mark_down(inner, "写请求失败(1 级数据)");
        return false;
    }
    match s.next_frame(cfg.timeout).await {
        Some(Ft12Frame::Variable { user, .. }) => {
            let mut pending = None;
            let _ = handle_asdu(inner, s.ap, &user, &mut pending).await;
            true
        }
        _ => true,
    }
}

/// 发一条读命令,然后连续轮询 2 级数据直到应答结束(终止/拒绝)。
async fn run_request(inner: &Arc<Ft12Inner>, s: &mut Session, req: &s102::Asdu) -> bool {
    let cfg = inner.config.clone();
    let body = match s102::encode(req, s.ap) {
        Ok(b) => b,
        Err(e) => {
            log::warn!("IEC102-FT12 请求编码失败: {e}");
            return true;
        }
    };
    let mut pending = Some(req.clone());
    match s.send_user_data(&body, cfg.timeout, cfg.max_retries).await {
        SendOutcome::Ack => {}
        SendOutcome::Data(frame) => {
            // 非标表计直接以可变数据帧应答 SEND_CONFIRM:先消费该帧(入库/终止判定),
            // 再按需继续拉取后续 2 级数据(有的表计数据帧后仍会回终止帧)。
            if let Ft12Frame::Variable { user, .. } = &frame {
                let outcome = handle_asdu(inner, s.ap, user, &mut pending).await;
                if matches!(outcome, HandleOutcome::Ended) {
                    return true;
                }
            }
        }
        SendOutcome::NoAck => {
            log::warn!(
                "IEC102-FT12 读命令未获链路确认(重试 {} 次),仍尝试拉取 2 级应答",
                cfg.max_retries.max(1)
            );
        }
        SendOutcome::EncodeFailed => return true,
    }
    for _ in 0..cfg.max_frames.max(1) {
        if inner.stop_flag.load(Ordering::SeqCst) {
            return true;
        }
        if s.send_fixed(fc::REQUEST_CLASS2).await.is_err() {
            mark_down(inner, "写请求失败");
            return false;
        }
        match s.next_frame(cfg.timeout).await {
            None => break,
            Some(Ft12Frame::SingleAck) | Some(Ft12Frame::Fixed { .. }) => {
                // 无数据(FC=9):本轮应答到此(若之前没收到终止,也停下)。
                break;
            }
            Some(Ft12Frame::Variable { ctrl, user, .. }) => {
                let acd = ctrl & ft12::CTRL_PRM == 0 && ctrl & ft12::CTRL_ACD != 0;
                let outcome = handle_asdu(inner, s.ap, &user, &mut pending).await;
                if frame_dfc(ctrl) {
                    // 表计忙: 退避后继续(不立刻再发请求), 本轮数据已收下。
                    backoff_if_dfc(inner, ctrl).await;
                } else if acd {
                    let _ = poll_class1_once(inner, s).await;
                }
                if matches!(outcome, HandleOutcome::Ended) {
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
    use iec104sim_core::iec102_std::{IntegratedTotal, TimeA};

    #[test]
    fn dfc_bit_is_recognized_only_on_secondary_frames() {
        // PRM=0(从站) + bit4=1 → DFC
        assert!(frame_dfc(ft12::CTRL_DFC | ft12::fc::USER_DATA));
        // PRM=1(主站) 的 bit4 是 FCV, 不是 DFC
        assert!(!frame_dfc(ft12::CTRL_PRM | ft12::CTRL_DFC | ft12::fc::USER_DATA));
        // 无 DFC
        assert!(!frame_dfc(ft12::fc::NO_USER_DATA));
    }

    #[test]
    fn default_config_is_sane() {
        let c = Iec102Ft12Config::default();
        assert_eq!(c.link_address, 1);
        assert_eq!(c.common_addr_size, 2);
        assert_eq!(c.record, record::ACCOUNTING_PERIOD);
        assert_eq!(c.max_frames, 32);
    }

    #[tokio::test]
    async fn handle_frame_decodes_and_stores_into_received_data() {
        let asdu = s102::Asdu {
            type_id: s102::type_id::M_IT_TA_2,
            vsq_sq: false,
            cause: cause::REQUEST,
            common_address: 7,
            record: record::ACCOUNTING_PERIOD,
            body: Body::IntegratedTotals {
                totals: vec![IntegratedTotal { addr: 3, value: 4321, quality: s102::quality::CARRY | 5, signature: 0 }],
                signed: false,
                time: TimeA { minute: 30, hour: 12, day: 15, weekday: 2, month: 6, year: 26, ..Default::default() },
            },
        };
        let body = s102::encode(&asdu, Params::default()).unwrap();
        let m = Iec102Ft12Master::new(Iec102Ft12Config::default());
        let frame = Ft12Frame::Variable { ctrl: fc::USER_DATA, addr: 1, user: body };
        let out = m.handle_frame(&frame).await.expect("应解出 ASDU");
        assert_eq!(out.type_id, s102::type_id::M_IT_TA_2);
        let rd = m.inner.received_data.read().await;
        let p = rd.ca_map(7).unwrap().get(3, AsduTypeId::MItNa1).expect("KWH 点应入库");
        match p.value {
            DataPointValue::IntegratedTotal { value, carry, sequence, .. } => {
                assert_eq!(value, 4321);
                assert!(carry, "CY 位应映射到 carry");
                assert_eq!(sequence, 5, "序号应映射");
            }
            _ => panic!("应为 IntegratedTotal"),
        }
        assert!(p.timestamp.is_some(), "time a 应转成点时间戳");
    }
}

//! IEC 60870-5-102 **标准链路层(FT1.2)+ 标准 ASDU** 从站模拟器 —— 电表/ERTU 侧。
//!
//! 行为对照参考实现 `otfabric/go-iec60870-5`(`iec102/server` + `link/secondary`):
//!
//! ```text
//! 主站 → 表计  复位远方链路   固定帧 FC=0            → E5
//! 主站 → 表计  请求链路状态   固定帧 FC=9            → 固定帧 FC=11(状态)
//! 主站 → 表计  读累计量       可变帧 FC=3 + C_CI_*_2 → E5(确认)
//! 主站 → 表计  请求 2 级数据  固定帧 FC=11(FCV+FCB)  → 可变帧 FC=8 + M_IT_*_2(数据)
//!                                                    → ... → 可变帧 FC=8 + 请求镜像(COT=10 终止)
//!                                                    → 固定帧 FC=9(无数据)
//! 主站 → 表计  请求 1 级数据  固定帧 FC=10           → 固定帧 FC=9(102 的应答都是 2 级数据)
//! ```
//!
//! 应答 ASDU 用标准 102 布局(见 [`crate::iec102_std`]):`type|VSQ|cause|CA|record|对象|time a`。
//! 传输层为 TCP(FT1.2 over TCP,帧内容与串口 FT1.2 完全一致),便于无串口环境联调。

use crate::ft12::{self, fc, Ft12Params, Ft12Stream};
use crate::iec102_std::{
    self as s102, cause, Body, IntegratedTotal, Params, TimeA,
};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// 一个累计量点(RRI/信息对象地址是 1 字节)。
#[derive(Debug, Clone, Copy)]
pub struct CounterPoint {
    pub addr: u8,
    pub value: u32,
    /// 计数值字节宽度: 2 / 3 / 4(决定用 M_IT_TA_2/TA_2 的哪一个类型)。
    pub width: u8,
}

#[derive(Debug, Clone)]
pub struct Iec102Ft12SlaveConfig {
    pub bind_address: String,
    pub port: u16,
    /// ASDU 公共地址(表计/计量点地址)。
    pub common_address: u16,
    /// 公共地址长度: 1 或 2 字节。
    pub common_addr_size: u8,
    /// FT1.2 链路地址。
    pub link_address: u16,
    /// FT1.2 链路地址宽度: 0/1/2 字节。
    pub link_addr_size: u8,
}

impl Default for Iec102Ft12SlaveConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0".into(),
            port: 2405,
            common_address: 1,
            common_addr_size: 2,
            link_address: 1,
            link_addr_size: 1,
        }
    }
}

impl Iec102Ft12SlaveConfig {
    fn asdu_params(&self) -> Params {
        Params { common_addr_size: self.common_addr_size }
    }
    fn link_params(&self) -> Ft12Params {
        Ft12Params { addr_size: self.link_addr_size }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Iec102Ft12SlaveError {
    #[error("绑定失败: {0}")]
    Bind(String),
}

pub struct Iec102Ft12SlaveServer {
    config: Iec102Ft12SlaveConfig,
    /// 计费累计量(C_CI_NA_2/108/116 应答)。
    billing: Vec<CounterPoint>,
    /// 运行累计量(C_CI_NI_2 应答)。
    runtime: Vec<CounterPoint>,
    /// 公共时标(time a)的积分周期末时刻。
    time: TimeA,
    shutdown: Arc<AtomicBool>,
    bounded: Arc<Mutex<Option<SocketAddr>>>,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Iec102Ft12SlaveServer {
    pub fn new(config: Iec102Ft12SlaveConfig) -> Self {
        Self {
            config,
            billing: vec![CounterPoint { addr: 1, value: 12345, width: 4 }],
            runtime: vec![CounterPoint { addr: 1, value: 5678, width: 4 }],
            time: TimeA::from_utc(chrono::Utc::now()),
            shutdown: Arc::new(AtomicBool::new(false)),
            bounded: Arc::new(Mutex::new(None)),
            handle: Mutex::new(None),
        }
    }

    /// 覆盖计费累计量点表(信息对象地址 1 字节)。
    pub fn set_billing(mut self, pts: Vec<CounterPoint>) -> Self {
        self.billing = pts;
        self
    }

    /// 覆盖运行累计量点表。
    pub fn set_runtime(mut self, pts: Vec<CounterPoint>) -> Self {
        self.runtime = pts;
        self
    }

    pub async fn start(&mut self) -> Result<(), Iec102Ft12SlaveError> {
        let bind = format!("{}:{}", self.config.bind_address, self.config.port);
        let listener = TcpListener::bind(bind.as_str())
            .await
            .map_err(|e| Iec102Ft12SlaveError::Bind(e.to_string()))?;
        let bound = listener
            .local_addr()
            .map_err(|e| Iec102Ft12SlaveError::Bind(e.to_string()))?;
        *self.bounded.lock().unwrap() = Some(bound);
        self.shutdown.store(false, Ordering::SeqCst);
        let billing = self.billing.clone();
        let runtime = self.runtime.clone();
        let time = self.time;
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
                            handle_conn(stream, billing, runtime, time, cfg, shutdown).await;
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

    pub async fn addr(&self) -> Option<SocketAddr> {
        *self.bounded.lock().unwrap()
    }
}

/// 把累计量点表编成一条 M_IT_* 数据 ASDU(cause=REQUEST, 带公共 time a)。
fn build_totals_asdu(
    cfg: &Iec102Ft12SlaveConfig,
    pts: &[CounterPoint],
    data_type: u8,
    rec: u8,
    time: TimeA,
) -> Option<s102::Asdu> {
    if pts.is_empty() {
        return None;
    }
    let totals: Vec<IntegratedTotal> = pts
        .iter()
        .map(|p| IntegratedTotal { addr: p.addr, value: p.value, quality: 0, signature: 0 })
        .collect();
    Some(s102::Asdu {
        type_id: data_type,
        vsq_sq: false,
        cause: cause::REQUEST,
        common_address: cfg.common_address,
        record: rec,
        body: Body::IntegratedTotals { totals, signed: false, time },
    })
}

/// 读命令 → (数据 ASDU 类型, 用计费还是运行点表)。
fn read_target(req_type: u8) -> Option<(u8, bool)> {
    match req_type {
        s102::type_id::C_CI_NA_2 => Some((s102::type_id::M_IT_TA_2, true)),
        s102::type_id::C_CI_NE_2 => Some((s102::type_id::M_IT_TD_2, true)),
        s102::type_id::C_CI_NI_2 => Some((s102::type_id::M_IT_TG_2, false)),
        s102::type_id::C_CI_NN_2 => Some((s102::type_id::M_IT_TK_2, false)),
        _ => None,
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    billing: Vec<CounterPoint>,
    runtime: Vec<CounterPoint>,
    time: TimeA,
    cfg: Iec102Ft12SlaveConfig,
    shutdown: Arc<AtomicBool>,
) {
    let _ = stream.set_nodelay(true);
    let lp = cfg.link_params();
    let ap = cfg.asdu_params();
    let mut st = Ft12Stream::new(lp);
    let mut read_buf = [0u8; 512];
    // 2 级数据待取队列(应答 = 数据 ASDU + 请求镜像终止帧)。
    let mut class2: VecDeque<Vec<u8>> = VecDeque::new();
    // FCB 重复帧保护(仅 FCV=1 的非广播主站帧): 记录上次处理帧的 FCB/功能码/应答,
    // 同 FCB 重发时只重发上次应答,不重复执行(重复召唤/重复取走 2 级帧)。
    let mut last_fcb: Option<bool> = None;
    let mut last_fc: Option<u8> = None;
    let mut last_resp: Option<Vec<u8>> = None;

    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let n = match tokio::time::timeout(Duration::from_millis(300), stream.read(&mut read_buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            Ok(Err(_)) => break,
            Err(_) => {
                st.mark_idle();
                continue;
            }
        };
        st.push(&read_buf[..n]);

        loop {
            let frame = match st.next_frame() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(_) => continue, // 解码器已自行重同步
            };
            if !frame.is_primary() {
                continue; // 只处理主站发来的帧
            }
            let Some(addr) = frame.addr() else { continue };
            let Some(ctrl) = frame.ctrl() else { continue };
            let Some(fc_code) = frame.fc() else { continue };
            if ctrl & ft12::CTRL_PRM == 0 {
                continue; // 只处理主站发来的帧
            }
            let own_addr = addr == cfg.link_address;
            // 广播地址(地址宽度 > 0 时的全 1:1 字节 0xFF / 2 字节 0xFFFF)。
            // 标准规定从动站不得应答广播帧(否则总线上多表同时回 E5 冲突)。
            let is_broadcast = lp.addr_size > 0 && addr == lp.max_addr() && !own_addr;
            if !own_addr && !is_broadcast {
                continue; // 不是发给本站的
            }
            let fcv = ctrl & ft12::CTRL_FCV != 0;
            let fcb = ctrl & ft12::CTRL_FCB != 0;
            // FCB 重复帧:同 FCB + 同功能码(FCV=1) → 重发上次应答,不重复执行。
            // FCV=0 的帧不参与重复判定(兼容不用 FCB 的简单主站/表计)。
            if !is_broadcast && fcv && last_fcb == Some(fcb) && last_fc == Some(fc_code) {
                if let Some(resp) = &last_resp {
                    if !resp.is_empty() {
                        let _ = stream.write_all(resp).await;
                    }
                }
                continue;
            }
            let mut resp: Vec<u8> = Vec::new();
            match fc_code {
                fc::RESET_REMOTE_LINK | fc::RESET_USER_PROCESS => {
                    // 复位链路同时清空 2 级队列与 FCB 状态。
                    class2.clear();
                    last_fcb = None;
                    last_fc = None;
                    last_resp = None;
                    resp = ft12::encode_single_ack().to_vec();
                }
                fc::TEST_LINK => {
                    resp = ft12::encode_single_ack().to_vec();
                }
                fc::REQUEST_LINK_STATUS => {
                    // 链路状态:固定帧,PRM=0,FC=11。
                    if let Ok(f) = ft12::encode_fixed_p(fc::LINK_STATUS, cfg.link_address, lp) {
                        resp = f;
                    }
                }
                fc::REQUEST_CLASS2 | fc::REQUEST_CLASS1 => {
                    // 102 的应答都是 2 级数据;1 级队列为空 → 无数据。
                    // 广播轮询不取队列也不应答。
                    if !is_broadcast {
                        let next = if fc_code == fc::REQUEST_CLASS2 { class2.pop_front() } else { None };
                        resp = match next {
                            Some(bytes) => {
                                // 102 的应答都是 2 级数据:不置 ACD(ACD 只表示"有 1 级数据/事件",
                                // 拿它暗示"还有 2 级数据"会让主站去拉不存在的 1 级队列。
                                // 主站靠继续轮询 2 级、直到收到终止帧或 FC=9 来收完应答)。
                                ft12::encode_variable_p(fc::USER_DATA, cfg.link_address, &bytes, lp)
                                    .unwrap_or_default()
                            }
                            None => {
                                // 无所请求的用户数据(固定帧 FC=9)。
                                ft12::encode_fixed_p(fc::NO_USER_DATA, cfg.link_address, lp)
                                    .unwrap_or_default()
                            }
                        };
                    }
                }
                fc::SEND_CONFIRM | fc::SEND_NO_REPLY => {
                    let user = frame.user();
                    match s102::decode(user, ap) {
                        Ok(req) => {
                            if let Some((dtype, billing_src)) = read_target(req.type_id) {
                                let pts = if billing_src { &billing } else { &runtime };
                                if let Some(data) = build_totals_asdu(&cfg, pts, dtype, req.record, time) {
                                    if let Ok(b) = s102::encode(&data, ap) {
                                        class2.push_back(b);
                                    }
                                }
                            }
                            // 终止帧 = 请求镜像(COT=10)。
                            let term = s102::Asdu {
                                cause: cause::ACTIVATION_TERM,
                                ..req.clone()
                            };
                            if let Ok(b) = s102::encode(&term, ap) {
                                class2.push_back(b);
                            }
                            if fc_code == fc::SEND_CONFIRM {
                                resp = ft12::encode_single_ack().to_vec();
                            }
                        }
                        Err(_) => {
                            // 解不出 ASDU:否定确认。
                            if fc_code == fc::SEND_CONFIRM {
                                resp = ft12::encode_fixed_p(fc::NACK, cfg.link_address, lp)
                                    .unwrap_or_default();
                            }
                        }
                    }
                }
                _ => {
                    if fc_code == fc::SEND_CONFIRM {
                        resp = ft12::encode_fixed_p(fc::NOT_IMPLEMENTED, cfg.link_address, lp)
                            .unwrap_or_default();
                    }
                }
            }
            // 仅带 FCV 的标准帧参与 FCB 状态机(广播帧不更新:标准广播不带 FCB 语义)。
            if !is_broadcast && fcv && ft12::fcv_required(fc_code) {
                last_fcb = Some(fcb);
                last_fc = Some(fc_code);
                last_resp = Some(resp.clone());
            }
            if !is_broadcast && !resp.is_empty() {
                let _ = stream.write_all(&resp).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ft12::Ft12Frame;
    use crate::iec102_std::record;

    async fn read_frame(stream: &mut TcpStream, st: &mut Ft12Stream) -> Option<Ft12Frame> {
        let mut tmp = [0u8; 512];
        for _ in 0..40 {
            if let Ok(Some(f)) = st.next_frame() {
                return Some(f);
            }
            match tokio::time::timeout(Duration::from_millis(200), stream.read(&mut tmp)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => st.push(&tmp[..n]),
            }
        }
        None
    }

    async fn spawn(link_addr: u16, addr_size: u8) -> (Iec102Ft12SlaveServer, SocketAddr) {
        let mut server = Iec102Ft12SlaveServer::new(Iec102Ft12SlaveConfig {
            port: 0,
            link_address: link_addr,
            link_addr_size: addr_size,
            ..Default::default()
        });
        server.start().await.unwrap();
        let addr = server.addr().await.unwrap();
        (server, addr)
    }

    /// 端到端(1 字节链路地址):复位链路 → 请求类 2 → 读最老周期(C_CI_NA_2) →
    /// 数据 M_IT_TA_2(COT=5, 带 time a) → 终止(请求镜像, COT=10) → 无数据(FC=9)。
    #[tokio::test]
    async fn ft12_slave_serves_billing_with_standard_asdu() {
        let (mut server, addr) = spawn(5, 1).await;
        let lp = Ft12Params::default();
        let ap = Params::default();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut st = Ft12Stream::new(lp);

        // 复位链路 → E5
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | fc::RESET_REMOTE_LINK, 5, lp).unwrap()).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut st).await, Some(Ft12Frame::SingleAck));

        // 读最老积分周期计费累计量:type 104, record=ACCOUNTING_PERIOD, 无对象
        let req = s102::Asdu {
            type_id: s102::type_id::C_CI_NA_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 1,
            record: record::ACCOUNTING_PERIOD,
            body: Body::Read(s102::ReadRequest { type_id: s102::type_id::C_CI_NA_2, ..Default::default() }),
        };
        let body = s102::encode(&req, ap).unwrap();
        let ctrl = ft12::CTRL_PRM | ft12::CTRL_FCB | ft12::CTRL_FCV | fc::SEND_CONFIRM;
        s.write_all(&ft12::encode_variable_p(ctrl, 5, &body, lp).unwrap()).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut st).await, Some(Ft12Frame::SingleAck));

        // 请求 2 级数据 → 数据帧
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | ft12::CTRL_FCV | fc::REQUEST_CLASS2, 5, lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.expect("应收到数据帧");
        let Ft12Frame::Variable { ctrl, addr: a, user } = &f else {
            panic!("应为可变帧, 实际 {f:?}");
        };
        assert_eq!(*a, 5);
        assert_eq!(ctrl & ft12::CTRL_PRM, 0, "从动站帧 PRM 必须为 0");
        assert_eq!(ctrl & 0x0F, fc::USER_DATA);
        let data = s102::decode(user, ap).unwrap();
        assert_eq!(data.type_id, s102::type_id::M_IT_TA_2);
        assert_eq!(data.cause, cause::REQUEST, "数据帧 COT 应为 5(request)");
        assert_eq!(data.record, record::ACCOUNTING_PERIOD);
        match data.body {
            Body::IntegratedTotals { totals, time, .. } => {
                assert_eq!(totals.len(), 1);
                assert_eq!(totals[0].addr, 1);
                assert_eq!(totals[0].value, 12345);
                assert_eq!(time, TimeA::from_utc(TimeA::from_utc(chrono::Utc::now()).to_utc().unwrap()));
            }
            other => panic!("应为累计量, 实际 {other:?}"),
        }

        // 再请求 2 级 → 终止帧(请求镜像, COT=10)。FCB 必须交替(标准重复帧保护)。
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | ft12::CTRL_FCV | ft12::CTRL_FCB | fc::REQUEST_CLASS2, 5, lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.expect("应收到终止帧");
        let Ft12Frame::Variable { user, .. } = &f else { panic!("应为可变帧") };
        let term = s102::decode(user, ap).unwrap();
        assert_eq!(term.type_id, s102::type_id::C_CI_NA_2, "终止帧应为请求镜像");
        assert_eq!(term.cause, cause::ACTIVATION_TERM);
        assert!(s102::mirrors(&term, &req));

        // 再请求 2 级 → 无数据(固定帧 FC=9)。FCB 交替回 0。
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | ft12::CTRL_FCV | fc::REQUEST_CLASS2, 5, lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.expect("应收到无数据帧");
        match f {
            Ft12Frame::Fixed { ctrl, .. } => assert_eq!(ctrl & 0x0F, fc::NO_USER_DATA),
            other => panic!("应为固定帧, 实际 {other:?}"),
        }

        let _ = server.stop().await;
    }

    /// 运行累计量召唤(C_CI_NI_2 = 112) → M_IT_TG_2(8)。
    #[tokio::test]
    async fn ft12_slave_serves_operational_counters() {
        let (mut server, addr) = spawn(1, 1).await;
        let lp = Ft12Params::default();
        let ap = Params::default();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut st = Ft12Stream::new(lp);
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | fc::RESET_REMOTE_LINK, 1, lp).unwrap()).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut st).await, Some(Ft12Frame::SingleAck));

        let req = s102::Asdu {
            type_id: s102::type_id::C_CI_NI_2,
            vsq_sq: false,
            cause: cause::ACTIVATION,
            common_address: 1,
            record: record::ACCOUNTING_PERIOD,
            body: Body::Read(s102::ReadRequest { type_id: s102::type_id::C_CI_NI_2, ..Default::default() }),
        };
        let body = s102::encode(&req, ap).unwrap();
        s.write_all(&ft12::encode_variable_p(ft12::CTRL_PRM | ft12::CTRL_FCV | fc::SEND_CONFIRM, 1, &body, lp).unwrap()).await.unwrap();
        assert_eq!(read_frame(&mut s, &mut st).await, Some(Ft12Frame::SingleAck));
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | ft12::CTRL_FCV | fc::REQUEST_CLASS2, 1, lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.unwrap();
        let data = s102::decode(f.user(), ap).unwrap();
        assert_eq!(data.type_id, s102::type_id::M_IT_TG_2);
        assert_eq!(data.body, Body::IntegratedTotals {
            totals: vec![IntegratedTotal { addr: 1, value: 5678, quality: 0, signature: 0 }],
            signed: false,
            time: match data.body.clone() { Body::IntegratedTotals { time, .. } => time, _ => unreachable!() },
        });
        let _ = server.stop().await;
    }

    /// 链路状态请求 → 固定帧 FC=11;不解的 ASDU → 否定确认(FC=1)。
    #[tokio::test]
    async fn ft12_slave_status_and_nack() {
        let (mut server, addr) = spawn(1, 1).await;
        let lp = Ft12Params::default();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut st = Ft12Stream::new(lp);
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | fc::REQUEST_LINK_STATUS, 1, lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.unwrap();
        match f {
            Ft12Frame::Fixed { ctrl, addr } => {
                assert_eq!(addr, 1);
                assert_eq!(ctrl & ft12::CTRL_PRM, 0);
                assert_eq!(ctrl & 0x0F, fc::LINK_STATUS);
            }
            other => panic!("应为固定帧, 实际 {other:?}"),
        }
        // 用户数据不是合法 ASDU → NACK
        s.write_all(&ft12::encode_variable_p(ft12::CTRL_PRM | ft12::CTRL_FCV | fc::SEND_CONFIRM, 1, &[0x01, 0x02], lp).unwrap()).await.unwrap();
        let f = read_frame(&mut s, &mut st).await.unwrap();
        match f {
            Ft12Frame::Fixed { ctrl, .. } => assert_eq!(ctrl & 0x0F, fc::NACK),
            other => panic!("应为 NACK 固定帧, 实际 {other:?}"),
        }
        let _ = server.stop().await;
    }

    /// 链路地址不匹配 → 不应答。
    #[tokio::test]
    async fn ft12_slave_ignores_other_link_address() {
        let (mut server, addr) = spawn(5, 1).await;
        let lp = Ft12Params::default();
        let mut s = TcpStream::connect(addr).await.unwrap();
        let mut st = Ft12Stream::new(lp);
        s.write_all(&ft12::encode_fixed_p(ft12::CTRL_PRM | fc::RESET_REMOTE_LINK, 7, lp).unwrap()).await.unwrap();
        assert!(read_frame(&mut s, &mut st).await.is_none(), "地址 7 ≠ 本站 5, 不应有应答");
        let _ = server.stop().await;
    }
}

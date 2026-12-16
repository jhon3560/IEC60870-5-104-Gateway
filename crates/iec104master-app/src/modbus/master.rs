//! ModbusMaster: 实现 ProtocolMaster(步骤1 最小版)。
//!
//! - connect: 建立 TCP transport,state=Connected,启动轮询任务;
//! - 轮询引擎: 周期读保持寄存器 + 输入寄存器区,每个寄存器映射成
//!   DataPoint(ioa=地址, asdu_type=MMeNc1, value=ShortFloat)写入 received_data;
//!   单次读失败 quality 不变(步骤1 简化: 读失败直接计失败),连续 3 次失败判 Failed。

use super::{rtu::RtuTransport, tcp::TcpTransport, udp::UdpTransport, ModbusTransport};
use crate::scada_db::Point;
use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::master::{MasterError, MasterState, SharedReceivedData};
use iec104sim_core::types::{AsduTypeId, QualityFlags};
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// 传输层配置: TCP/UDP/RTU 三选一。
#[derive(Debug, Clone)]
pub enum TransportConfig {
    Tcp { addr: SocketAddr },
    Udp { addr: SocketAddr },
    Rtu {
        path: String,
        baud_rate: u32,
        data_bits: u8,
        stop_bits: u8,
        parity: String,
    },
}

/// Modbus 主站配置(轮询周期 + 从站号 + CA + 点表 + 传输层)。
#[derive(Debug, Clone)]
pub struct ModbusConfig {
    /// 传输层(TCP / UDP / RTU)。
    pub transport: TransportConfig,
    /// Modbus unit id(从站号)。
    pub slave_id: u8,
    /// 轮询周期。
    pub poll_interval: Duration,
    /// 写入 received_data 时使用的公共地址(CA)。
    pub ca: u16,
    /// Modbus 点表(轮询引擎据此按区批量读 + 数据类型/字节序解码映射)。
    pub points: Vec<Point>,
}

struct ModbusInner {
    config: ModbusConfig,
    transport: tokio::sync::Mutex<Option<Box<dyn ModbusTransport + Send>>>,
    received_data: SharedReceivedData,
    #[allow(dead_code)]
    log: Arc<LogCollector>,
    state_tx: watch::Sender<MasterState>,
    fail_count: AtomicU32,
    /// 部分点/区读取失败的告警节流计数(1, 100, 200... 打印)。
    partial_warn: AtomicU32,
    /// 单次请求响应超时(TCP 传输使用;默认 2s)。
    request_timeout: Duration,
    stop_flag: AtomicBool,
    poll_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// Modbus 主站驱动。
pub struct ModbusMaster {
    inner: Arc<ModbusInner>,
}

impl ModbusMaster {
    pub fn new(config: ModbusConfig) -> Self {
        let (state_tx, _) = watch::channel(MasterState::Disconnected);
        Self {
            inner: Arc::new(ModbusInner {
                config,
                transport: tokio::sync::Mutex::new(None),
                received_data: SharedReceivedData::default(),
                log: Arc::new(LogCollector::new()),
                state_tx,
                fail_count: AtomicU32::new(0),
                partial_warn: AtomicU32::new(0),
                request_timeout: super::tcp::DEFAULT_RESPONSE_TIMEOUT,
                stop_flag: AtomicBool::new(false),
                poll_handle: Mutex::new(None),
            }),
        }
    }

    /// 覆盖单次请求响应超时(默认 2s;单测/慢网关调优用)。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.request_timeout = timeout.max(Duration::from_millis(50));
        }
        self
    }
}

impl ProtocolMaster for ModbusMaster {
    fn state(&self) -> MasterState {
        *self.inner.state_tx.borrow()
    }

    fn subscribe_state(&self) -> watch::Receiver<MasterState> {
        self.inner.state_tx.subscribe()
    }

    fn is_initialized(&self) -> bool {
        // Modbus 无 STARTDT/初始化帧,连接即就绪。
        true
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
            // 按传输层枚举构造 transport: Tcp / Udp / Rtu。
            let transport: Box<dyn ModbusTransport + Send> = match &inner.config.transport {
                TransportConfig::Tcp { addr } => Box::new(
                    TcpTransport::connect(*addr, inner.config.slave_id)
                        .await
                        .map_err(MasterError::ConnectionError)?
                        .with_timeout(inner.request_timeout),
                ),
                TransportConfig::Udp { addr } => Box::new(
                    UdpTransport::connect(*addr, inner.config.slave_id)
                        .await
                        .map_err(MasterError::ConnectionError)?,
                ),
                TransportConfig::Rtu {
                    path,
                    baud_rate,
                    data_bits,
                    stop_bits,
                    parity,
                } => Box::new(
                    RtuTransport::open(
                        path,
                        *baud_rate,
                        *data_bits,
                        *stop_bits,
                        parity,
                        inner.config.slave_id,
                    )
                    .map_err(MasterError::ConnectionError)?,
                ),
            };
            *inner.transport.lock().await = Some(transport);
            inner.stop_flag.store(false, Ordering::SeqCst);
            inner.fail_count.store(0, Ordering::SeqCst);
            inner.state_tx.send_replace(MasterState::Connected);
            // 启动轮询引擎。
            let i = inner.clone();
            let handle = tokio::spawn(async move { poll_loop(i).await });
            *inner.poll_handle.lock().unwrap() = Some(handle);
            Ok(())
        })
    }

    fn disconnect(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner.stop_flag.store(true, Ordering::SeqCst);
            if let Some(h) = inner.poll_handle.lock().unwrap().take() {
                h.abort();
            }
            *inner.transport.lock().await = None;
            inner.state_tx.send_replace(MasterState::Disconnected);
            Ok(())
        })
    }

    fn refresh_all(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            poll_once(&inner)
                .await
                .map(|_report| ())
                .map_err(MasterError::ConnectionError)
        })
    }

    fn refresh_counters(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        // Modbus 无累计量召唤语义,不报错。
        Box::pin(async move { Ok(()) })
    }

    fn sync_clock(
        &self,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        // Modbus 无时钟同步语义,不报错。
        Box::pin(async move { Ok(()) })
    }

    fn send_control(
        &self,
        kind: String,
        ioa: u32,
        value: f64,
        _select: bool,
        _qu: u8,
        _ca: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), MasterError>> + Send + '_>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            // 在点表里找目标点,取 area/data_type/byte_order。
            let pt = inner
                .config
                .points
                .iter()
                .find(|p| p.point_id as u32 == ioa)
                .cloned();
            let Some(pt) = pt else {
                return Err(MasterError::SendError(format!("测点 {ioa} 未配置")));
            };
            let area = if pt.modbus_area.is_empty() { "holding_reg" } else { pt.modbus_area.as_str() };
            let dtype = if pt.modbus_data_type.is_empty() { "u16" } else { pt.modbus_data_type.as_str() };
            let byte_order = if pt.modbus_byte_order.is_empty() { "big" } else { pt.modbus_byte_order.as_str() };
            // 2026-12 审计: Modbus 地址空间只有 16 位(0..=65535),而服务层 IOA 上限按
            // 104 布局(3 字节 → 16777215)校验;旧实现 `ioa as u16` 静默截断 → 遥控写到
            // 另一个寄存器(发错点)。这里按传输地址空间拒绝越界(含双寄存器宽度跨 65535)。
            if ioa > u16::MAX as u32 {
                return Err(MasterError::SendError(format!(
                    "Modbus 地址 {ioa} 超出 0..=65535, 拒绝发送(避免截断成其他寄存器)"
                )));
            }
            let addr = ioa as u16;
            let width = reg_width(dtype);
            if width > 1 && addr as u32 + width as u32 - 1 > u16::MAX as u32 {
                return Err(MasterError::SendError(format!(
                    "Modbus 点 {ioa} 的数据宽度({width} 寄存器)超出 65535 地址范围, 拒绝发送"
                )));
            }

            let mut guard = inner.transport.lock().await;
            let t = guard.as_mut().ok_or(MasterError::NotConnected)?;

            match kind.as_str() {
                "single" => match area {
                    "coil" => {
                        t.write_single_coil(addr, value != 0.0)
                            .await
                            .map_err(MasterError::SendError)?;
                        Ok(())
                    }
                    "holding_reg" => {
                        let v = encode_u16(dtype, value).map_err(MasterError::SendError)?;
                        t.write_single_register(addr, v)
                            .await
                            .map_err(MasterError::SendError)?;
                        let back = t
                            .read_holding_registers(addr, 1)
                            .await
                            .map_err(MasterError::SendError)?;
                        if back.first().copied() != Some(v) {
                            return Err(MasterError::SendError("写回校验失败".into()));
                        }
                        Ok(())
                    }
                    _ => Err(MasterError::SendError(format!("区 {area} 不支持写命令"))),
                },
                "double" | "step" => {
                    // 步位/双点命令: holding_reg 写 0..3 值。
                    if area != "holding_reg" {
                        return Err(MasterError::SendError(format!("区 {area} 不支持写命令")));
                    }
                    let v = (value as u8).min(3) as u16;
                    t.write_single_register(addr, v)
                        .await
                        .map_err(MasterError::SendError)?;
                    Ok(())
                }
                "setpoint" => {
                    if area != "holding_reg" {
                        return Err(MasterError::SendError(format!("区 {area} 不支持写命令")));
                    }
                    let width = reg_width(dtype);
                    if width == 1 {
                        let v = encode_u16(dtype, value).map_err(MasterError::SendError)?;
                        t.write_single_register(addr, v)
                            .await
                            .map_err(MasterError::SendError)?;
                        let back = t
                            .read_holding_registers(addr, 1)
                            .await
                            .map_err(MasterError::SendError)?;
                        if back.first().copied() != Some(v) {
                            return Err(MasterError::SendError("写回校验失败".into()));
                        }
                    } else {
                        let words = encode_words(dtype, value, byte_order)
                            .map_err(MasterError::SendError)?;
                        t.write_multiple_registers(addr, &words)
                            .await
                            .map_err(MasterError::SendError)?;
                        let back = t
                            .read_holding_registers(addr, 2)
                            .await
                            .map_err(MasterError::SendError)?;
                        if back != words {
                            return Err(MasterError::SendError("写回校验失败".into()));
                        }
                    }
                    Ok(())
                }
                other => Err(MasterError::SendError(format!(
                    "Modbus 不支持命令类型: {other}"
                ))),
            }
        })
    }
}

/// 数据宽度(寄存器数): u32/i32/f32 占 2 个寄存器,其余 1 个。
fn reg_width(data_type: &str) -> usize {
    match data_type {
        "u32" | "i32" | "f32" => 2,
        _ => 1,
    }
}

/// 双寄存器 → u32(按字节序)。big=高字在前(reg[0] 高),little/word_swap=低字在前。
/// P0-6: 对端短响应时不得下标越界 panic,改为返回 Err。
fn regs_to_u32(regs: &[u16], byte_order: &str) -> Result<u32, String> {
    let hi = *regs.get(0).ok_or("寄存器数据不足")?;
    let lo = *regs.get(1).ok_or("寄存器数据不足")?;
    let (hi, lo) = match byte_order {
        "little" | "word_swap" => (lo, hi),
        _ => (hi, lo),
    };
    Ok(((hi as u32) << 16) | lo as u32)
}

/// 按数据类型 + 字节序把寄存器解码为数值。P0-6: 短响应返回 Err 而非 panic。
fn decode_num(regs: &[u16], data_type: &str, byte_order: &str) -> Result<f64, String> {
    match data_type {
        "i16" => Ok((*regs.get(0).ok_or("寄存器数据不足")? as i16) as f64),
        "u32" => Ok(regs_to_u32(regs, byte_order)? as f64),
        "i32" => Ok(regs_to_u32(regs, byte_order)? as i32 as f64),
        "f32" => Ok(f32::from_bits(regs_to_u32(regs, byte_order)?) as f64),
        _ => Ok(*regs.get(0).ok_or("寄存器数据不足")? as f64), // u16 默认
    }
}

/// 按 category 映射 DataPointValue。
fn map_value(category: &str, val: f64) -> DataPointValue {
    match category {
        "KWH" => DataPointValue::IntegratedTotal {
            value: val as i32,
            carry: false,
            sequence: 0,
            adjusted: false,
        },
        "YX" => DataPointValue::SinglePoint { value: val != 0.0 },
        _ => DataPointValue::ShortFloat { value: val as f32 },
    }
}

/// 按 category 映射 ASDU 类型。
fn asdu_for(category: &str) -> AsduTypeId {
    match category {
        "KWH" => AsduTypeId::MItNa1,
        "YX" => AsduTypeId::MSpNa1,
        _ => AsduTypeId::MMeNc1,
    }
}

/// 单寄存器写值编码(逆向 decode_num)。
fn encode_u16(data_type: &str, value: f64) -> Result<u16, String> {
    match data_type {
        "u32" | "i32" | "f32" => {
            Err(format!("{data_type} 需双寄存器写入,不能写单寄存器"))
        }
        "i16" => Ok((value as i16) as u16),
        _ => Ok(value as u16), // u16 默认
    }
}

/// 双寄存器写值拆字(逆向 regs_to_u32): big=高字在前, little/word_swap=低字在前。
fn encode_words(data_type: &str, value: f64, byte_order: &str) -> Result<Vec<u16>, String> {
    let v32: u32 = match data_type {
        "u32" => value as u32,
        "i32" => value as i32 as u32,
        "f32" => (value as f32).to_bits(),
        _ => return Err(format!("{data_type} 非双寄存器类型")),
    };
    let hi = (v32 >> 16) as u16;
    let lo = v32 as u16;
    Ok(match byte_order {
        "little" | "word_swap" => vec![lo, hi],
        _ => vec![hi, lo],
    })
}

/// 链路共用的传输层槽(轮询与遥控共用,但**按单次请求**加锁,不按整轮轮询)。
type SharedTransport = tokio::sync::Mutex<Option<Box<dyn ModbusTransport + Send>>>;

/// Modbus 单请求数量上限(协议规定,超限从站回异常码 3 非法数据值):
/// 0x03/0x04 读寄存器最多 125 个,0x01/0x02 读位最多 2000 个。
const MODBUS_MAX_REGS_READ: u16 = 125;
const MODBUS_MAX_BITS_READ: u16 = 2000;

/// 一个区/分块的读取结果:成功点 + 失败点(应标 invalid) + 错误信息。
///
/// 2026-12 审计:旧实现任一分块/区失败就整轮返回 Err,已读到的其它区/分块
/// 全部丢弃,且连续 3 轮后链路被判 Error —— 一个不支持某功能码或某地址段的
/// 非标从站会让其它正常点位也永远拿不到数据(并陷入重连循环)。现在按块容错:
/// 失败块的点记入 failed(保留旧值并标 invalid),成功块照常入库。
#[derive(Default)]
struct AreaOutcome {
    mapped: Vec<(Point, DataPointValue)>,
    failed: Vec<Point>,
    errors: Vec<String>,
}

/// 读线圈/离散输入区(位打包,连续地址合并批量读),映射 SinglePoint。
async fn read_bits_area(
    transport: &SharedTransport,
    pts: &[&Point],
    discrete: bool,
) -> AreaOutcome {
    let mut out = AreaOutcome::default();
    let mut i = 0;
    while i < pts.len() {
        let start_u32 = pts[i].point_id;
        if !(0..=u16::MAX as i32).contains(&start_u32) {
            out.errors.push(format!("点位 {} 不是合法的 Modbus 地址(0..65535)", start_u32));
            out.failed.push(pts[i].clone());
            i += 1;
            continue;
        }
        let start = start_u32 as u16;
        let mut cnt = 1u16;
        let mut j = i + 1;
        // 连续地址合并,但单请求不得超过 2000 位(超限另起一个请求),
        // 且地址比较用 u32 防止 start+cnt 在 u16 上溢出。
        while j < pts.len()
            && cnt < MODBUS_MAX_BITS_READ
            && pts[j].point_id >= 0
            && pts[j].point_id as u32 == start as u32 + cnt as u32
        {
            cnt += 1;
            j += 1;
        }
        // 只在单次请求期间持锁:一次全量轮询(多批)之间遥控可以插进来,
        // 不再让遥控等完一整轮轮询(2026-12 审计 B5)。
        let bits: Result<Vec<bool>, String> = {
            let mut g = transport.lock().await;
            match g.as_mut() {
                Some(t) => {
                    if discrete {
                        t.read_discrete_inputs(start, cnt).await
                    } else {
                        t.read_coils(start, cnt).await
                    }
                }
                None => {
                    out.errors.push("transport 未建立".into());
                    for k in i..pts.len() {
                        out.failed.push(pts[k].clone());
                    }
                    break;
                }
            }
        };
        match bits {
            Ok(bits) => {
                for k in 0..cnt as usize {
                    let p = pts[i + k].clone();
                    // P0-6: 设备短响应(位不足)不得越界 panic;缺点标 failed。
                    match bits.get(k) {
                        Some(&on) => out.mapped.push((p, DataPointValue::SinglePoint { value: on })),
                        None => out.failed.push(p),
                    }
                }
                if bits.len() < cnt as usize {
                    out.errors.push(format!(
                        "位响应不足: 请求 {cnt} 位(起始 {start}),实际 {} 位",
                        bits.len()
                    ));
                }
            }
            Err(e) => {
                out.errors.push(format!("读位区 {start}+{cnt} 失败: {e}"));
                for k in i..j {
                    out.failed.push(pts[k].clone());
                }
            }
        }
        i = j;
    }
    out
}

/// 读寄存器区(输入/保持,连续地址合并批量读,按数据类型+字节序解码)。
async fn read_regs_area(
    transport: &SharedTransport,
    pts: &[&Point],
    input: bool,
) -> AreaOutcome {
    let mut out = AreaOutcome::default();
    let mut i = 0;
    while i < pts.len() {
        if !(0..=u16::MAX as i32).contains(&pts[i].point_id) {
            out.errors.push(format!("点位 {} 不是合法的 Modbus 地址(0..65535)", pts[i].point_id));
            out.failed.push(pts[i].clone());
            i += 1;
            continue;
        }
        let start = pts[i].point_id as u32;
        let mut end = start + reg_width(&pts[i].modbus_data_type) as u32 - 1;
        if end > u16::MAX as u32 {
            out.errors.push(format!(
                "点位 {} 的数据宽度超出 Modbus 寄存器地址范围", pts[i].point_id
            ));
            out.failed.push(pts[i].clone());
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < pts.len() {
            if pts[j].point_id < 0 { break; }
            let addr = pts[j].point_id as u32;
            if addr <= end + 1 {
                let cand_end = addr + reg_width(&pts[j].modbus_data_type) as u32 - 1;
                if cand_end > u16::MAX as u32 { break; }
                // 单请求寄存器数上限 125(0x03/0x04):超限必须切块,否则从站回异常 3。
                if cand_end - start + 1 > MODBUS_MAX_REGS_READ as u32 { break; }
                end = end.max(cand_end);
                j += 1;
            } else {
                break;
            }
        }
        let cnt = (end - start + 1) as u16;
        let start_addr = start as u16;
        let regs: Result<Vec<u16>, String> = {
            let mut g = transport.lock().await;
            match g.as_mut() {
                Some(t) => {
                    if input {
                        t.read_input_registers(start_addr, cnt).await
                    } else {
                        t.read_holding_registers(start_addr, cnt).await
                    }
                }
                None => {
                    out.errors.push("transport 未建立".into());
                    for k in i..pts.len() {
                        out.failed.push(pts[k].clone());
                    }
                    break;
                }
            }
        };
        match regs {
            Ok(regs) => {
                for k in i..j {
                    let p = pts[k].clone();
                    let offset = (p.point_id as u32 - start) as usize;
                    let width = reg_width(&p.modbus_data_type);
                    // P0-6: 设备短响应(寄存器不足)不得切片越界 panic;该点记 failed。
                    match regs.get(offset..offset + width) {
                        Some(slice) => match decode_num(slice, &p.modbus_data_type, &p.modbus_byte_order) {
                            Ok(v) => {
                                let val = map_value(&p.category, v);
                                out.mapped.push((p, val));
                            }
                            Err(e) => {
                                out.errors.push(format!("点 {} 解码失败: {e}", p.point_id));
                                out.failed.push(p);
                            }
                        },
                        None => {
                            out.errors.push(format!(
                                "寄存器响应不足: 点 {} 需 {width} 个寄存器(偏移 {offset}),实际 {} 个",
                                p.point_id,
                                regs.len()
                            ));
                            out.failed.push(p);
                        }
                    }
                }
            }
            Err(e) => {
                out.errors.push(format!("读寄存器区 {start_addr}+{cnt} 失败: {e}"));
                for k in i..j {
                    out.failed.push(pts[k].clone());
                }
            }
        }
        i = j;
    }
    out
}

/// 单次全量轮询的结果:成功点数/失败点数/错误详情。
struct PollReport {
    mapped: usize,
    failed: usize,
    errors: Vec<String>,
}

/// 单次全量轮询: 按点表四区分组批量读,解码映射写入 received_data。
///
/// 容错语义(2026-12 审计):
/// - 某个区/分块失败不再丢弃其它区已读到的数据;失败点保留旧值并标 quality=invalid;
/// - 只有"一个点都没读到且存在失败点"(全部失败,如断链/全部异常)才返回 Err,
///   由 poll_loop 计入连续失败 → 3 次后判 Error;部分失败仍算本轮成功(链路保持在线)。
async fn poll_once(inner: &Arc<ModbusInner>) -> Result<PollReport, String> {
    let cfg = &inner.config;
    let transport = &inner.transport;

    // 按 Modbus 区分组(空 area 默认 holding_reg,兼容旧点表)。
    let mut by_area: HashMap<&str, Vec<&Point>> = HashMap::new();
    for p in &cfg.points {
        let area = if p.modbus_area.is_empty() { "holding_reg" } else { p.modbus_area.as_str() };
        by_area.entry(area).or_default().push(p);
    }

    let mut mapped: Vec<(Point, DataPointValue)> = Vec::new();
    let mut failed: Vec<Point> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    // 固定区顺序(日志/行为可复现)。
    for area in ["coil", "discrete", "input_reg", "holding_reg"] {
        let Some(pts) = by_area.get_mut(area) else { continue };
        pts.sort_by_key(|p| p.point_id);
        let mut o = match area {
            "coil" => read_bits_area(transport, pts, false).await,
            "discrete" => read_bits_area(transport, pts, true).await,
            "input_reg" => read_regs_area(transport, pts, true).await,
            _ => read_regs_area(transport, pts, false).await,
        };
        mapped.append(&mut o.mapped);
        failed.append(&mut o.failed);
        errors.append(&mut o.errors);
    }

    let mapped_n = mapped.len();
    let failed_n = failed.len();
    if mapped_n == 0 && failed_n > 0 {
        return Err(if errors.is_empty() {
            "Modbus 轮询全部失败".to_string()
        } else {
            errors.join("; ")
        });
    }

    // 写回 received_data(ioa=寄存器地址,按 category 映射 asdu_type/value)。
    {
        let mut rd = inner.received_data.write().await;
        // 失败点:保留上一次的好值,只把 quality 置 invalid(不伪造值 → 不会误发 SOE)。
        for p in &failed {
            let at = asdu_for(&p.category);
            let ioa = p.point_id as u32;
            let existing = rd.ca_map(cfg.ca).and_then(|m| m.get(ioa, at)).cloned();
            if let Some(mut dp) = existing {
                if !dp.quality.iv {
                    dp.quality = QualityFlags::invalid();
                    rd.insert(cfg.ca, dp);
                }
            }
        }
        for (p, value) in mapped {
            let dp = DataPoint {
                ioa: p.point_id as u32,
                asdu_type: asdu_for(&p.category),
                value,
                quality: QualityFlags::good(),
                timestamp: Some(chrono::Utc::now()),
                update_seq: 0,
                test: false,
                group: 0,
            };
            rd.insert(cfg.ca, dp);
        }
    }
    Ok(PollReport { mapped: mapped_n, failed: failed_n, errors })
}

/// 轮询引擎: 周期轮询,连续 3 次失败判 Failed(发送 MasterState::Error)。
/// P0-6: poll_once 包 catch_unwind——解码短响应等 panic 不得让轮询任务静默死亡
/// (poll_handle 已存 inner,但无人巡检 is_finished 时链路会假活: 状态 Connected
/// 却不再出数据)。panic 计入失败计数,3 次后置 Error 退出。
async fn poll_loop(inner: Arc<ModbusInner>) {
    use futures_util::FutureExt;
    let mut tick = tokio::time::interval(inner.config.poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if inner.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        let result = std::panic::AssertUnwindSafe(poll_once(&inner)).catch_unwind().await;
        match result {
            Ok(Ok(report)) => {
                inner.fail_count.store(0, Ordering::SeqCst);
                if !report.errors.is_empty() {
                    // 部分点/区失败:链路保持在线,节流告警(1, 100, 200... 次)。
                    let n = inner.partial_warn.fetch_add(1, Ordering::Relaxed) + 1;
                    if n == 1 || n % 100 == 0 {
                        log::warn!(
                            "Modbus 部分点读取失败(第 {n} 轮,成功 {} 点/失败 {} 点): {}",
                            report.mapped,
                            report.failed,
                            report.errors.join("; ")
                        );
                    }
                }
            }
            Ok(Err(e)) => {
                let n = inner.fail_count.fetch_add(1, Ordering::SeqCst) + 1;
                log::warn!("Modbus 轮询失败({n}/3): {e}");
                if n >= 3 {
                    inner.state_tx.send_replace(MasterState::Error);
                    break;
                }
            }
            Err(_payload) => {
                // panic 兜底: 链路不静默死亡,计入失败计数。
                let n = inner.fail_count.fetch_add(1, Ordering::SeqCst) + 1;
                log::error!("Modbus 轮询 panic 已捕获({n}/3),继续轮询");
                if n >= 3 {
                    inner.state_tx.send_replace(MasterState::Error);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scada_db::Point;
    use std::collections::HashMap;
    use std::future::{ready, Ready};
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_modbus::server::{self, Service};
    use tokio_modbus::{ExceptionCode, Request, Response};

    /// 构造一个 Modbus 测点(简化默认值)。
    fn mk_point(point_id: i32, category: &str, area: &str, data_type: &str) -> Point {
        Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id,
            target_name: format!("P{point_id}"),
            category: category.into(),
            asdu_type_id: 0,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: area.into(),
            modbus_data_type: data_type.into(),
            modbus_byte_order: "big".into(),
        }
    }

    /// 内存保持/输入寄存器从站。
    struct MemRegService {
        holding: StdMutex<HashMap<u16, u16>>,
        input: StdMutex<HashMap<u16, u16>>,
    }

    impl Service for MemRegService {
        type Request = Request<'static>;
        type Response = Response;
        type Exception = ExceptionCode;
        type Future = Ready<Result<Response, ExceptionCode>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            match req {
                Request::ReadHoldingRegisters(addr, cnt) => {
                    let h = self.holding.lock().unwrap();
                    let vals: Vec<u16> = (0..cnt)
                        .map(|i| *h.get(&(addr + i)).unwrap_or(&0))
                        .collect();
                    ready(Ok(Response::ReadHoldingRegisters(vals)))
                }
                Request::ReadInputRegisters(addr, cnt) => {
                    let h = self.input.lock().unwrap();
                    let vals: Vec<u16> = (0..cnt)
                        .map(|i| *h.get(&(addr + i)).unwrap_or(&0))
                        .collect();
                    ready(Ok(Response::ReadInputRegisters(vals)))
                }
                _ => ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    /// 起内存从站,返回其监听地址。
    async fn spawn_mem_server(service: Arc<MemRegService>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = server::tcp::Server::new(listener);
        let svc = {
            let s = service.clone();
            move |_a: std::net::SocketAddr| -> std::io::Result<Option<Arc<MemRegService>>> {
                Ok(Some(s.clone()))
            }
        };
        let on_connected = move |stream, addr| {
            let svc = svc.clone();
            async move { server::tcp::accept_tcp_connection(stream, addr, svc) }
        };
        tokio::spawn(async move {
            let _ = server.serve(&on_connected, |_| {}).await;
        });
        addr
    }

    fn mem_service() -> Arc<MemRegService> {
        let mut holding = HashMap::new();
        holding.insert(100, 1234);
        holding.insert(101, 5678);
        let mut input = HashMap::new();
        input.insert(200, 42);
        Arc::new(MemRegService {
            holding: StdMutex::new(holding),
            input: StdMutex::new(input),
        })
    }

    /// TCP transport 往返: read_holding_registers 读到预设值。
    #[tokio::test]
    async fn tcp_transport_read_holding_roundtrip() {
        let svc = mem_service();
        let addr = spawn_mem_server(svc).await;
        let mut t = TcpTransport::connect(addr, 1).await.unwrap();
        let vals = t.read_holding_registers(100, 2).await.unwrap();
        assert_eq!(vals, vec![1234, 5678]);
        let ins = t.read_input_registers(200, 1).await.unwrap();
        assert_eq!(ins, vec![42]);
    }

    /// ModbusMaster 轮询一轮后 received_data 出现对应 IOA 的 ShortFloat 点。
    #[tokio::test]
    async fn master_poll_writes_shortfloat_points() {
        let svc = mem_service();
        let addr = spawn_mem_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(20),
            ca: 1,
            points: vec![
                mk_point(100, "YC", "holding_reg", "u16"),
                mk_point(101, "YC", "holding_reg", "u16"),
                mk_point(200, "YC", "input_reg", "u16"),
            ],
        });
        m.connect().await.unwrap();
        assert_eq!(m.state(), MasterState::Connected);

        // 等轮询引擎写入数据。
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if m.received_data().read().await.total_len() >= 3 {
                break;
            }
        }
        let points = {
            let rd = m.received_data().read().await;
            let mut pts: Vec<(u32, f32)> = rd
                .all_sorted()
                .into_iter()
                .map(|(_, p)| (p.ioa, match p.value {
                    DataPointValue::ShortFloat { value } => value,
                    _ => panic!("期望 ShortFloat"),
                }))
                .collect();
            pts.sort_by_key(|(ioa, _)| *ioa);
            pts
        };
        assert_eq!(
            points,
            vec![(100, 1234.0), (101, 5678.0), (200, 42.0)],
            "轮询后 received_data 应含三个 ShortFloat 点"
        );
        m.disconnect().await.unwrap();
    }

    /// 连续读失败 3 次 → state 迁移到 Error(判 Failed)。
    #[tokio::test]
    async fn master_fails_after_3_consecutive_errors() {
        // 起一个只 accept 不响应的 TCP listener: 连接能建立,读请求会因对端
        // 关闭/无响应而失败。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                drop(stream); // 立即关闭,触发客户端读错误
            }
        });

        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(30),
            ca: 1,
            points: vec![mk_point(100, "YC", "holding_reg", "u16")],
        });
        m.connect().await.unwrap();
        assert_eq!(m.state(), MasterState::Connected);

        // 等待轮询失败 3 次(每次 30ms,留足余量)。
        let mut got_error = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if m.state() == MasterState::Error {
                got_error = true;
                break;
            }
        }
        assert!(got_error, "连续 3 次读失败后应判 Failed(Error)");
    }
}

#[cfg(test)]
mod step2_tests {
    use crate::modbus::rtu::RtuTransport;
    use crate::modbus::udp::UdpTransport;
    use crate::modbus::ModbusTransport;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;
    use std::sync::Arc;
    use tokio::net::UdpSocket;

    /// RTU: 串口打开失败返回明确错误(不 panic)。
    #[test]
    fn rtu_open_nonexistent_port_errors() {
        let r = RtuTransport::open("/dev/nonexistent_modbus_xyz", 9600, 8, 1, "none", 1);
        assert!(r.is_err(), "打开不存在的串口应返回错误");
        let e = r.err().unwrap();
        assert!(e.contains("串口打开失败"), "错误信息应明确: {e}");
    }

    /// RTU: 构造 + 委托逻辑编译可用(通过打开失败路径验证 open 分支执行到 SerialStream::open)。
    #[test]
    fn rtu_builder_accepts_params() {
        // 不真实打开设备,仅验证参数转换不 panic(坏参数也走默认值)。
        let r = RtuTransport::open("/dev/nonexistent_modbus_xyz", 115200, 8, 2, "even", 7);
        assert!(r.is_err());
    }

    /// UDP: loopback 回环从站验证 read_holding_registers / write_single_register 往返。
    #[tokio::test]
    async fn udp_read_holding_and_write_register_roundtrip() {
        let holding = Arc::new(StdMutex::new(HashMap::<u16, u16>::new()));
        holding.lock().unwrap().insert(100, 1234);
        holding.lock().unwrap().insert(101, 5678);

        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let srv_addr = server.local_addr().unwrap();

        let h = holding.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                let (n, from) = match server.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let req = &buf[..n];
                if n < 8 {
                    continue;
                }
                let tx = req[0..2].to_vec();
                let unit = req[6];
                let func = req[7];
                let resp_pdu: Vec<u8> = match func {
                    0x03 => {
                        let addr = u16::from_be_bytes([req[8], req[9]]);
                        let cnt = u16::from_be_bytes([req[10], req[11]]);
                        let mut pdu = vec![0x03, (cnt * 2) as u8];
                        let h = h.lock().unwrap();
                        for i in 0..cnt {
                            let v = *h.get(&(addr + i)).unwrap_or(&0);
                            pdu.extend_from_slice(&v.to_be_bytes());
                        }
                        pdu
                    }
                    0x06 => {
                        // write single register: echo PDU
                        req[7..12].to_vec()
                    }
                    other => vec![other | 0x80, 0x01], // IllegalFunction
                };
                let mut resp = Vec::new();
                resp.extend_from_slice(&tx);
                resp.extend_from_slice(&[0x00, 0x00]);
                let len = (1 + resp_pdu.len()) as u16;
                resp.extend_from_slice(&len.to_be_bytes());
                resp.push(unit);
                resp.extend_from_slice(&resp_pdu);
                let _ = server.send_to(&resp, from).await;
            }
        });

        let mut t = UdpTransport::connect(srv_addr, 1).await.unwrap();
        let vals = t.read_holding_registers(100, 2).await.unwrap();
        assert_eq!(vals, vec![1234, 5678]);

        // 写寄存器: 从站 echo 响应,客户端校验功能码匹配即可成功。
        t.write_single_register(100, 999).await.unwrap();
        // 再读回验证从站侧已被写入(从站简化实现不真正改内存,这里只验证往返不报错)。
        let _ = t.read_holding_registers(100, 2).await.unwrap();
    }

    /// UDP: 事务 ID 递增 + 超时重传路径(连不存在的地址,应返回超时错误)。
    #[tokio::test]
    async fn udp_timeout_returns_error() {
        // 绑定一个本地 socket 但不运行任何从站,目标地址无监听 → 读超时。
        let srv = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = srv.local_addr().unwrap();
        drop(srv); // 关闭,后续数据报无人接收

        let mut t = UdpTransport::connect(addr, 1).await.unwrap();
        let r = t.read_holding_registers(100, 1).await;
        assert!(r.is_err(), "无从站响应应返回错误(超时/无响应)");
    }

    /// P0-6 回归: UDP 短响应(字节数与请求不一致)必须被拒绝,不得让上层切片越界。
    #[tokio::test]
    async fn udp_short_response_rejected() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let srv_addr = server.local_addr().unwrap();

        // 0 → 寄存器请求(2 个)回 1 个寄存器;1 → 位请求(16 位)回 1 字节。
        let mode = Arc::new(StdMutex::new(0usize));
        let m = mode.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                let (n, from) = match server.recv_from(&mut buf).await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let req = &buf[..n];
                if n < 8 {
                    continue;
                }
                let tx = req[0..2].to_vec();
                let unit = req[6];
                let func = req[7];
                let cur = { *m.lock().unwrap() };
                *m.lock().unwrap() += 1;
                let resp_pdu: Vec<u8> = match (func, cur) {
                    (0x03, 0) => vec![0x03, 0x02, 0x00, 0x2A], // 请求 2 寄存器只回 1
                    (0x01, 1) => vec![0x01, 0x01, 0xFF],      // 请求 16 位只回 1 字节
                    other => vec![other.0 | 0x80, 0x01],
                };
                let mut resp = Vec::new();
                resp.extend_from_slice(&tx);
                resp.extend_from_slice(&[0x00, 0x00]);
                resp.extend_from_slice(&((1 + resp_pdu.len()) as u16).to_be_bytes());
                resp.push(unit);
                resp.extend_from_slice(&resp_pdu);
                let _ = server.send_to(&resp, from).await;
            }
        });

        let mut t = UdpTransport::connect(srv_addr, 1).await.unwrap();
        let r1 = t.read_holding_registers(100, 2).await;
        assert!(r1.is_err(), "寄存器短响应应被拒绝,实际 {r1:?}");
        let r2 = t.read_coils(10, 16).await;
        assert!(r2.is_err(), "位短响应应被拒绝,实际 {r2:?}");
    }
}

#[cfg(test)]
mod step3_tests {
    use super::*;
    use crate::scada_db::Point;
    use std::collections::HashMap;
    use std::future::{ready, Ready};
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_modbus::server::{self, Service};
    use tokio_modbus::{ExceptionCode, Request, Response};

    /// 四区内存从站(线圈/离散输入/保持/输入寄存器)。
    struct FourAreaService {
        coils: StdMutex<HashMap<u16, bool>>,
        discrete: StdMutex<HashMap<u16, bool>>,
        holding: StdMutex<HashMap<u16, u16>>,
        input: StdMutex<HashMap<u16, u16>>,
    }

    impl Service for FourAreaService {
        type Request = Request<'static>;
        type Response = Response;
        type Exception = ExceptionCode;
        type Future = Ready<Result<Response, ExceptionCode>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            let bits = |m: &StdMutex<HashMap<u16, bool>>, addr: u16, cnt: u16| -> Vec<bool> {
                let g = m.lock().unwrap();
                (0..cnt).map(|i| *g.get(&(addr + i)).unwrap_or(&false)).collect()
            };
            let regs = |m: &StdMutex<HashMap<u16, u16>>, addr: u16, cnt: u16| -> Vec<u16> {
                let g = m.lock().unwrap();
                (0..cnt).map(|i| *g.get(&(addr + i)).unwrap_or(&0)).collect()
            };
            match req {
                Request::ReadCoils(addr, cnt) => {
                    ready(Ok(Response::ReadCoils(bits(&self.coils, addr, cnt))))
                }
                Request::ReadDiscreteInputs(addr, cnt) => {
                    ready(Ok(Response::ReadDiscreteInputs(bits(&self.discrete, addr, cnt))))
                }
                Request::ReadHoldingRegisters(addr, cnt) => {
                    ready(Ok(Response::ReadHoldingRegisters(regs(&self.holding, addr, cnt))))
                }
                Request::ReadInputRegisters(addr, cnt) => {
                    ready(Ok(Response::ReadInputRegisters(regs(&self.input, addr, cnt))))
                }
                _ => ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    fn four_area_service() -> Arc<FourAreaService> {
        let mut coils = HashMap::new();
        coils.insert(10, true);
        let mut discrete = HashMap::new();
        discrete.insert(20, false);
        let mut holding = HashMap::new();
        holding.insert(100, 1234);
        let mut input = HashMap::new();
        input.insert(200, 42);
        Arc::new(FourAreaService {
            coils: StdMutex::new(coils),
            discrete: StdMutex::new(discrete),
            holding: StdMutex::new(holding),
            input: StdMutex::new(input),
        })
    }

    async fn spawn_four_area_server(svc: Arc<FourAreaService>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = server::tcp::Server::new(listener);
        let svc = {
            let s = svc.clone();
            move |_a: std::net::SocketAddr| -> std::io::Result<Option<Arc<FourAreaService>>> {
                Ok(Some(s.clone()))
            }
        };
        let on_connected = move |stream, addr| {
            let svc = svc.clone();
            async move { server::tcp::accept_tcp_connection(stream, addr, svc) }
        };
        tokio::spawn(async move {
            let _ = server.serve(&on_connected, |_| {}).await;
        });
        addr
    }

    fn mk_point(point_id: i32, category: &str, area: &str, data_type: &str) -> Point {
        Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id,
            target_name: format!("P{point_id}"),
            category: category.into(),
            asdu_type_id: 0,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: area.into(),
            modbus_data_type: data_type.into(),
            modbus_byte_order: "big".into(),
        }
    }

    /// 数据类型 + 字节序解码断言。
    #[test]
    fn decode_data_types_and_byte_orders() {
        assert_eq!(decode_num(&[1234], "u16", "big").unwrap(), 1234.0);
        assert_eq!(decode_num(&[0xFFFF], "i16", "big").unwrap(), -1.0);
        // u32 big: reg[0]=高字, reg[1]=低字。
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "big").unwrap(), 0x1234_5678 as f64);
        // little / word_swap: reg[0]=低字。
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "little").unwrap(), 0x5678_1234 as f64);
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "word_swap").unwrap(), 0x5678_1234 as f64);
        // i32 big 负数。
        assert_eq!(decode_num(&[0xFFFF, 0xFFFF], "i32", "big").unwrap(), -1.0);
        // f32 big: 1.0f32 = 0x3F800000。
        assert_eq!(decode_num(&[0x3F80, 0x0000], "f32", "big").unwrap(), 1.0);
    }

    /// P0-6 回归: 设备短响应一律返回 Err,不得切片/下标越界 panic。
    #[test]
    fn short_registers_return_err_not_panic() {
        assert!(decode_num(&[], "u16", "big").is_err(), "空切片 u16 应 Err");
        assert!(decode_num(&[0x1234], "u32", "big").is_err(), "u32 缺低字应 Err");
        assert!(decode_num(&[1], "f32", "big").is_err(), "f32 缺低字应 Err");
        assert!(regs_to_u32(&[1], "big").is_err(), "双寄存器缺第二个应 Err");
        assert!(regs_to_u32(&[], "big").is_err(), "空切片应 Err");
    }

    /// 短响应的 mock transport: 寄存器请求 2 个只回 1 个,位请求 2 个只回 1 个。
    struct ShortResponseTransport;

    impl ModbusTransport for ShortResponseTransport {
        fn read_coils(
            &mut self,
            _addr: u16,
            _cnt: u16,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
            Box::pin(async { Ok(vec![true]) })
        }
        fn read_discrete_inputs(
            &mut self,
            _addr: u16,
            _cnt: u16,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
            Box::pin(async { Ok(vec![true]) })
        }
        fn read_input_registers(
            &mut self,
            _addr: u16,
            _cnt: u16,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
            Box::pin(async { Ok(vec![1]) })
        }
        fn read_holding_registers(
            &mut self,
            _addr: u16,
            _cnt: u16,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
            Box::pin(async { Ok(vec![1]) })
        }
        fn write_single_coil(
            &mut self,
            _addr: u16,
            _v: bool,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
        fn write_single_register(
            &mut self,
            _addr: u16,
            _v: u16,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
        fn write_multiple_registers(
            &mut self,
            _addr: u16,
            _values: &[u16],
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
    }

    /// P0-6 回归: read_regs_area / read_bits_area 短响应返回 Err 而非 panic。
    #[tokio::test]
    async fn area_decode_short_response_returns_err() {
        // 请求 1 个 u32(需 2 个寄存器),响应仅 1 个 → Err。
        let p100 = mk_point(100, "YC", "holding_reg", "u32");
        let pts = vec![&p100];
        let t: SharedTransport = tokio::sync::Mutex::new(Some(Box::new(ShortResponseTransport)));
        let r = read_regs_area(&t, &pts, false).await;
        assert!(r.mapped.is_empty() && !r.failed.is_empty() && !r.errors.is_empty(), "寄存器短响应应拒绝且标记失败点, 实际 mapped={} failed={} errors={:?}", r.mapped.len(), r.failed.len(), r.errors);

        // 请求 2 位,响应仅 1 位 → 缺的点记 failed,不得越界 panic。
        let p10 = mk_point(10, "YX", "coil", "u16");
        let p11 = mk_point(11, "YX", "coil", "u16");
        let pts = vec![&p10, &p11];
        let t: SharedTransport = tokio::sync::Mutex::new(Some(Box::new(ShortResponseTransport)));
        let r = read_bits_area(&t, &pts, false).await;
        assert_eq!(r.mapped.len(), 1, "第 1 位仍可解码");
        assert_eq!(r.failed.len(), 1, "缺的第 2 位应记 failed");
        assert!(!r.errors.is_empty(), "应给出短响应错误");
    }


    /// 记录每次批量读请求的 (起始地址, 数量), 用于校验单请求上限切块。
    struct RecordingTransport {
        calls: Arc<StdMutex<Vec<(u16, u16)>>>,
    }
    impl ModbusTransport for RecordingTransport {
        fn read_coils(&mut self, addr: u16, cnt: u16) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
            self.calls.lock().unwrap().push((addr, cnt));
            Box::pin(async move { Ok(vec![false; cnt as usize]) })
        }
        fn read_discrete_inputs(&mut self, addr: u16, cnt: u16) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
            self.calls.lock().unwrap().push((addr, cnt));
            Box::pin(async move { Ok(vec![false; cnt as usize]) })
        }
        fn read_input_registers(&mut self, addr: u16, cnt: u16) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
            self.calls.lock().unwrap().push((addr, cnt));
            Box::pin(async move { Ok(vec![0u16; cnt as usize]) })
        }
        fn read_holding_registers(&mut self, addr: u16, cnt: u16) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
            self.calls.lock().unwrap().push((addr, cnt));
            Box::pin(async move { Ok(vec![0u16; cnt as usize]) })
        }
        fn write_single_coil(&mut self, _a: u16, _v: bool) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
        fn write_single_register(&mut self, _a: u16, _v: u16) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
        fn write_multiple_registers(&mut self, _a: u16, _v: &[u16]) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Err("not implemented".into()) })
        }
    }

    /// B1 回归: 连续 300 个保持寄存器必须按 125 上限切块(否则从站回异常码 3)。
    #[tokio::test]
    async fn reg_read_splits_at_125_and_covers_all_points() {
        let pts: Vec<Point> = (0..300).map(|i| mk_point(i, "YC", "holding_reg", "u16")).collect();
        let refs: Vec<&Point> = pts.iter().collect();
        let calls = Arc::new(StdMutex::new(Vec::new()));
        let t: SharedTransport = tokio::sync::Mutex::new(Some(Box::new(RecordingTransport { calls: calls.clone() })));
        let area = read_regs_area(&t, &refs, false).await;
        assert!(area.errors.is_empty(), "无错误: {:?}", area.errors);
        let got = area.mapped;
        assert_eq!(got.len(), 300, "300 个点都要读到");
        let calls = calls.lock().unwrap().clone();
        assert!(calls.len() >= 3, "300 个寄存器至少 3 个请求, 实际 {:?}", calls);
        for (addr, cnt) in &calls {
            assert!(*cnt <= 125, "单请求寄存器数不得超 125, 实际 addr={addr} cnt={cnt}");
        }
        // 覆盖连续性: 首尾地址与实际请求量之和一致。
        let total: u32 = calls.iter().map(|(_, c)| *c as u32).sum();
        assert_eq!(total, 300, "切块后总量应等于点数, 实际 {calls:?}");
    }

    /// 地址越界(u16 溢出)返回 Err, 不再在 debug 下 panic / release 下回绕。
    #[tokio::test]
    async fn reg_read_rejects_out_of_range_address() {
        let p = mk_point(65535, "YC", "holding_reg", "u32"); // 2 个寄存器 → 超出 65535
        let refs = vec![&p];
        let calls = Arc::new(StdMutex::new(Vec::new()));
        let t: SharedTransport = tokio::sync::Mutex::new(Some(Box::new(RecordingTransport { calls })));
        let r = read_regs_area(&t, &refs, false).await;
        assert!(r.mapped.is_empty() && !r.failed.is_empty() && !r.errors.is_empty(), "65535+2 个寄存器越界应拒绝并记失败点, 实际 mapped={} failed={}", r.mapped.len(), r.failed.len());
    }

    /// B1 回归: 连续 2500 个线圈必须按 2000 上限切块。
    #[tokio::test]
    async fn bit_read_splits_at_2000() {
        let pts: Vec<Point> = (0..2500).map(|i| mk_point(i, "YX", "coil", "u16")).collect();
        let refs: Vec<&Point> = pts.iter().collect();
        let calls = Arc::new(StdMutex::new(Vec::new()));
        let t: SharedTransport = tokio::sync::Mutex::new(Some(Box::new(RecordingTransport { calls: calls.clone() })));
        let area = read_bits_area(&t, &refs, false).await;
        assert!(area.errors.is_empty(), "无错误: {:?}", area.errors);
        let got = area.mapped;
        assert_eq!(got.len(), 2500);
        let calls = calls.lock().unwrap().clone();
        for (addr, cnt) in &calls {
            assert!(*cnt <= 2000, "单请求位数不得超 2000, 实际 addr={addr} cnt={cnt}");
        }
        assert_eq!(calls.iter().map(|(_, c)| *c as u32).sum::<u32>(), 2500);
    }

    /// 四区 + category 映射断言。
    #[test]
    fn map_value_and_asdu_by_category() {
        assert!(matches!(map_value("YX", 1.0), DataPointValue::SinglePoint { value: true }));
        assert!(matches!(map_value("YC", 3.5), DataPointValue::ShortFloat { value } if value == 3.5));
        assert!(matches!(map_value("KWH", 100.0), DataPointValue::IntegratedTotal { value: 100, .. }));
        assert_eq!(asdu_for("YX"), AsduTypeId::MSpNa1);
        assert_eq!(asdu_for("YC"), AsduTypeId::MMeNc1);
        assert_eq!(asdu_for("KWH"), AsduTypeId::MItNa1);
    }

    /// 四区端到端: 线圈→SinglePoint(YX), 离散→SinglePoint(YX),
    /// 保持/输入寄存器→ShortFloat(YC)。
    #[tokio::test]
    async fn four_area_poll_maps_all_areas() {
        let svc = four_area_service();
        let addr = spawn_four_area_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(20),
            ca: 1,
            points: vec![
                mk_point(10, "YX", "coil", "u16"),
                mk_point(20, "YX", "discrete", "u16"),
                mk_point(100, "YC", "holding_reg", "u16"),
                mk_point(200, "YC", "input_reg", "u16"),
            ],
        });
        m.connect().await.unwrap();

        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if m.received_data().read().await.total_len() >= 4 {
                break;
            }
        }
        let pts: HashMap<u32, (AsduTypeId, DataPointValue)> = {
            let rd = m.received_data().read().await;
            rd.all_sorted()
                .into_iter()
                .map(|(_, p)| (p.ioa, (p.asdu_type, p.value.clone())))
                .collect()
        };
        assert_eq!(pts.len(), 4);
        assert!(matches!(&pts[&10], (AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: true })));
        assert!(matches!(&pts[&20], (AsduTypeId::MSpNa1, DataPointValue::SinglePoint { value: false })));
        assert!(matches!(&pts[&100], (AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value }) if *value == 1234.0));
        assert!(matches!(&pts[&200], (AsduTypeId::MMeNc1, DataPointValue::ShortFloat { value }) if *value == 42.0));
        m.disconnect().await.unwrap();
    }
}

#[cfg(test)]
mod step4_tests {
    use super::*;
    use crate::scada_db::Point;
    use crate::scada_runtime::ProtocolMaster;
    use std::collections::HashMap;
    use std::future::{ready, Ready};
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_modbus::server::{self, Service};
    use tokio_modbus::{ExceptionCode, Request, Response};

    /// 支持读 + 写的内存从站(线圈 + 保持寄存器)。broken_addrs 里的地址写后不生效。
    struct WriteService {
        coils: Arc<StdMutex<HashMap<u16, bool>>>,
        holding: Arc<StdMutex<HashMap<u16, u16>>>,
        broken_addrs: Vec<u16>,
    }

    impl Service for WriteService {
        type Request = Request<'static>;
        type Response = Response;
        type Exception = ExceptionCode;
        type Future = Ready<Result<Response, ExceptionCode>>;

        fn call(&self, req: Self::Request) -> Self::Future {
            match req {
                Request::ReadCoils(addr, cnt) => {
                    let g = self.coils.lock().unwrap();
                    let v = (0..cnt).map(|i| *g.get(&(addr + i)).unwrap_or(&false)).collect();
                    ready(Ok(Response::ReadCoils(v)))
                }
                Request::ReadHoldingRegisters(addr, cnt) => {
                    let g = self.holding.lock().unwrap();
                    let v = (0..cnt).map(|i| *g.get(&(addr + i)).unwrap_or(&0)).collect();
                    ready(Ok(Response::ReadHoldingRegisters(v)))
                }
                Request::WriteSingleCoil(addr, coil) => {
                    self.coils.lock().unwrap().insert(addr, coil);
                    ready(Ok(Response::WriteSingleCoil(addr, coil)))
                }
                Request::WriteSingleRegister(addr, word) => {
                    if !self.broken_addrs.contains(&addr) {
                        self.holding.lock().unwrap().insert(addr, word);
                    }
                    ready(Ok(Response::WriteSingleRegister(addr, word)))
                }
                Request::WriteMultipleRegisters(addr, words) => {
                    let mut g = self.holding.lock().unwrap();
                    for (i, w) in words.iter().enumerate() {
                        if !self.broken_addrs.contains(&(addr + i as u16)) {
                            g.insert(addr + i as u16, *w);
                        }
                    }
                    ready(Ok(Response::WriteMultipleRegisters(addr, words.len() as u16)))
                }
                _ => ready(Err(ExceptionCode::IllegalFunction)),
            }
        }
    }

    fn write_service(broken: Vec<u16>) -> (Arc<WriteService>, Arc<StdMutex<HashMap<u16, bool>>>, Arc<StdMutex<HashMap<u16, u16>>>) {
        let coils = Arc::new(StdMutex::new(HashMap::new()));
        let holding = Arc::new(StdMutex::new(HashMap::new()));
        holding.lock().unwrap().insert(100, 0);
        let svc = Arc::new(WriteService {
            coils: coils.clone(),
            holding: holding.clone(),
            broken_addrs: broken,
        });
        (svc, coils, holding)
    }

    async fn spawn_write_server(svc: Arc<WriteService>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = server::tcp::Server::new(listener);
        let svc = {
            let s = svc.clone();
            move |_a: std::net::SocketAddr| -> std::io::Result<Option<Arc<WriteService>>> {
                Ok(Some(s.clone()))
            }
        };
        let on_connected = move |stream, addr| {
            let svc = svc.clone();
            async move { server::tcp::accept_tcp_connection(stream, addr, svc) }
        };
        tokio::spawn(async move {
            let _ = server.serve(&on_connected, |_| {}).await;
        });
        addr
    }

    fn mk_point(point_id: i32, category: &str, area: &str, data_type: &str) -> Point {
        Point {
            id: 0,
            station_id: "RTU001".into(),
            point_id,
            target_name: format!("P{point_id}"),
            category: category.into(),
            asdu_type_id: 0,
            unit: String::new(),
            scale: None,
            offset: None,
            invert: false,
            range_lo: None,
            range_hi: None,
            modbus_area: area.into(),
            modbus_data_type: data_type.into(),
            modbus_byte_order: "big".into(),
        }
    }

    /// 双寄存器拆字(逆向 regs_to_u32)。
    #[test]
    fn encode_words_splits_by_byte_order() {
        // f32 1.0 = 0x3F800000。
        assert_eq!(encode_words("f32", 1.0, "big").unwrap(), vec![0x3F80, 0x0000]);
        assert_eq!(encode_words("f32", 1.0, "little").unwrap(), vec![0x0000, 0x3F80]);
        assert_eq!(encode_words("f32", 1.0, "word_swap").unwrap(), vec![0x0000, 0x3F80]);
        assert_eq!(encode_words("u32", 0x1234_5678u32 as f64, "big").unwrap(), vec![0x1234, 0x5678]);
        assert_eq!(encode_words("u32", 0x1234_5678u32 as f64, "little").unwrap(), vec![0x5678, 0x1234]);
        assert!(encode_words("u16", 1.0, "big").is_err(), "单寄存器类型应拒绝拆字");
    }

    /// 写线圈: single + area=coil → write_single_coil,从站线圈翻转,read_coils 读回一致。
    #[tokio::test]
    async fn write_single_coil_flips_and_reads_back() {
        let (svc, coils, _) = write_service(vec![]);
        let addr = spawn_write_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(1000),
            ca: 1,
            points: vec![mk_point(10, "YX", "coil", "u16")],
        });
        m.connect().await.unwrap();
        m.send_control("single".into(), 10, 1.0, false, 0, 1).await.unwrap();
        assert_eq!(*coils.lock().unwrap().get(&10).unwrap_or(&false), true);
        m.send_control("single".into(), 10, 0.0, false, 0, 1).await.unwrap();
        assert_eq!(*coils.lock().unwrap().get(&10).unwrap_or(&true), false);
        m.disconnect().await.unwrap();
    }

    /// 写保持寄存器 + read-back 校验通过(从站正常写)。
    #[tokio::test]
    async fn write_single_register_readback_ok() {
        let (svc, _, holding) = write_service(vec![]);
        let addr = spawn_write_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(1000),
            ca: 1,
            points: vec![mk_point(100, "YC", "holding_reg", "u16")],
        });
        m.connect().await.unwrap();
        m.send_control("single".into(), 100, 777.0, false, 0, 1).await.unwrap();
        assert_eq!(*holding.lock().unwrap().get(&100).unwrap(), 777);
        m.disconnect().await.unwrap();
    }

    /// 写后读回不一致(从站写不生效)→ 返回「写回校验失败」。
    #[tokio::test]
    async fn write_register_readback_mismatch_errors() {
        let (svc, _, _) = write_service(vec![100]); // 地址 100 写后不生效
        let addr = spawn_write_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(1000),
            ca: 1,
            points: vec![mk_point(100, "YC", "holding_reg", "u16")],
        });
        m.connect().await.unwrap();
        let r = m.send_control("single".into(), 100, 777.0, false, 0, 1).await;
        assert!(r.is_err(), "读回不一致应返回错误");
        assert!(r.unwrap_err().to_string().contains("写回校验失败"));
        m.disconnect().await.unwrap();
    }

    /// setpoint 双寄存器 f32: write_multiple_registers 拆字 + read-back 校验。
    #[tokio::test]
    async fn setpoint_f32_writes_two_registers() {
        let (svc, _, holding) = write_service(vec![]);
        let addr = spawn_write_server(svc).await;
        let mut m = ModbusMaster::new(ModbusConfig {
            transport: TransportConfig::Tcp { addr },
            slave_id: 1,
            poll_interval: Duration::from_millis(1000),
            ca: 1,
            points: vec![mk_point(100, "YC", "holding_reg", "f32")],
        });
        m.connect().await.unwrap();
        m.send_control("setpoint".into(), 100, 1.0, false, 0, 1).await.unwrap();
        let h = holding.lock().unwrap();
        // big 字节序: 1.0f32 = 0x3F800000 → [0x3F80, 0x0000]。
        assert_eq!(*h.get(&100).unwrap(), 0x3F80);
        assert_eq!(*h.get(&101).unwrap(), 0x0000);
        m.disconnect().await.unwrap();
    }
}

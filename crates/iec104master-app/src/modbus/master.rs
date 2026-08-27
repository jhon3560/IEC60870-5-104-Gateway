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
                stop_flag: AtomicBool::new(false),
                poll_handle: Mutex::new(None),
            }),
        }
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
            // 按传输层枚举构造 transport: Tcp / Udp / Rtu。
            let transport: Box<dyn ModbusTransport + Send> = match &inner.config.transport {
                TransportConfig::Tcp { addr } => Box::new(
                    TcpTransport::connect(*addr, inner.config.slave_id)
                        .await
                        .map_err(MasterError::ConnectionError)?,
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
        Box::pin(async move { poll_once(&inner).await.map_err(MasterError::ConnectionError) })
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
            match kind.as_str() {
                // 步骤1: single 分支写保持寄存器(线圈写留给步骤4,含 area 区分)。
                "single" => {
                    let mut guard = inner.transport.lock().await;
                    let t = guard.as_mut().ok_or(MasterError::NotConnected)?;
                    t.write_single_register(ioa as u16, value as u16)
                        .await
                        .map_err(MasterError::SendError)
                }
                other => Err(MasterError::SendError(format!(
                    "Modbus 暂不支持命令类型: {other}"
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
fn regs_to_u32(regs: &[u16], byte_order: &str) -> u32 {
    let (hi, lo) = match byte_order {
        "little" | "word_swap" => (regs[1], regs[0]),
        _ => (regs[0], regs[1]),
    };
    ((hi as u32) << 16) | lo as u32
}

/// 按数据类型 + 字节序把寄存器解码为数值。
fn decode_num(regs: &[u16], data_type: &str, byte_order: &str) -> f64 {
    match data_type {
        "i16" => (regs[0] as i16) as f64,
        "u32" => regs_to_u32(regs, byte_order) as f64,
        "i32" => regs_to_u32(regs, byte_order) as i32 as f64,
        "f32" => f32::from_bits(regs_to_u32(regs, byte_order)) as f64,
        _ => regs[0] as f64, // u16 默认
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

/// 读线圈/离散输入区(位打包,连续地址合并批量读),映射 SinglePoint。
async fn read_bits_area(
    transport: &mut (dyn ModbusTransport + Send),
    pts: &[&Point],
    discrete: bool,
) -> Result<Vec<(Point, DataPointValue)>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pts.len() {
        let start = pts[i].point_id as u16;
        let mut cnt = 1u16;
        let mut j = i + 1;
        while j < pts.len() && pts[j].point_id as u16 == start + cnt {
            cnt += 1;
            j += 1;
        }
        let bits = if discrete {
            transport.read_discrete_inputs(start, cnt).await?
        } else {
            transport.read_coils(start, cnt).await?
        };
        for k in 0..cnt as usize {
            let p = pts[i + k].clone();
            out.push((p, DataPointValue::SinglePoint { value: bits[k] }));
        }
        i = j;
    }
    Ok(out)
}

/// 读寄存器区(输入/保持,连续地址合并批量读,按数据类型+字节序解码)。
async fn read_regs_area(
    transport: &mut (dyn ModbusTransport + Send),
    pts: &[&Point],
    input: bool,
) -> Result<Vec<(Point, DataPointValue)>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pts.len() {
        let start = pts[i].point_id as u16;
        let mut end = start + reg_width(&pts[i].modbus_data_type) as u16 - 1;
        let mut j = i + 1;
        while j < pts.len() {
            let addr = pts[j].point_id as u16;
            if addr <= end + 1 {
                end = end.max(addr + reg_width(&pts[j].modbus_data_type) as u16 - 1);
                j += 1;
            } else {
                break;
            }
        }
        let cnt = end - start + 1;
        let regs = if input {
            transport.read_input_registers(start, cnt).await?
        } else {
            transport.read_holding_registers(start, cnt).await?
        };
        for k in i..j {
            let p = pts[k].clone();
            let offset = (p.point_id as u16 - start) as usize;
            let width = reg_width(&p.modbus_data_type);
            let v = decode_num(&regs[offset..offset + width], &p.modbus_data_type, &p.modbus_byte_order);
            let val = map_value(&p.category, v);
            out.push((p, val));
        }
        i = j;
    }
    Ok(out)
}

/// 单次全量轮询: 按点表四区分组批量读,解码映射写入 received_data。
async fn poll_once(inner: &Arc<ModbusInner>) -> Result<(), String> {
    let mut guard = inner.transport.lock().await;
    let transport = guard.as_mut().ok_or("transport 未建立")?;
    let cfg = &inner.config;

    // 按 Modbus 区分组(空 area 默认 holding_reg,兼容旧点表)。
    let mut by_area: HashMap<&str, Vec<&Point>> = HashMap::new();
    for p in &cfg.points {
        let area = if p.modbus_area.is_empty() { "holding_reg" } else { p.modbus_area.as_str() };
        by_area.entry(area).or_default().push(p);
    }

    let mut mapped: Vec<(Point, DataPointValue)> = Vec::new();
    for (area, pts) in by_area.iter_mut() {
        pts.sort_by_key(|p| p.point_id);
        let t: &mut (dyn ModbusTransport + Send) = &mut **transport;
        match *area {
            "coil" => mapped.extend(read_bits_area(t, pts, false).await?),
            "discrete" => mapped.extend(read_bits_area(t, pts, true).await?),
            "input_reg" => mapped.extend(read_regs_area(t, pts, true).await?),
            "holding_reg" => mapped.extend(read_regs_area(t, pts, false).await?),
            _ => {}
        }
    }

    // 写回 received_data(ioa=寄存器地址,按 category 映射 asdu_type/value)。
    {
        let mut rd = inner.received_data.write().await;
        for (p, value) in mapped {
            let dp = DataPoint {
                ioa: p.point_id as u32,
                asdu_type: asdu_for(&p.category),
                value,
                quality: QualityFlags::good(),
                timestamp: Some(chrono::Utc::now()),
                update_seq: 0,
                test: false,
            };
            rd.insert(cfg.ca, dp);
        }
    }
    Ok(())
}

/// 轮询引擎: 周期轮询,连续 3 次失败判 Failed(发送 MasterState::Error)。
async fn poll_loop(inner: Arc<ModbusInner>) {
    let mut tick = tokio::time::interval(inner.config.poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if inner.stop_flag.load(Ordering::SeqCst) {
            break;
        }
        match poll_once(&inner).await {
            Ok(()) => {
                inner.fail_count.store(0, Ordering::SeqCst);
            }
            Err(e) => {
                let n = inner.fail_count.fetch_add(1, Ordering::SeqCst) + 1;
                log::warn!("Modbus 轮询失败({n}/3): {e}");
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
        assert_eq!(decode_num(&[1234], "u16", "big"), 1234.0);
        assert_eq!(decode_num(&[0xFFFF], "i16", "big"), -1.0);
        // u32 big: reg[0]=高字, reg[1]=低字。
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "big"), 0x1234_5678 as f64);
        // little / word_swap: reg[0]=低字。
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "little"), 0x5678_1234 as f64);
        assert_eq!(decode_num(&[0x1234, 0x5678], "u32", "word_swap"), 0x5678_1234 as f64);
        // i32 big 负数。
        assert_eq!(decode_num(&[0xFFFF, 0xFFFF], "i32", "big"), -1.0);
        // f32 big: 1.0f32 = 0x3F800000。
        assert_eq!(decode_num(&[0x3F80, 0x0000], "f32", "big"), 1.0);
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

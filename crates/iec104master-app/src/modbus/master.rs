//! ModbusMaster: 实现 ProtocolMaster(步骤1 最小版)。
//!
//! - connect: 建立 TCP transport,state=Connected,启动轮询任务;
//! - 轮询引擎: 周期读保持寄存器 + 输入寄存器区,每个寄存器映射成
//!   DataPoint(ioa=地址, asdu_type=MMeNc1, value=ShortFloat)写入 received_data;
//!   单次读失败 quality 不变(步骤1 简化: 读失败直接计失败),连续 3 次失败判 Failed。

use super::{tcp::TcpTransport, ModbusTransport};
use crate::scada_runtime::ProtocolMaster;
use iec104sim_core::data_point::{DataPoint, DataPointValue};
use iec104sim_core::log_collector::LogCollector;
use iec104sim_core::master::{MasterError, MasterState, SharedReceivedData};
use iec104sim_core::types::{AsduTypeId, QualityFlags};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Modbus 主站配置(步骤1 最小版: TCP + 轮询周期 + 从站号 + 寄存器读范围)。
#[derive(Debug, Clone)]
pub struct ModbusConfig {
    /// 从站 TCP 地址。
    pub addr: SocketAddr,
    /// Modbus unit id(从站号)。
    pub slave_id: u8,
    /// 轮询周期。
    pub poll_interval: Duration,
    /// 写入 received_data 时使用的公共地址(CA)。
    pub ca: u16,
    /// 保持寄存器读范围 [start, end](含)。None = 不读。
    pub holding_range: Option<(u16, u16)>,
    /// 输入寄存器读范围 [start, end](含)。None = 不读。
    pub input_range: Option<(u16, u16)>,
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
            let transport = TcpTransport::connect(inner.config.addr, inner.config.slave_id)
                .await
                .map_err(MasterError::ConnectionError)?;
            *inner.transport.lock().await = Some(Box::new(transport));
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

/// 单次全量轮询: 读保持/输入寄存器区,映射成 DataPoint 写入 received_data。
async fn poll_once(inner: &Arc<ModbusInner>) -> Result<(), String> {
    let mut guard = inner.transport.lock().await;
    let transport = guard.as_mut().ok_or("transport 未建立")?;
    let cfg = &inner.config;
    let mut vals: Vec<(u16, u16)> = Vec::new();

    if let Some((start, end)) = cfg.holding_range {
        if end >= start {
            let cnt = end - start + 1;
            let regs = transport.read_holding_registers(start, cnt).await?;
            for (i, v) in regs.into_iter().enumerate() {
                vals.push((start + i as u16, v));
            }
        }
    }
    if let Some((start, end)) = cfg.input_range {
        if end >= start {
            let cnt = end - start + 1;
            let regs = transport.read_input_registers(start, cnt).await?;
            for (i, v) in regs.into_iter().enumerate() {
                vals.push((start + i as u16, v));
            }
        }
    }

    // 写回 received_data(ioa=寄存器地址,ShortFloat 值)。
    {
        let mut rd = inner.received_data.write().await;
        for (ioa, v) in vals {
            let dp = DataPoint {
                ioa: ioa as u32,
                asdu_type: AsduTypeId::MMeNc1,
                value: DataPointValue::ShortFloat { value: v as f32 },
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
    use std::collections::HashMap;
    use std::future::{ready, Ready};
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_modbus::server::{self, Service};
    use tokio_modbus::{ExceptionCode, Request, Response};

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
            addr,
            slave_id: 1,
            poll_interval: Duration::from_millis(20),
            ca: 1,
            holding_range: Some((100, 101)),
            input_range: Some((200, 200)),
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
            addr,
            slave_id: 1,
            poll_interval: Duration::from_millis(30),
            ca: 1,
            holding_range: Some((100, 101)),
            input_range: None,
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

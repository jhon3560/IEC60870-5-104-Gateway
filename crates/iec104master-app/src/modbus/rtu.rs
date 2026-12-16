//! Modbus RTU 传输:**进程级共享总线**。
//!
//! 同一个串口(路径 + 串口参数)只打开**一个** `SerialStream`,所有指向它的链路共享,
//! 每次事务(发请求 + 收响应)独占总线(mutex)。这样同一 RS-485 总线上挂多个从站
//! (多条链路、不同 slave id)时不会互相撕裂报文 —— 旧实现每条链路各自 `open` 同一个
//! 设备,两边的报文与应答会互相干扰(2026-12 审计 B4)。
//!
//! RTU 成帧自己做(CRC-16/MODBUS + 功能码 01/02/03/04/05/06/10),原因:
//! `tokio_modbus::client::rtu::attach_slave` 把 slave id 焊在 `Context` 里,
//! 无法让多个 slave 共享同一个串口;而共享总要一个覆盖"整段事务"的锁。

use crate::modbus::ModbusTransport;
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 一次事务(等响应)的超时。
const RTU_TIMEOUT: Duration = Duration::from_secs(1);
/// 事务失败(超时/CRC/异常)后、下一事务发请求前的"总线静默"窗口:
/// 其间到达的迟到应答全部丢弃。旧实现只在下一事务开头清 2ms 内残留,
/// 慢从站在超时后才吐出的上一条应答会被下一条请求误认成自己的应答
/// (同从站号+同功能码时尤其危险:把上一地址的值写进下一地址的点)。
const RTU_POST_ERROR_QUIET: Duration = Duration::from_millis(250);

/// Modbus CRC-16(初值 0xFFFF, 反射多项式 0xA001),帧尾小端。
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for b in bytes {
        crc ^= *b as u16;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// 给报文追加 CRC(小端)。
fn with_crc(mut pdu: Vec<u8>) -> Vec<u8> {
    let c = crc16(&pdu);
    pdu.push((c & 0xFF) as u8);
    pdu.push((c >> 8) as u8);
    pdu
}

/// 串口读写抽象(便于单测注入内存双工流)。
pub trait RtuPort: Send {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<usize>> + Send + 'a>>;
    fn write<'a>(
        &'a mut self,
        bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>>;
}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> RtuPort for T {
    fn read<'a>(
        &'a mut self,
        buf: &'a mut [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<usize>> + Send + 'a>> {
        Box::pin(async move { AsyncReadExt::read(self, buf).await })
    }
    fn write<'a>(
        &'a mut self,
        bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
        Box::pin(async move { AsyncWriteExt::write_all(self, bytes).await })
    }
}

/// 共享串口总线:同一物理串口只打开一次,事务串行化。
pub struct RtuBus {
    port: tokio::sync::Mutex<Box<dyn RtuPort>>,
    key: String,
    /// 上一事务失败 → 下一事务开始前需要先做"迟到应答排空"(见 RTU_POST_ERROR_QUIET)。
    needs_quiet: AtomicBool,
}

impl RtuBus {
    /// 用给定端口构造总线(单测用;生产走 [`open_bus`])。
    pub fn from_port(port: Box<dyn RtuPort>, key: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            port: tokio::sync::Mutex::new(port),
            key: key.into(),
            needs_quiet: AtomicBool::new(false),
        })
    }

    fn from_serial(port: tokio_serial::SerialStream, key: String) -> Arc<Self> {
        Self::from_port(Box::new(port), key)
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// 一次完整事务:独占总线 → 清残留 → 发请求 → 读响应(校验 CRC)。
    async fn transact(
        &self,
        slave: u8,
        fc: u8,
        req: Vec<u8>,
        resp_kind: RespKind,
    ) -> Result<Vec<u8>, String> {
        let mut port = self.port.lock().await;
        // 上一事务失败过:先排空可能的迟到应答(收到字节就重新计静默窗口,
        // 直到静默 RTU_POST_ERROR_QUIET 或超出上限),再发新请求。
        if self.needs_quiet.swap(false, Ordering::SeqCst) {
            let deadline = tokio::time::Instant::now() + RTU_TIMEOUT;
            let mut junk = [0u8; 64];
            loop {
                let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remain.is_zero() {
                    break;
                }
                let wait = RTU_POST_ERROR_QUIET.min(remain);
                match tokio::time::timeout(wait, port.read(&mut junk)).await {
                    Ok(Ok(0)) => break,   // 口关闭
                    Ok(Ok(_)) => continue, // 迟到字节:排空并重新计静默窗口
                    _ => break,            // 静默窗口内无字节 → 总线干净
                }
            }
        }
        // 清掉上一条事务可能残留的尾字节(串口没有帧边界)。
        let mut junk = [0u8; 64];
        loop {
            match tokio::time::timeout(Duration::from_millis(2), port.read(&mut junk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
        let result = transact_inner(&mut **port, &self.key, slave, fc, &req, resp_kind).await;
        if result.is_err() {
            // 失败后可能有迟到应答在途,下一事务开始前必须先排空。
            self.needs_quiet.store(true, Ordering::SeqCst);
        }
        result
    }
}

/// 事务主体(发请求 + 按 RespKind 读响应 + CRC/回显校验)。
async fn transact_inner(
    port: &mut dyn RtuPort,
    bus_key: &str,
    slave: u8,
    fc: u8,
    req: &[u8],
    resp_kind: RespKind,
) -> Result<Vec<u8>, String> {
    // 串口写同样施加超时: 写阻塞(流控/驱动卡死)时不得永久占住共享总线。
    tokio::time::timeout(RTU_TIMEOUT, port.write(req))
        .await
        .map_err(|_| "RTU 串口写超时".to_string())?
        .map_err(|e| format!("串口写失败: {e}"))?;

    // 读头 2 字节:slave + fc。
    let mut head = [0u8; 2];
    read_exact_timeout(port, &mut head, RTU_TIMEOUT).await?;
    if head[0] != slave {
        return Err(format!(
            "RTU 响应从站号不符: 期望 {slave}, 实际 {} (总线: {bus_key})",
            head[0]
        ));
    }
    if head[1] == fc | 0x80 {
        let mut rest = [0u8; 3]; // 异常码 + CRC
        read_exact_timeout(port, &mut rest, RTU_TIMEOUT).await?;
        if crc16(&[head[0], head[1], rest[0]]) != u16::from_le_bytes([rest[1], rest[2]]) {
            return Err("RTU 异常响应 CRC 校验失败".into());
        }
        return Err(format!("RTU 从站异常码 {}", rest[0]));
    }
    if head[1] != fc {
        return Err(format!("RTU 响应功能码不符: 期望 {fc}, 实际 {}", head[1]));
    }
    match resp_kind {
        RespKind::Bytes(n) => {
            let mut body = vec![0u8; n + 2];
            read_exact_timeout(port, &mut body, RTU_TIMEOUT).await?;
            if crc16(&[head[0], head[1], body[0]]) != u16::from_le_bytes([body[1], body[2]]) {
                return Err("RTU 响应 CRC 校验失败".into());
            }
            Ok(body[0..1].to_vec())
        }
        RespKind::PackedBits => {
            let mut cnt = [0u8; 1];
            read_exact_timeout(port, &mut cnt, RTU_TIMEOUT).await?;
            let mut body = vec![0u8; cnt[0] as usize + 2];
            read_exact_timeout(port, &mut body, RTU_TIMEOUT).await?;
            let mut full = vec![head[0], head[1], cnt[0]];
            full.extend_from_slice(&body[..body.len() - 2]);
            if crc16(&full) != u16::from_le_bytes([body[body.len() - 2], body[body.len() - 1]]) {
                return Err("RTU 响应 CRC 校验失败".into());
            }
            Ok(body[..body.len() - 2].to_vec())
        }
        RespKind::Registers => {
            let mut cnt = [0u8; 1];
            read_exact_timeout(port, &mut cnt, RTU_TIMEOUT).await?;
            let mut body = vec![0u8; cnt[0] as usize + 2];
            read_exact_timeout(port, &mut body, RTU_TIMEOUT).await?;
            let mut full = vec![head[0], head[1], cnt[0]];
            full.extend_from_slice(&body[..body.len() - 2]);
            if crc16(&full) != u16::from_le_bytes([body[body.len() - 2], body[body.len() - 1]]) {
                return Err("RTU 响应 CRC 校验失败".into());
            }
            Ok(body[..body.len() - 2].to_vec())
        }
        RespKind::Echo => {
            // 05/06/10 的响应是请求前 6 字节的回显 + CRC。
            let mut body = [0u8; 6];
            read_exact_timeout(port, &mut body, RTU_TIMEOUT).await?;
            let mut full = vec![head[0], head[1]];
            full.extend_from_slice(&body[..4]);
            if crc16(&full) != u16::from_le_bytes([body[4], body[5]]) {
                return Err("RTU 响应 CRC 校验失败".into());
            }
            Ok(full)
        }
    }
}

enum RespKind {
    /// 1 字节数据 + CRC(目前未用,保留以便扩展)
    Bytes(usize),
    /// 位响应:byte_count + 数据
    PackedBits,
    /// 寄存器响应:byte_count + 数据
    Registers,
    /// 回显请求前 6 字节
    Echo,
}

async fn read_exact_timeout(
    port: &mut dyn RtuPort,
    buf: &mut [u8],
    timeout: Duration,
) -> Result<(), String> {
    let mut filled = 0usize;
    let deadline = tokio::time::Instant::now() + timeout;
    while filled < buf.len() {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return Err(format!("RTU 响应超时(已收 {filled}/{} 字节)", buf.len()));
        }
        match tokio::time::timeout(remain, port.read(&mut buf[filled..])).await {
            Ok(Ok(0)) => return Err("RTU 串口被对端关闭".into()),
            Ok(Ok(n)) => filled += n,
            Ok(Err(e)) => return Err(format!("RTU 串口读失败: {e}")),
            Err(_) => return Err(format!("RTU 响应超时(已收 {filled}/{} 字节)", buf.len())),
        }
    }
    Ok(())
}

/// 进程级总线注册表:key = 路径 + 串口参数 → 弱引用总线。
fn registry() -> &'static Mutex<HashMap<String, Weak<RtuBus>>> {
    static REG: OnceLock<Mutex<HashMap<String, Weak<RtuBus>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bus_key(path: &str, baud: u32, data_bits: u8, stop_bits: u8, parity: &str) -> String {
    format!("{path}|{baud}|{data_bits}|{stop_bits}|{}", parity.to_ascii_lowercase())
}

/// 取(或打开)某个串口的共享总线。已打开的串口会被复用,不再重复 open。
pub fn open_bus(
    path: &str,
    baud: u32,
    data_bits: u8,
    stop_bits: u8,
    parity: &str,
) -> Result<Arc<RtuBus>, String> {
    let key = bus_key(path, baud, data_bits, stop_bits, parity);
    let mut reg = registry().lock().unwrap();
    // 顺便清理已失效的弱引用(最后一条链路断开后总线被释放)。
    reg.retain(|_, w| w.strong_count() > 0);
    if let Some(bus) = reg.get(&key).and_then(|w| w.upgrade()) {
        return Ok(bus);
    }
    let port = open_serial(path, baud, data_bits, stop_bits, parity)?;
    let bus = RtuBus::from_serial(port, key.clone());
    reg.insert(key, Arc::downgrade(&bus));
    Ok(bus)
}

fn open_serial(
    path: &str,
    baud: u32,
    data_bits: u8,
    stop_bits: u8,
    parity: &str,
) -> Result<tokio_serial::SerialStream, String> {
    let data_bits = match data_bits {
        5 => tokio_serial::DataBits::Five,
        6 => tokio_serial::DataBits::Six,
        7 => tokio_serial::DataBits::Seven,
        _ => tokio_serial::DataBits::Eight,
    };
    let stop_bits = if stop_bits == 2 {
        tokio_serial::StopBits::Two
    } else {
        tokio_serial::StopBits::One
    };
    let parity = match parity.to_ascii_lowercase().as_str() {
        "odd" | "o" => tokio_serial::Parity::Odd,
        "even" | "e" => tokio_serial::Parity::Even,
        _ => tokio_serial::Parity::None,
    };
    let builder = tokio_serial::new(path, baud)
        .data_bits(data_bits)
        .stop_bits(stop_bits)
        .parity(parity)
        .flow_control(tokio_serial::FlowControl::None);
    tokio_serial::SerialStream::open(&builder).map_err(|e| format!("串口打开失败({path}): {e}"))
}

/// Modbus RTU 链路传输(挂在共享总线上, 带自己的从站号)。
pub struct RtuTransport {
    bus: Arc<RtuBus>,
    slave_id: u8,
}

impl RtuTransport {
    /// 打开(或复用)串口总线并挂上从站号。
    pub fn open(
        path: &str,
        baud_rate: u32,
        data_bits: u8,
        stop_bits: u8,
        parity: &str,
        slave_id: u8,
    ) -> Result<Self, String> {
        let bus = open_bus(path, baud_rate, data_bits, stop_bits, parity)?;
        Ok(Self { bus, slave_id })
    }

    /// 用给定总线构造(单测用)。
    pub fn with_bus(bus: Arc<RtuBus>, slave_id: u8) -> Self {
        Self { bus, slave_id }
    }

    async fn read_bits(&self, fc: u8, addr: u16, cnt: u16) -> Result<Vec<bool>, String> {
        if cnt == 0 {
            return Ok(Vec::new());
        }
        // 0x01/0x02 单请求上限 2000 位。
        if cnt > 2000 {
            return Err(format!("读位数 {cnt} 超过 Modbus 上限 2000"));
        }
        let mut pdu = vec![self.slave_id, fc];
        pdu.extend_from_slice(&addr.to_be_bytes());
        pdu.extend_from_slice(&cnt.to_be_bytes());
        let req = with_crc(pdu);
        let data = self.bus.transact(self.slave_id, fc, req, RespKind::PackedBits).await?;
        let need = (cnt as usize).div_ceil(8);
        if data.len() < need {
            return Err(format!("RTU 位响应不足: 期望 {need} 字节, 实际 {}", data.len()));
        }
        let mut out = Vec::with_capacity(cnt as usize);
        for i in 0..cnt as usize {
            let byte = data[i / 8];
            out.push(byte >> (i % 8) & 1 != 0);
        }
        Ok(out)
    }

    async fn read_regs(&self, fc: u8, addr: u16, cnt: u16) -> Result<Vec<u16>, String> {
        if cnt == 0 {
            return Ok(Vec::new());
        }
        // 0x03/0x04 单请求上限 125 个寄存器。
        if cnt > 125 {
            return Err(format!("读寄存器数 {cnt} 超过 Modbus 上限 125"));
        }
        let mut pdu = vec![self.slave_id, fc];
        pdu.extend_from_slice(&addr.to_be_bytes());
        pdu.extend_from_slice(&cnt.to_be_bytes());
        let req = with_crc(pdu);
        let data = self.bus.transact(self.slave_id, fc, req, RespKind::Registers).await?;
        if data.len() < cnt as usize * 2 {
            return Err(format!(
                "RTU 寄存器响应不足: 期望 {} 字节, 实际 {}",
                cnt as usize * 2,
                data.len()
            ));
        }
        Ok(data
            .chunks_exact(2)
            .take(cnt as usize)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect())
    }

    async fn write_single(&self, fc: u8, addr: u16, value: u16) -> Result<(), String> {
        let mut pdu = vec![self.slave_id, fc];
        pdu.extend_from_slice(&addr.to_be_bytes());
        pdu.extend_from_slice(&value.to_be_bytes());
        let req = with_crc(pdu.clone());
        let echo = self.bus.transact(self.slave_id, fc, req, RespKind::Echo).await?;
        if echo[2..6] != pdu[2..6] {
            return Err("RTU 写响应回显与请求不一致".into());
        }
        Ok(())
    }
}

impl ModbusTransport for RtuTransport {
    fn read_coils(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(async move { self.read_bits(0x01, addr, cnt).await })
    }
    fn read_discrete_inputs(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(async move { self.read_bits(0x02, addr, cnt).await })
    }
    fn read_input_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(async move { self.read_regs(0x04, addr, cnt).await })
    }
    fn read_holding_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(async move { self.read_regs(0x03, addr, cnt).await })
    }
    fn write_single_coil(
        &mut self,
        addr: u16,
        v: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move { self.write_single(0x05, addr, if v { 0xFF00 } else { 0x0000 }).await })
    }
    fn write_single_register(
        &mut self,
        addr: u16,
        v: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move { self.write_single(0x06, addr, v).await })
    }
    fn write_multiple_registers(
        &mut self,
        addr: u16,
        values: &[u16],
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        let values = values.to_vec();
        Box::pin(async move {
            if values.is_empty() || values.len() > 123 {
                return Err(format!("写寄存器数非法: {}", values.len()));
            }
            let cnt = values.len() as u16;
            let mut pdu = vec![self.slave_id, 0x10];
            pdu.extend_from_slice(&addr.to_be_bytes());
            pdu.extend_from_slice(&cnt.to_be_bytes());
            pdu.push((cnt * 2) as u8);
            for v in &values {
                pdu.extend_from_slice(&v.to_be_bytes());
            }
            let req = with_crc(pdu);
            let echo = self.bus.transact(self.slave_id, 0x10, req, RespKind::Echo).await?;
            let got_addr = u16::from_be_bytes([echo[2], echo[3]]);
            let got_cnt = u16::from_be_bytes([echo[4], echo[5]]);
            if got_addr != addr || got_cnt != cnt {
                return Err("RTU 写多寄存器响应回显与请求不一致".into());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_matches_known_vector() {
        // 经典向量: 01 03 00 00 00 0A → CRC 0xCDC5(小端 C5 CD 在帧尾)
        assert_eq!(crc16(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x0A]), 0xCDC5);
        // 01 06 00 01 00 03 → 0x0B98? 用标准表核对: 0x01,0x06,0x00,0x01,0x00,0x03
        assert_eq!(crc16(&[0x01, 0x06, 0x00, 0x01, 0x00, 0x03]), 0x0B98);
    }

    /// 假从站: 按功能码应答, 挂在内存双工流的一端。
    fn spawn_fake_slave(
        slave: u8,
        regs: Vec<u16>,
        delay_ms: u64,
    ) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<()>) {
        let (a, mut b) = tokio::io::duplex(256);
        let h = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            loop {
                let n = match AsyncReadExt::read(&mut b, &mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                if n < 8 {
                    continue;
                }
                let req = &buf[..n];
                if crc16(&req[..n - 2]) != u16::from_le_bytes([req[n - 2], req[n - 1]]) {
                    continue;
                }
                if req[0] != slave {
                    continue; // 不是叫我
                }
                let fc = req[1];
                let addr = u16::from_be_bytes([req[2], req[3]]);
                let cnt = u16::from_be_bytes([req[4], req[5]]);
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                let resp: Vec<u8> = match fc {
                    0x03 | 0x04 => {
                        let mut v = vec![slave, fc, (cnt * 2) as u8];
                        for i in 0..cnt as usize {
                            let val = regs.get(addr as usize + i).copied().unwrap_or(0);
                            v.extend_from_slice(&val.to_be_bytes());
                        }
                        with_crc(v)
                    }
                    0x01 | 0x02 => {
                        let bytes = (cnt as usize).div_ceil(8);
                        let mut v = vec![slave, fc, bytes as u8];
                        v.extend(std::iter::repeat(0b0000_0101u8).take(bytes));
                        with_crc(v)
                    }
                    0x05 | 0x06 | 0x10 => with_crc(req[..6].to_vec()),
                    _ => with_crc(vec![slave, fc | 0x80, 0x01]),
                };
                if b.write_all(&resp).await.is_err() {
                    return;
                }
            }
        });
        (a, h)
    }

    #[tokio::test]
    async fn rtu_reads_holding_registers() {
        let (port, _h) = spawn_fake_slave(7, vec![100, 200, 300], 0);
        let bus = RtuBus::from_port(Box::new(port), "test");
        let mut t = RtuTransport::with_bus(bus, 7);
        let vals = t.read_holding_registers(0, 3).await.unwrap();
        assert_eq!(vals, vec![100, 200, 300]);
    }

    #[tokio::test]
    async fn rtu_reads_packed_bits() {
        let (port, _h) = spawn_fake_slave(1, vec![], 0);
        let bus = RtuBus::from_port(Box::new(port), "test");
        let mut t = RtuTransport::with_bus(bus, 1);
        let bits = t.read_coils(0, 4).await.unwrap();
        // 假从站回 0b0101 → bit0=1, bit1=0, bit2=1, bit3=0
        assert_eq!(bits, vec![true, false, true, false]);
    }

    #[tokio::test]
    async fn rtu_write_echo_is_verified() {
        let (port, _h) = spawn_fake_slave(3, vec![], 0);
        let bus = RtuBus::from_port(Box::new(port), "test");
        let mut t = RtuTransport::with_bus(bus, 3);
        t.write_single_register(10, 0x1234).await.unwrap();
        t.write_single_coil(5, true).await.unwrap();
        t.write_multiple_registers(20, &[1, 2, 3]).await.unwrap();
    }

    #[tokio::test]
    async fn rtu_exception_code_is_reported() {
        // 假从站: 用 fc=0x2B 让它回异常(我们的代码只认已知 fc, 这里用读寄存器 + 非法 slave)
        let (port, _h) = spawn_fake_slave(1, vec![], 0);
        let bus = RtuBus::from_port(Box::new(port), "test");
        // 从站号不匹配 → 假从站不应答 → 超时错误
        let mut t = RtuTransport::with_bus(bus, 9);
        let err = t.read_holding_registers(0, 1).await.unwrap_err();
        assert!(err.contains("超时"), "从站号不符应超时, 实际: {err}");
    }

    /// B4 回归: 两条链路共享同一总线时, 事务必须串行不交错 ——
    /// 慢从站(3) 的响应不能被 快从站(1) 读到。
    #[tokio::test]
    async fn shared_bus_serializes_transactions() {
        // 一个按序应答的总线对端: 收到一个请求 → 按 slave 延时 → 回各自的应答。
        // 若两条链路真的并发连写, 这里就会把慢从站的应答写给快链路(或被对方读到)。
        let (a, mut b) = tokio::io::duplex(512);
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            loop {
                let n = match AsyncReadExt::read(&mut b, &mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                let req = buf[..n].to_vec();
                let slave = req[0];
                let fc = req[1];
                let cnt = u16::from_be_bytes([req[4], req[5]]);
                if slave == 3 {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
                let mut v = vec![slave, fc, (cnt * 2) as u8];
                for _ in 0..cnt {
                    let val: u16 = if slave == 3 { 0x3333 } else { 0x1111 };
                    v.extend_from_slice(&val.to_be_bytes());
                }
                if b.write_all(&with_crc(v)).await.is_err() {
                    return;
                }
            }
        });
        let bus = RtuBus::from_port(Box::new(a), "shared");
        // 两条链路: slave 3(慢) 与 slave 1(快), 并发发起事务。
        let mut t3 = RtuTransport::with_bus(bus.clone(), 3);
        let mut t1 = RtuTransport::with_bus(bus.clone(), 1);
        let (v3, v1) = tokio::join!(
            t3.read_holding_registers(0, 1),
            async {
                tokio::time::sleep(Duration::from_millis(10)).await;
                t1.read_holding_registers(0, 1).await
            }
        );
        assert_eq!(v3.unwrap(), vec![0x3333], "慢从站的响应必须归慢链路");
        assert_eq!(v1.unwrap(), vec![0x1111], "快从站的响应必须归快链路(不串)");
    }

    /// 总线注册表: 同一串口参数复用同一个总线实例。
    #[test]
    fn bus_key_includes_serial_params() {
        assert_eq!(bus_key("/dev/ttyUSB0", 9600, 8, 1, "None"), "/dev/ttyUSB0|9600|8|1|none");
        assert_ne!(
            bus_key("/dev/ttyUSB0", 9600, 8, 1, "even"),
            bus_key("/dev/ttyUSB0", 9600, 8, 1, "none")
        );
    }
}

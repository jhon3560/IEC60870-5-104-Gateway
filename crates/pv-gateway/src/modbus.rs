//! 精简 Modbus TCP / RTU 主站客户端（FC01/02/03/04/05/06/15/16；CRC/MBAP/超时/异常）。
use crate::config::TransportConfig;
use std::fmt;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub enum ModbusError {
    Io(String),
    Timeout,
    Exception(u8),
    Protocol(String),
    BadResponse(String),
}
impl fmt::Display for ModbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(s) => write!(f, "I/O 错误: {s}"),
            Self::Timeout => write!(f, "响应超时"),
            Self::Exception(c) => write!(f, "Modbus 异常码 0x{c:02X}"),
            Self::Protocol(s) => write!(f, "协议错误: {s}"),
            Self::BadResponse(s) => write!(f, "响应校验失败: {s}"),
        }
    }
}
impl std::error::Error for ModbusError {}

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for b in data {
        crc ^= *b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn with_crc(mut pdu: Vec<u8>) -> Vec<u8> {
    let c = crc16(&pdu);
    pdu.push((c & 0xFF) as u8);
    pdu.push((c >> 8) as u8);
    pdu
}

fn check_crc(frame: &[u8]) -> bool {
    if frame.len() < 4 {
        return false;
    }
    let body = &frame[..frame.len() - 2];
    let got = u16::from_le_bytes([frame[frame.len() - 2], frame[frame.len() - 1]]);
    crc16(body) == got
}

fn read_req_pdu(fc: u8, addr: u16, qty: u16) -> Vec<u8> {
    let mut v = vec![fc];
    v.extend_from_slice(&addr.to_be_bytes());
    v.extend_from_slice(&qty.to_be_bytes());
    v
}

fn write_single_reg_pdu(addr: u16, value: u16) -> Vec<u8> {
    let mut v = vec![0x06];
    v.extend_from_slice(&addr.to_be_bytes());
    v.extend_from_slice(&value.to_be_bytes());
    v
}

fn write_multi_regs_pdu(addr: u16, values: &[u16]) -> Vec<u8> {
    let mut v = vec![0x10];
    v.extend_from_slice(&addr.to_be_bytes());
    v.extend_from_slice(&(values.len() as u16).to_be_bytes());
    v.push((values.len() * 2) as u8);
    for x in values {
        v.extend_from_slice(&x.to_be_bytes());
    }
    v
}

fn write_single_coil_pdu(addr: u16, on: bool) -> Vec<u8> {
    let mut v = vec![0x05];
    v.extend_from_slice(&addr.to_be_bytes());
    v.extend_from_slice(&(if on { 0xFF00u16 } else { 0x0000u16 }).to_be_bytes());
    v
}

enum Conn {
    Tcp(tokio::net::TcpStream),
    Serial(tokio_serial::SerialStream),
}

pub struct ModbusClient {
    transport: TransportConfig,
    timeout: Duration,
    conn: Mutex<Option<Conn>>,
    tx_id: AtomicU16,
}

impl ModbusClient {
    pub fn new(transport: TransportConfig, timeout: Duration) -> Self {
        Self {
            transport,
            timeout,
            conn: Mutex::new(None),
            tx_id: AtomicU16::new(1),
        }
    }

    pub fn transport_label(&self) -> String {
        match &self.transport {
            TransportConfig::Tcp { address, port } => format!("tcp://{address}:{port}"),
            TransportConfig::Rtu { path, baud, .. } => format!("rtu://{path}@{baud}"),
        }
    }

    async fn connect(&self) -> Result<Conn, ModbusError> {
        match &self.transport {
            TransportConfig::Tcp { address, port } => {
                let stream = tokio::time::timeout(
                    Duration::from_millis(1500),
                    tokio::net::TcpStream::connect((address.as_str(), *port)),
                )
                .await
                .map_err(|_| ModbusError::Timeout)?
                .map_err(|e| ModbusError::Io(format!("连接 {address}:{port} 失败: {e}")))?;
                stream.set_nodelay(true).ok();
                Ok(Conn::Tcp(stream))
            }
            TransportConfig::Rtu {
                path,
                baud,
                parity,
                data_bits,
                stop_bits,
            } => {
                let db = match data_bits {
                    5 => tokio_serial::DataBits::Five,
                    6 => tokio_serial::DataBits::Six,
                    7 => tokio_serial::DataBits::Seven,
                    _ => tokio_serial::DataBits::Eight,
                };
                let sb = if *stop_bits == 2 {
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
                    .data_bits(db)
                    .stop_bits(sb)
                    .parity(par)
                    .flow_control(tokio_serial::FlowControl::None);
                let s = tokio_serial::SerialStream::open(&builder)
                    .map_err(|e| ModbusError::Io(format!("打开串口 {path} 失败: {e}")))?;
                Ok(Conn::Serial(s))
            }
        }
    }

    async fn ensure_conn<'a>(
        &'a self,
        slot: &'a mut Option<Conn>,
    ) -> Result<&'a mut Conn, ModbusError> {
        if slot.is_none() {
            *slot = Some(self.connect().await?);
        }
        Ok(slot.as_mut().expect("conn set"))
    }

    /// 一次完整事务；失败时丢弃连接，下次重连。
    async fn transact(&self, unit: u8, pdu: Vec<u8>) -> Result<Vec<u8>, ModbusError> {
        let fut = async {
            let mut guard = self.conn.lock().await;
            let conn = self.ensure_conn(&mut guard).await?;
            match conn {
                Conn::Tcp(stream) => self.tcp_transact(stream, unit, pdu).await,
                Conn::Serial(stream) => self.rtu_transact(stream, unit, pdu).await,
            }
        };
        match tokio::time::timeout(self.timeout, fut).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => {
                *self.conn.lock().await = None;
                Err(e)
            }
            Err(_) => {
                *self.conn.lock().await = None;
                Err(ModbusError::Timeout)
            }
        }
    }

    async fn tcp_transact(
        &self,
        stream: &mut tokio::net::TcpStream,
        unit: u8,
        pdu: Vec<u8>,
    ) -> Result<Vec<u8>, ModbusError> {
        let tid = self.tx_id.fetch_add(1, Ordering::Relaxed);
        let len = (pdu.len() + 1) as u16;
        let mut req = Vec::with_capacity(7 + pdu.len());
        req.extend_from_slice(&tid.to_be_bytes());
        req.extend_from_slice(&0u16.to_be_bytes());
        req.extend_from_slice(&len.to_be_bytes());
        req.push(unit);
        req.extend_from_slice(&pdu);
        stream
            .write_all(&req)
            .await
            .map_err(|e| ModbusError::Io(format!("发送失败: {e}")))?;
        let mut hdr = [0u8; 7];
        stream
            .read_exact(&mut hdr)
            .await
            .map_err(|e| ModbusError::Io(format!("读取 MBAP 失败: {e}")))?;
        let rtid = u16::from_be_bytes([hdr[0], hdr[1]]);
        let proto = u16::from_be_bytes([hdr[2], hdr[3]]);
        let rlen = u16::from_be_bytes([hdr[4], hdr[5]]);
        let runit = hdr[6];
        if rtid != tid {
            return Err(ModbusError::BadResponse(format!(
                "事务号不匹配: 发 {tid} 收 {rtid}"
            )));
        }
        if proto != 0 {
            return Err(ModbusError::BadResponse(format!("协议号非 0: {proto}")));
        }
        if runit != unit {
            return Err(ModbusError::BadResponse(format!(
                "UnitID 不匹配: 发 {unit} 收 {runit}"
            )));
        }
        if !(2..=254).contains(&rlen) {
            return Err(ModbusError::BadResponse(format!("MBAP 长度非法: {rlen}")));
        }
        let mut body = vec![0u8; rlen as usize - 1];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|e| ModbusError::Io(format!("读取响应失败: {e}")))?;
        check_exception(&body)?;
        Ok(body)
    }

    async fn rtu_transact(
        &self,
        stream: &mut tokio_serial::SerialStream,
        unit: u8,
        pdu: Vec<u8>,
    ) -> Result<Vec<u8>, ModbusError> {
        let mut adu = vec![unit];
        adu.extend_from_slice(&pdu);
        let adu = with_crc(adu);
        stream
            .write_all(&adu)
            .await
            .map_err(|e| ModbusError::Io(format!("串口发送失败: {e}")))?;
        stream.flush().await.ok();
        let mut buf: Vec<u8> = Vec::with_capacity(260);
        let mut tmp = [0u8; 256];
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ModbusError::Timeout);
            }
            match tokio::time::timeout(
                remaining.min(Duration::from_millis(60)),
                stream.read(&mut tmp),
            )
            .await
            {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    buf.extend_from_slice(&tmp[..n]);
                    // 若存在回显（请求字节开头），尝试剥离
                    if buf.len() >= adu.len() && buf[..adu.len()] == adu[..] {
                        buf.drain(..adu.len());
                    }
                    if let Some(frame) = take_rtu_frame(&buf) {
                        if !check_crc(&frame) {
                            return Err(ModbusError::BadResponse("RTU CRC 校验失败".into()));
                        }
                        if frame.len() < 2 {
                            return Err(ModbusError::BadResponse("RTU 帧过短".into()));
                        }
                        if frame[0] != unit {
                            return Err(ModbusError::BadResponse(format!(
                                "RTU 从站号不匹配: 发 {unit} 收 {}",
                                frame[0]
                            )));
                        }
                        let body = frame[1..frame.len() - 2].to_vec();
                        check_exception(&body)?;
                        return Ok(body);
                    }
                    if buf.len() > 512 {
                        return Err(ModbusError::BadResponse("RTU 响应过长/未成帧".into()));
                    }
                }
                Ok(Err(e)) => return Err(ModbusError::Io(format!("串口读取失败: {e}"))),
                Err(_) => {
                    // 静默窗口：若已收到完整候选帧则退出；否则继续等到总超时
                    if let Some(frame) = take_rtu_frame(&buf) {
                        if !check_crc(&frame) {
                            return Err(ModbusError::BadResponse("RTU CRC 校验失败".into()));
                        }
                        let body = frame[1..frame.len() - 2].to_vec();
                        check_exception(&body)?;
                        return Ok(body);
                    }
                }
            }
        }
        if let Some(frame) = take_rtu_frame(&buf) {
            if !check_crc(&frame) {
                return Err(ModbusError::BadResponse("RTU CRC 校验失败".into()));
            }
            let body = frame[1..frame.len() - 2].to_vec();
            check_exception(&body)?;
            return Ok(body);
        }
        Err(ModbusError::Timeout)
    }

    pub async fn read_registers(
        &self,
        unit: u8,
        fc: u8,
        addr: u16,
        qty: u16,
    ) -> Result<Vec<u16>, ModbusError> {
        if fc != 3 && fc != 4 {
            return Err(ModbusError::Protocol(
                "read_registers 仅支持 FC03/04".into(),
            ));
        }
        let pdu = read_req_pdu(fc, addr, qty);
        let resp = self.transact(unit, pdu).await?;
        if resp.len() < 2 || resp[0] != fc {
            return Err(ModbusError::BadResponse(format!(
                "功能码不匹配: 期望 {fc} 收 0x{:02X}",
                resp.first().copied().unwrap_or(0)
            )));
        }
        let bc = resp[1] as usize;
        if bc != qty as usize * 2 || resp.len() != 2 + bc {
            return Err(ModbusError::BadResponse(format!(
                "字节数不匹配: 期望 {} 收 {bc}",
                qty * 2
            )));
        }
        let mut out = Vec::with_capacity(qty as usize);
        for i in 0..qty as usize {
            out.push(u16::from_be_bytes([resp[2 + i * 2], resp[3 + i * 2]]));
        }
        Ok(out)
    }

    pub async fn write_single_register(
        &self,
        unit: u8,
        addr: u16,
        value: u16,
    ) -> Result<(), ModbusError> {
        let pdu = write_single_reg_pdu(addr, value);
        let resp = self.transact(unit, pdu).await?;
        if resp.len() != 5 || resp[0] != 0x06 {
            return Err(ModbusError::BadResponse(
                "写单寄存器回显长度/功能码错误".into(),
            ));
        }
        if u16::from_be_bytes([resp[1], resp[2]]) != addr
            || u16::from_be_bytes([resp[3], resp[4]]) != value
        {
            return Err(ModbusError::BadResponse("写单寄存器回显不一致".into()));
        }
        Ok(())
    }

    pub async fn write_multiple_registers(
        &self,
        unit: u8,
        addr: u16,
        values: &[u16],
    ) -> Result<(), ModbusError> {
        let pdu = write_multi_regs_pdu(addr, values);
        let resp = self.transact(unit, pdu).await?;
        if resp.len() != 5 || resp[0] != 0x10 {
            return Err(ModbusError::BadResponse(
                "写多寄存器回显长度/功能码错误".into(),
            ));
        }
        if u16::from_be_bytes([resp[1], resp[2]]) != addr
            || u16::from_be_bytes([resp[3], resp[4]]) != values.len() as u16
        {
            return Err(ModbusError::BadResponse("写多寄存器回显不一致".into()));
        }
        Ok(())
    }

    pub async fn write_single_coil(
        &self,
        unit: u8,
        addr: u16,
        on: bool,
    ) -> Result<(), ModbusError> {
        let pdu = write_single_coil_pdu(addr, on);
        let resp = self.transact(unit, pdu).await?;
        if resp.len() != 5 || resp[0] != 0x05 {
            return Err(ModbusError::BadResponse("写线圈回显长度/功能码错误".into()));
        }
        Ok(())
    }
}

fn check_exception(body: &[u8]) -> Result<(), ModbusError> {
    if body.len() >= 2 && body[0] & 0x80 != 0 {
        return Err(ModbusError::Exception(body[1]));
    }
    Ok(())
}

/// 从累积缓冲中提取一个完整 RTU 响应帧（按功能码判断长度）；CRC 交调用方校验。
fn take_rtu_frame(buf: &[u8]) -> Option<Vec<u8>> {
    if buf.len() < 5 {
        return None;
    }
    let fc = buf[1];
    let total = if fc & 0x80 != 0 {
        5
    } else {
        match fc {
            1..=4 => {
                if buf.len() < 3 {
                    return None;
                }
                3 + buf[2] as usize + 2
            }
            5 | 6 | 15 | 16 => 8,
            _ => 8,
        }
    };
    if buf.len() >= total && check_crc(&buf[..total]) {
        Some(buf[..total].to_vec())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_vector() {
        assert_eq!(crc16(b"123456789"), 0x4B37);
        assert_eq!(crc16(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x02]), 0x0BC4);
    }

    #[test]
    fn pdu_layouts() {
        assert_eq!(read_req_pdu(3, 0x1000, 2), vec![3, 0x10, 0x00, 0x00, 0x02]);
        assert_eq!(
            write_single_reg_pdu(0x2000, 1),
            vec![6, 0x20, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            write_multi_regs_pdu(0x2002, &[0, 100]),
            vec![0x10, 0x20, 0x02, 0x00, 0x02, 4, 0, 0, 0, 100]
        );
        assert_eq!(
            write_single_coil_pdu(0x3000, true),
            vec![5, 0x30, 0x00, 0xFF, 0x00]
        );
        assert_eq!(
            take_rtu_frame(&[1, 3, 2, 0, 10, 0, 0]).map(|v| v.len()),
            None
        );
    }
}

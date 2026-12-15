//! Modbus UDP transport: 手写 Modbus over UDP(标准 MBAP 头 + PDU)。
//!
//! UDP 无连接: 自行管理事务 ID 递增 + 读超时(默认 1s)重试(1 次)。
//! ADU 与 TCP MBAP 一致(事务ID/协议ID/长度/单元ID),仅传输层换 UDP。

use super::ModbusTransport;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;
use tokio::net::UdpSocket;

const READ_TIMEOUT: Duration = Duration::from_secs(1);
const RETRIES: u32 = 1;

pub struct UdpTransport {
    socket: UdpSocket,
    remote: SocketAddr,
    slave_id: u8,
    tx_id: u16,
    timeout: Duration,
    retries: u32,
}

impl UdpTransport {
    pub async fn connect(remote: SocketAddr, slave_id: u8) -> Result<Self, String> {
        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| format!("UDP bind 失败: {e}"))?;
        Ok(Self {
            socket,
            remote,
            slave_id,
            tx_id: 0,
            timeout: READ_TIMEOUT,
            retries: RETRIES,
        })
    }

    /// 发送请求 PDU,校验响应 MBAP/单元ID/功能码,返回响应 PDU(含功能码字节)。
    async fn request(&mut self, pdu: &[u8], expected_func: u8) -> Result<Vec<u8>, String> {
        self.tx_id = self.tx_id.wrapping_add(1);
        let mut frame = Vec::with_capacity(7 + pdu.len());
        frame.extend_from_slice(&self.tx_id.to_be_bytes());
        frame.extend_from_slice(&[0x00, 0x00]); // protocol id
        let len = (1 + pdu.len()) as u16;
        frame.extend_from_slice(&len.to_be_bytes());
        frame.push(self.slave_id);
        frame.extend_from_slice(pdu);

        let mut attempts = self.retries + 1;
        let mut buf = vec![0u8; 512];
        while attempts > 0 {
            attempts -= 1;
            self.socket
                .send_to(&frame, self.remote)
                .await
                .map_err(|e| format!("UDP 发送失败: {e}"))?;
            let recv = tokio::time::timeout(self.timeout, self.socket.recv_from(&mut buf))
                .await
                .map_err(|_| "UDP 读取超时".to_string())?
                .map_err(|e| format!("UDP 接收失败: {e}"))?;
            let (n, from) = recv;
            if from != self.remote {
                continue; // 忽略非目标从站的数据报
            }
            let resp = &buf[..n];
            if resp.len() < 8 {
                continue;
            }
            // MBAP 长度字段 = 单元号(1) + PDU,必须与报文实际长度一致,
            // 否则是截断/错拼的报文,按无效丢弃(不能拿它当正常响应解)。
            let mbap_len = u16::from_be_bytes([resp[4], resp[5]]) as usize;
            if mbap_len != n - 6 {
                continue;
            }
            let tx = u16::from_be_bytes([resp[0], resp[1]]);
            if tx != self.tx_id || resp[2] != 0 || resp[3] != 0 {
                continue; // 事务/协议不匹配
            }
            if resp[6] != self.slave_id {
                continue;
            }
            let func = resp[7];
            if func == (expected_func | 0x80) {
                let code = resp.get(8).copied().unwrap_or(0);
                return Err(format!("Modbus 异常码: {code}"));
            }
            if func != expected_func {
                return Err(format!("功能码不匹配: 期望 {expected_func:#04x}, 实际 {func:#04x}"));
            }
            return Ok(resp[7..n].to_vec()); // 返回响应 PDU
        }
        Err("UDP 无有效响应".to_string())
    }

    async fn read_registers(&mut self, func: u8, addr: u16, cnt: u16) -> Result<Vec<u16>, String> {
        let pdu = [func, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
        let resp = self.request(&pdu, func).await?;
        let byte_cnt = *resp.get(1).ok_or("响应过短")? as usize;
        // P0-6: 校验字节数与请求一致(短响应会被上层切片越界,这里提前拒绝)。
        if byte_cnt != cnt as usize * 2 {
            return Err(format!("寄存器响应字节数与请求不一致: 请求 {cnt} 个,响应 {byte_cnt} 字节"));
        }
        let data = &resp[2..];
        if data.len() < byte_cnt {
            return Err("响应数据不足".to_string());
        }
        let mut out = Vec::with_capacity(cnt as usize);
        for i in 0..(byte_cnt / 2) {
            out.push(u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]));
        }
        Ok(out)
    }

    async fn read_bits(&mut self, func: u8, addr: u16, cnt: u16) -> Result<Vec<bool>, String> {
        let pdu = [func, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
        let resp = self.request(&pdu, func).await?;
        let byte_cnt = *resp.get(1).ok_or("响应过短")? as usize;
        // P0-6: 位响应字节数不足时 data[i/8] 越界 panic,这里提前校验。
        let need_bytes = (cnt as usize + 7) / 8;
        if byte_cnt < need_bytes {
            return Err(format!(
                "位响应字节数不足: 请求 {cnt} 位需 {need_bytes} 字节,响应 {byte_cnt} 字节"
            ));
        }
        let data = &resp[2..];
        if data.len() < byte_cnt {
            return Err("响应数据不足".to_string());
        }
        let mut out = Vec::with_capacity(cnt as usize);
        for i in 0..cnt as usize {
            let byte = data[i / 8];
            out.push((byte >> (i % 8)) & 0x01 == 0x01);
        }
        Ok(out)
    }
}

impl ModbusTransport for UdpTransport {
    fn read_coils(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(self.read_bits(0x01, addr, cnt))
    }

    fn read_discrete_inputs(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(self.read_bits(0x02, addr, cnt))
    }

    fn read_input_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(self.read_registers(0x04, addr, cnt))
    }

    fn read_holding_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(self.read_registers(0x03, addr, cnt))
    }

    fn write_single_coil(
        &mut self,
        addr: u16,
        v: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        let val: u16 = if v { 0xFF00 } else { 0x0000 };
        Box::pin(async move {
            let pdu = [
                0x05,
                (addr >> 8) as u8,
                addr as u8,
                (val >> 8) as u8,
                val as u8,
            ];
            self.request(&pdu, 0x05).await?;
            Ok(())
        })
    }

    fn write_single_register(
        &mut self,
        addr: u16,
        v: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            let pdu = [0x06, (addr >> 8) as u8, addr as u8, (v >> 8) as u8, v as u8];
            self.request(&pdu, 0x06).await?;
            Ok(())
        })
    }

    fn write_multiple_registers(
        &mut self,
        addr: u16,
        values: &[u16],
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        // 0x10 单请求最多 123 个寄存器(byte count 1 字节存 cnt*2,且协议规定上限 123)。
        if values.is_empty() || values.len() > 123 {
            let n = values.len();
            return Box::pin(async move {
                Err(format!("写多寄存器数量非法: {n}"))
            });
        }
        let cnt = values.len() as u16;
        let mut pdu = vec![
            0x10,
            (addr >> 8) as u8,
            addr as u8,
            (cnt >> 8) as u8,
            cnt as u8,
            (cnt * 2) as u8,
        ];
        for v in values {
            pdu.extend_from_slice(&v.to_be_bytes());
        }
        Box::pin(async move {
            self.request(&pdu, 0x10).await?;
            Ok(())
        })
    }
}

//! Modbus TCP 传输:自实现 MBAP 成帧(超时 / 非标兼容 / 写回显校验)。
//!
//! 2026-12 审计(见 /tmp/audit/legacy-protocols.md M-1/M-2):
//! 旧实现直接用 `tokio-modbus::client::tcp::connect_slave`,存在三个问题:
//! 1. **没有响应超时**:从站接受 TCP 连接但不回包时,轮询任务永久阻塞在
//!    `read_holding_registers().await`,fail_count 永不增长,链路一直显示
//!    Connected(数据陈旧只标 Degraded),永远不会重连;遥控也一起卡死;
//! 2. **事务号 / Unit ID 严格相等校验**(tokio-modbus `verify_response_header`):
//!    顺序请求-应答下很多非标网关回事务号 0 或自己的 unit id,会被每请求判
//!    `HeaderMismatch`,连续 3 次后链路判 Failed 并陷入重连循环;
//! 3. **写命令(Fc05/06/10)不校验回显**:从站回显地址/值不一致也当成功。
//!
//! 现在按 Modbus Application Protocol V1.1b3 自实现:
//! - 事务号从 0 递增;请求后按 MBAP 头读取 len-1 字节(Unit ID + PDU);
//! - 协议号必须为 0;MBAP 长度必须在 2..=254(1 Unit + PDU ≤253),否则报错;
//! - 顺序单请求模型下,应答事务号 / Unit ID 与请求不一致只记 debug 并接受
//!   (非标兼容);功能码 / 异常码 / 短响应 / 声明长度矛盾严格报错;
//! - 每个请求(含读响应)施加统一超时(默认 2s,可配),超时返回明确错误,
//!   由 `poll_loop` 计入失败并在 3 次后判链路 Failed → supervisor 重连;
//! - FC05/06/10 校验回显(地址/值/数量);FC01..04 容忍额外字节但拒绝短响应。

use super::ModbusTransport;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 默认单请求响应超时(Modbus TCP 无标准超时值;2s 兼顾慢网关与故障发现)。
pub const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
/// TCP 建连超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// MBAP 长度字段上限:Unit ID(1) + 最大 PDU(253)。
const MAX_MBAP_LEN: usize = 254;

pub struct TcpTransport {
    stream: TcpStream,
    slave_id: u8,
    tx_id: u16,
    timeout: Duration,
}

impl TcpTransport {
    /// 连接 TCP 从站并指定 unit id(slave)。默认响应超时 2s。
    pub async fn connect(addr: std::net::SocketAddr, slave_id: u8) -> Result<Self, String> {
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| format!("Modbus TCP 连接超时({}s)", CONNECT_TIMEOUT.as_secs()))?
            .map_err(|e| format!("Modbus TCP 连接失败: {e}"))?;
        stream.set_nodelay(true).ok();
        Ok(Self {
            stream,
            slave_id,
            tx_id: 0,
            timeout: DEFAULT_RESPONSE_TIMEOUT,
        })
    }

    /// 覆盖响应超时(单测/运维调优用)。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_millis(50));
        self
    }

    /// 发送一个 PDU,按 MBAP 读回响应 PDU(含功能码字节)。
    async fn request(&mut self, pdu: &[u8], expected_func: u8) -> Result<Vec<u8>, String> {
        let tx_id = self.tx_id;
        self.tx_id = self.tx_id.wrapping_add(1);
        let len = (1 + pdu.len()) as u16;
        let mut frame = Vec::with_capacity(7 + pdu.len());
        frame.extend_from_slice(&tx_id.to_be_bytes());
        frame.extend_from_slice(&[0x00, 0x00]); // protocol id = 0 (Modbus)
        frame.extend_from_slice(&len.to_be_bytes());
        frame.push(self.slave_id);
        frame.extend_from_slice(pdu);
        self.stream
            .write_all(&frame)
            .await
            .map_err(|e| format!("Modbus TCP 发送失败: {e}"))?;

        // 整帧(7 字节 MBAP + len-1 字节 Unit/PDU)必须在超时内到齐。
        let timeout = self.timeout;
        let (hdr, body) = tokio::time::timeout(timeout, async {
            let mut hdr = [0u8; 7];
            self.stream
                .read_exact(&mut hdr)
                .await
                .map_err(|e| format!("Modbus TCP 读 MBAP 头失败: {e}"))?;
            let mbap_len = u16::from_be_bytes([hdr[4], hdr[5]]) as usize;
            if mbap_len < 2 || mbap_len > MAX_MBAP_LEN {
                return Err(format!("Modbus TCP MBAP 长度非法: {mbap_len}(允许 2..={MAX_MBAP_LEN})"));
            }
            let mut body = vec![0u8; mbap_len - 1];
            self.stream
                .read_exact(&mut body)
                .await
                .map_err(|e| format!("Modbus TCP 读 PDU 失败: {e}"))?;
            Ok::<_, String>((hdr, body))
        })
        .await
        .map_err(|_| format!("Modbus TCP 响应超时({}ms)", timeout.as_millis()))??;

        let rsp_tx = u16::from_be_bytes([hdr[0], hdr[1]]);
        let proto = u16::from_be_bytes([hdr[2], hdr[3]]);
        if proto != 0 {
            return Err(format!("Modbus TCP MBAP 协议号非 0: {proto}"));
        }
        if rsp_tx != tx_id {
            // 顺序请求-应答下没有并发事务,事务号不一致只可能来自非标从站;容忍并记录。
            log::debug!(
                "Modbus TCP 应答事务号不符(容忍非标从站): 期望 {tx_id}, 实际 {rsp_tx}"
            );
        }
        // MBAP 头 7 字节 = 事务号(2)+协议号(2)+长度(2)+Unit ID(1);长度含 Unit ID,
        // 故头部之后的 mbap_len-1 字节全部是 PDU。
        let unit = hdr[6];
        if unit != self.slave_id {
            log::debug!(
                "Modbus TCP 应答 Unit ID 不符(容忍非标网关): 期望 {}, 实际 {}",
                self.slave_id, unit
            );
        }
        let resp_pdu = &body[..];
        let Some(&func) = resp_pdu.first() else {
            return Err("Modbus TCP 响应 PDU 为空".into());
        };
        if func == expected_func | 0x80 {
            let code = resp_pdu.get(1).copied().unwrap_or(0);
            return Err(format!("Modbus 异常码 {code} ({})", exception_name(code)));
        }
        if func != expected_func {
            return Err(format!(
                "功能码不匹配: 期望 {expected_func:#04x}, 实际 {func:#04x}"
            ));
        }
        Ok(resp_pdu.to_vec())
    }
}

fn exception_name(code: u8) -> &'static str {
    match code {
        0x01 => "Illegal Function",
        0x02 => "Illegal Data Address",
        0x03 => "Illegal Data Value",
        0x04 => "Server Device Failure",
        0x05 => "Acknowledge",
        0x06 => "Server Device Busy",
        0x08 => "Memory Parity Error",
        0x0A => "Gateway Path Unavailable",
        0x0B => "Gateway Target Device Failed to Respond",
        _ => "Unknown",
    }
}

impl ModbusTransport for TcpTransport {
    fn read_coils(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(async move {
            if cnt == 0 {
                return Ok(Vec::new());
            }
            if cnt > 2000 {
                return Err(format!("读位数 {cnt} 超过 Modbus 上限 2000"));
            }
            let pdu = [0x01, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
            let resp = self.request(&pdu, 0x01).await?;
            decode_bits(&resp, cnt)
        })
    }

    fn read_discrete_inputs(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>> {
        Box::pin(async move {
            if cnt == 0 {
                return Ok(Vec::new());
            }
            if cnt > 2000 {
                return Err(format!("读位数 {cnt} 超过 Modbus 上限 2000"));
            }
            let pdu = [0x02, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
            let resp = self.request(&pdu, 0x02).await?;
            decode_bits(&resp, cnt)
        })
    }

    fn read_input_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(async move {
            if cnt == 0 {
                return Ok(Vec::new());
            }
            if cnt > 125 {
                return Err(format!("读寄存器数 {cnt} 超过 Modbus 上限 125"));
            }
            let pdu = [0x04, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
            let resp = self.request(&pdu, 0x04).await?;
            decode_registers(&resp, cnt)
        })
    }

    fn read_holding_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>> {
        Box::pin(async move {
            if cnt == 0 {
                return Ok(Vec::new());
            }
            if cnt > 125 {
                return Err(format!("读寄存器数 {cnt} 超过 Modbus 上限 125"));
            }
            let pdu = [0x03, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8];
            let resp = self.request(&pdu, 0x03).await?;
            decode_registers(&resp, cnt)
        })
    }

    fn write_single_coil(
        &mut self,
        addr: u16,
        v: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            let val: u16 = if v { 0xFF00 } else { 0x0000 };
            let pdu = [0x05, (addr >> 8) as u8, addr as u8, (val >> 8) as u8, val as u8];
            let resp = self.request(&pdu, 0x05).await?;
            verify_echo(&resp, &pdu, "写单线圈")
        })
    }

    fn write_single_register(
        &mut self,
        addr: u16,
        v: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            let pdu = [0x06, (addr >> 8) as u8, addr as u8, (v >> 8) as u8, v as u8];
            let resp = self.request(&pdu, 0x06).await?;
            verify_echo(&resp, &pdu, "写单寄存器")
        })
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
            let mut pdu = vec![0x10, (addr >> 8) as u8, addr as u8, (cnt >> 8) as u8, cnt as u8, (cnt * 2) as u8];
            for v in &values {
                pdu.extend_from_slice(&v.to_be_bytes());
            }
            let resp = self.request(&pdu, 0x10).await?;
            // 应答为 [0x10, addr_hi, addr_lo, cnt_hi, cnt_lo]。
            if resp.len() < 5 {
                return Err(format!("写多寄存器响应过短: {} 字节", resp.len()));
            }
            let got_addr = u16::from_be_bytes([resp[1], resp[2]]);
            let got_cnt = u16::from_be_bytes([resp[3], resp[4]]);
            if got_addr != addr || got_cnt != cnt {
                return Err(format!(
                    "写多寄存器响应回显不一致: 期望 addr={addr} cnt={cnt}, 实际 addr={got_addr} cnt={got_cnt}"
                ));
            }
            Ok(())
        })
    }
}

/// FC05/06 回显校验:应答 PDU 的 addr+value 必须与请求一致。
fn verify_echo(resp: &[u8], req: &[u8], what: &str) -> Result<(), String> {
    if resp.len() < 5 {
        return Err(format!("{what}响应过短: {} 字节", resp.len()));
    }
    if resp[1..5] != req[1..5] {
        return Err(format!(
            "{what}响应回显与请求不一致: 期望 {:02X?}, 实际 {:02X?}",
            &req[1..5],
            &resp[1..5]
        ));
    }
    Ok(())
}

/// 寄存器读响应解码:容忍额外字节(byte_count 大于请求数),拒绝短响应/声明矛盾。
fn decode_registers(resp: &[u8], cnt: u16) -> Result<Vec<u16>, String> {
    let byte_cnt = *resp.get(1).ok_or("寄存器响应缺少字节数")? as usize;
    let need = cnt as usize * 2;
    let data = &resp[2..];
    if byte_cnt < need {
        return Err(format!("寄存器响应字节数不足: 请求 {cnt} 个需 {need} 字节, 响应声明 {byte_cnt} 字节"));
    }
    if data.len() < need {
        return Err(format!("寄存器响应数据不足: 需 {need} 字节, 实际 {} 字节", data.len()));
    }
    if data.len() < byte_cnt {
        return Err(format!("寄存器响应声明 {byte_cnt} 字节, 实际仅 {} 字节", data.len()));
    }
    if byte_cnt != need || data.len() != need {
        log::debug!("Modbus TCP 寄存器响应含额外字节(容忍): byte_count={byte_cnt}, data_len={}, need={need}", data.len());
    }
    Ok((0..cnt as usize)
        .map(|i| u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]))
        .collect())
}

/// 位读响应解码:容忍额外字节,拒绝短响应/声明矛盾。
fn decode_bits(resp: &[u8], cnt: u16) -> Result<Vec<bool>, String> {
    let byte_cnt = *resp.get(1).ok_or("位响应缺少字节数")? as usize;
    let need = (cnt as usize).div_ceil(8);
    let data = &resp[2..];
    if byte_cnt < need {
        return Err(format!("位响应字节数不足: 请求 {cnt} 位需 {need} 字节, 响应声明 {byte_cnt} 字节"));
    }
    if data.len() < need {
        return Err(format!("位响应数据不足: 需 {need} 字节, 实际 {} 字节", data.len()));
    }
    if data.len() < byte_cnt {
        return Err(format!("位响应声明 {byte_cnt} 字节, 实际仅 {} 字节", data.len()));
    }
    let mut out = Vec::with_capacity(cnt as usize);
    for i in 0..cnt as usize {
        out.push(data[i / 8] >> (i % 8) & 1 != 0);
    }
    Ok(out)
}

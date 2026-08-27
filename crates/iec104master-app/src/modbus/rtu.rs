//! Modbus RTU 串口 transport: tokio-serial 打开串口 + tokio-modbus client::rtu 委托。

use super::ModbusTransport;
use std::future::Future;
use std::pin::Pin;
use tokio_modbus::prelude::*;

pub struct RtuTransport {
    ctx: tokio_modbus::client::Context,
}

impl RtuTransport {
    /// 打开串口并 attach 从站号。data_bits∈{5..8},stop_bits∈{1,2},parity∈{none,odd,even}。
    pub fn open(
        path: &str,
        baud_rate: u32,
        data_bits: u8,
        stop_bits: u8,
        parity: &str,
        slave_id: u8,
    ) -> Result<Self, String> {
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
        let builder = tokio_serial::new(path, baud_rate)
            .data_bits(data_bits)
            .stop_bits(stop_bits)
            .parity(parity)
            .flow_control(tokio_serial::FlowControl::None);
        let stream = tokio_serial::SerialStream::open(&builder)
            .map_err(|e| format!("串口打开失败({path}): {e}"))?;
        let ctx = tokio_modbus::client::rtu::attach_slave(stream, Slave(slave_id));
        Ok(Self { ctx })
    }
}

// 与 tcp.rs 等价的委托宏(避免跨文件宏导出编排成本)。
macro_rules! delegate_read {
    ($name:ident, $method:ident, $ret:ty) => {
        fn $name(
            &mut self,
            addr: u16,
            cnt: u16,
        ) -> Pin<Box<dyn Future<Output = Result<$ret, String>> + Send + '_>> {
            Box::pin(async move {
                // tokio_modbus::Result<T> 是两层: 外层 Error(传输) + 内层 ExceptionCode(协议)。
                self.ctx
                    .$method(addr, cnt)
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
            })
        }
    };
}

impl ModbusTransport for RtuTransport {
    delegate_read!(read_coils, read_coils, Vec<bool>);
    delegate_read!(read_discrete_inputs, read_discrete_inputs, Vec<bool>);
    delegate_read!(read_input_registers, read_input_registers, Vec<u16>);
    delegate_read!(read_holding_registers, read_holding_registers, Vec<u16>);

    fn write_single_coil(
        &mut self,
        addr: u16,
        v: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            self.ctx
                .write_single_coil(addr, v)
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        })
    }

    fn write_single_register(
        &mut self,
        addr: u16,
        v: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            self.ctx
                .write_single_register(addr, v)
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        })
    }

    fn write_multiple_registers(
        &mut self,
        addr: u16,
        values: &[u16],
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        let values = values.to_vec();
        Box::pin(async move {
            self.ctx
                .write_multiple_registers(addr, &values)
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        })
    }
}

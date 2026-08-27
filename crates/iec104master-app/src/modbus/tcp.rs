//! Modbus TCP transport: 内部持 tokio-modbus 客户端 Context,方法委托读写。
//!
//! 注意 Context 的读写方法需 `&mut self`(内部有请求序列号/连接状态),
//! 故 `ModbusTransport` 的读写方法也取 `&mut self`。

use super::ModbusTransport;
use std::future::Future;
use std::pin::Pin;
use tokio_modbus::prelude::*;

pub struct TcpTransport {
    ctx: tokio_modbus::client::Context,
}

impl TcpTransport {
    /// 连接 TCP 从站并指定 unit id(slave)。
    pub async fn connect(addr: std::net::SocketAddr, slave_id: u8) -> Result<Self, String> {
        let ctx = tokio_modbus::client::tcp::connect_slave(addr, Slave(slave_id))
            .await
            .map_err(|e| format!("Modbus TCP 连接失败: {e}"))?;
        Ok(Self { ctx })
    }
}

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

impl ModbusTransport for TcpTransport {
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

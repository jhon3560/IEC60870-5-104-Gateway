//! Modbus 主站驱动(步骤1: TCP transport + ModbusMaster 骨架 + 轮询读寄存器 → YC)。
//!
//! 分层:
//! - `ModbusTransport` trait: 统一 TCP/UDP/RTU 三种通信方式的读写抽象(步骤2 补齐 UDP/RTU);
//! - `tcp::TcpTransport`: tokio-modbus TCP 实现;
//! - `master::ModbusMaster`: 实现 `ProtocolMaster`(复用 received_data + 轮询引擎 + 点表映射)。

pub mod master;
pub mod rtu;
pub mod tcp;
pub mod udp;

use std::future::Future;
use std::pin::Pin;

/// 统一三种通信方式(TCP/UDP/RTU)的读写抽象,为步骤2 的 UDP/RTU 铺路。
/// 方法返回 boxed future 以保持 dyn 兼容(可装箱成 `Box<dyn ModbusTransport + Send>`)。
pub trait ModbusTransport: Send {
    fn read_coils(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>>;
    fn read_discrete_inputs(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<bool>, String>> + Send + '_>>;
    fn read_input_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>>;
    fn read_holding_registers(
        &mut self,
        addr: u16,
        cnt: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u16>, String>> + Send + '_>>;
    fn write_single_coil(
        &mut self,
        addr: u16,
        v: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
    fn write_single_register(
        &mut self,
        addr: u16,
        v: u16,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
    fn write_multiple_registers(
        &mut self,
        addr: u16,
        values: &[u16],
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
}

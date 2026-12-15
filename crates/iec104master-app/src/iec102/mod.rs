//! IEC 60870-5-102(电能累计量传输)主站驱动。
//!
//! **两套链路层, 别混淆**:
//! - [`master`] = 「102 ASDU 套 104 APCI」的历史方言(TCP, STARTDT/k-w/15 位序号);
//! - [`ft12_master`] = **标准 102 链路层 FT1.2**(固定帧/可变帧/E5、链路地址、校验和、
//!   FCB 交替、1/2 级数据轮询;支持串口 RS-485 与 FT1.2 over TCP)。
//!   对接真实电表/ERTU 用这一个。
//!
//! 链路层 APCI 与 IEC 60870-5-104 完全一致(0x68 起始 / I/S/U 帧 / 发送接收序号 /
//! K-W 窗口 / T0-T3 / STARTDT),此处复用 [`iec104sim_core::master::ProtocolState`]
//! 做序号与窗口,并用 [`iec104sim_core::iec102`] 做 ASDU 层编解码。
//!
//! 分层:
//! - `Iec102Config`: 连接与协议参数;
//! - `Iec102Master`: 实现 [`crate::scada_runtime::ProtocolMaster`];
//!   - `refresh_all` 下发 `C_CI_NA_2`(读最老积分周期计费累计量);
//!   - `refresh_counters` 下发 `C_CI_NI_2`(读最老积分周期运行累计量);
//!   - 收到的累计量对象映射为 KWH 类 `DataPoint`(`AsduTypeId::MItNa1` /
//!     `DataPointValue::IntegratedTotal`,`ioa` = RRI);
//!   - `sync_clock` / `send_control` 返回"不支持"(102 无遥控)。

pub mod master;
pub mod ft12_master;

pub use master::{Iec102Config, Iec102Master};
pub use ft12_master::{Ft12Target, Iec102Ft12Config, Iec102Ft12Master};

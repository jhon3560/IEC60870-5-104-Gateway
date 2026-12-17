//! 光伏四可采集控制网关/DTU 软件库（可运行产品基线 v1.0）。
pub mod cloud;
pub mod config;
pub mod control;
pub mod dispatch;
pub mod modbus;
pub mod runtime;
pub mod sim;
pub mod state;
pub mod storage;
pub mod web;

pub const VERSION: &str = "1.0.0";

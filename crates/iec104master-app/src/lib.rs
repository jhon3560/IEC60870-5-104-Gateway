mod commands;
pub mod reconnect;
mod state;
pub mod update;
pub mod scada_db;
pub mod scada_runtime;
pub mod modbus;
pub mod iec102;
pub mod opcua;
pub mod scada_influx;
pub mod influx_spool;
pub mod scada_mqtt;
pub mod scada_service;
pub mod scada_auth;
pub mod scada_cluster;

use scada_db::Database;
use scada_runtime::ScadaState;
use state::AppState;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;

fn get_db_path(app: &tauri::AppHandle) -> PathBuf {
    let mut path = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    std::fs::create_dir_all(&path).ok();
    path.push("scada.db");
    path
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        // 单实例: 再次运行本程序 → 唤起已有实例窗口并退出本次进程
        // (后台运行模式下用同一命令恢复窗口)。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            // Connection commands
            commands::create_connection,
            commands::connect_master,
            commands::disconnect_master,
            commands::delete_connection,
            commands::list_connections,
            // IEC 104 commands
            commands::send_interrogation,
            commands::send_group_interrogation,
            commands::send_interrogation_deactivation,
            commands::send_clock_sync,
            commands::send_counter_read,
            commands::send_counter_read_deactivation,
            commands::send_broadcast_gi,
            commands::send_broadcast_clock_sync,
            commands::send_broadcast_counter_read,
            commands::send_broadcast_gi_deactivation,
            commands::send_broadcast_counter_read_deactivation,
            commands::send_control_command,
            commands::send_raw_apdu,
            // Data commands
            commands::clear_received_data,
            commands::get_received_data,
            commands::get_received_data_since,
            // Log commands
            commands::get_communication_logs,
            commands::clear_communication_logs,
            commands::export_logs_csv,
            commands::save_logs_csv,
            commands::set_logging_enabled,
            // Config file save/open
            commands::save_config,
            commands::load_config,
            // Tool commands
            commands::parse_hex,
            commands::parse_frame_full,
            // Update commands
            update::check_for_update,
            update::install_update,
            update::snooze_update,
            // SCADA 配置管理
            // SCADA 运行时
            // SCADA InfluxDB 存储
        ])
        .setup(|app| {
            // 后台模式(--background): 启动即隐藏窗口,采集照常运行,
            // 由二次启动/托盘唤回。用于 systemd 开机自启。
            if std::env::args().any(|a| a == "--background") {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            // 初始化 SCADA 配置库 + 运行时引擎。
            let db_path = get_db_path(app.handle());
            log::info!("SCADA database: {}", db_path.display());
            let db = Arc::new(Database::open(db_path).expect("Failed to open SCADA database"));
            let scada = ScadaState::new(db);
            app.manage(scada.clone());
            // 控制台模式: 采集由 scada-gatewayd 守护进程负责,本进程的
            // 内嵌运行时保持休眠(不拉起链路),避免与守护进程双重采集。
            // scada.runtime.start_all(); // 仅内嵌模式启用

            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod audit_command_registration_tests {
    /// 2026-12 审计（CG-01/CG-05）：所有 #[tauri::command] 必须出现在 generate_handler! 中。
    /// 历史上 send_raw_apdu 未注册导致点击必报 "command not found"；该测试防止漏注册。
    #[test]
    fn all_tauri_commands_are_registered() {
        let src = include_str!("commands.rs");
        let lib = include_str!("lib.rs");
        let lines: Vec<&str> = src.lines().collect();
        let mut missing: Vec<String> = Vec::new();
        let mut count = 0usize;
        for (i, line) in lines.iter().enumerate() {
            if line.trim() == "#[tauri::command]" {
                for l in lines.iter().skip(i + 1).take(16) {
                    let t = l.trim();
                    if let Some(rest) = t
                        .strip_prefix("pub async fn ")
                        .or_else(|| t.strip_prefix("pub fn "))
                    {
                        let name = rest.split('(').next().unwrap_or("").trim();
                        count += 1;
                        if !lib.contains(&format!("commands::{name}")) {
                            missing.push(name.to_string());
                        }
                        break;
                    }
                }
            }
        }
        assert!(count > 0, "no #[tauri::command] found in commands.rs");
        assert!(
            missing.is_empty(),
            "tauri commands not registered in generate_handler!: {missing:?}"
        );
    }
}

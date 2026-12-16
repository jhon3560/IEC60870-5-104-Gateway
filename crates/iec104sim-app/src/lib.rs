mod commands;
mod state;
pub mod update;

use state::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            // Server commands
            commands::create_server,
            commands::start_server,
            commands::stop_server,
            commands::delete_server,
            commands::list_servers,
            commands::update_server_transport,
            commands::list_bind_address_suggestions,
            // Station commands
            commands::add_station,
            commands::remove_station,
            commands::list_stations,
            // Data point commands
            commands::add_data_point,
            commands::update_data_point_definition,
            commands::list_control_mapping_targets,
            commands::batch_add_data_points,
            commands::remove_data_point,
            commands::batch_remove_data_points,
            commands::batch_update_control_options,
            commands::update_data_point,
            commands::set_data_point_quality,
            commands::batch_set_data_point_quality,
            commands::batch_update_data_points,
            commands::list_data_points,
            commands::list_data_points_since,
            commands::get_data_point,
            // Log commands
            commands::get_communication_logs,
            commands::clear_communication_logs,
            commands::export_logs_csv,
            commands::save_logs_csv,
            // Simulation commands
            commands::random_mutate_data_points,
            commands::set_cyclic_config,
            // Remote operation configuration (远动运行参数)
            commands::set_protocol_timing,
            commands::get_protocol_timing,
            commands::set_remote_operation_config,
            commands::get_remote_operation_config,
            commands::start_point_mutation,
            commands::stop_point_mutation,
            commands::list_point_mutations,
            // Config file save/open
            commands::save_config,
            commands::load_config,
            // Tool commands
            commands::parse_hex,
            commands::parse_apci,
            commands::parse_frame_full,
            // Update commands
            update::check_for_update,
            update::install_update,
            update::snooze_update,
        ])
        .setup(|app| {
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

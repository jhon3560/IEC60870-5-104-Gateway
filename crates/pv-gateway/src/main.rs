//! pv-gateway CLI：光伏四可采集控制网关/DTU 软件。
use pv_gateway::cloud::spawn_cloud;
use pv_gateway::config::Config;
use pv_gateway::dispatch::{build_slave, spawn_sync};
use pv_gateway::runtime::Runtime;
use pv_gateway::web::spawn_web;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;

const DEMO_CONFIG: &str = include_str!("../configs/pv-demo.json");

fn usage() {
    println!(
        "pv-gateway {} — 光伏四可采集控制终端（Modbus / IEC104 从站 / MQTT / Web / 控制 / 存储）",
        pv_gateway::VERSION
    );
    println!("用法:");
    println!("  pv-gateway run [--config <path>] [--demo]  启动采集/调度/云/Web 服务");
    println!("  pv-gateway check [--config <path>]         校验配置并打印告警");
    println!("  pv-gateway version                         显示版本");
    println!("  pv-gateway help                            显示帮助");
    println!("说明: --demo 使用内置演示配置（模拟器 + 104 + Web + 云端 JSON 文件）；生产请指定 --config 并关闭 simulation。");
}

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = "run".to_string();
    let mut config_path: Option<PathBuf> = None;
    let mut demo = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "run" | "serve" => {
                cmd = "run".into();
            }
            "check" => {
                cmd = "check".into();
            }
            "version" | "--version" | "-V" => {
                println!("pv-gateway {}", pv_gateway::VERSION);
                return;
            }
            "help" | "--help" | "-h" => {
                usage();
                return;
            }
            "--config" | "-c" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("缺少 --config 参数值");
                    std::process::exit(2);
                }
                config_path = Some(PathBuf::from(&args[i]));
            }
            "--demo" => {
                demo = true;
            }
            other => {
                eprintln!("未知参数: {other}");
                usage();
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let config = if let Some(p) = &config_path {
        match Config::from_file(p) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else if cmd == "run" || cmd == "check" {
        if cmd == "check" && !demo {
            eprintln!("请指定 --config <path> 或 --demo");
            std::process::exit(2);
        }
        match serde_json::from_str::<Config>(DEMO_CONFIG) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("内置 demo 配置解析失败: {e}");
                std::process::exit(1);
            }
        }
    } else {
        usage();
        return;
    };
    if cmd == "check" {
        match config.validate() {
            Ok(warns) => {
                println!(
                    "配置校验通过: {}（{} 台逆变器，容量 {:.1} kW）",
                    config.station.name,
                    config.inverters.len(),
                    config.total_capacity_kw()
                );
                println!(
                    "调度: {}:{} · 云端: {} · Web: {}:{} · 存储: {}（保留 {} 天）",
                    config.dispatch.bind,
                    config.dispatch.port,
                    config.cloud.mode,
                    config.web.bind,
                    config.web.port,
                    config.storage.path,
                    config.storage.retention_days
                );
                for w in warns {
                    println!("[warn] {w}");
                }
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    // run
    let rt = match Runtime::new(config.clone()).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("启动失败: {e}");
            std::process::exit(1);
        }
    };
    let (shutdown_tx, _) = broadcast::channel::<()>(8);
    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // 104 调度从站
    if config.dispatch.enabled {
        match build_slave(&config, rt.clone()).await {
            Ok((mut server, map)) => {
                if let Err(e) = server.start().await {
                    eprintln!("启动 IEC104 从站失败: {e}");
                    rt.shutdown().await;
                    std::process::exit(1);
                }
                let server = Arc::new(server);
                let sync = spawn_sync(server.clone(), rt.clone(), map.clone());
                tasks.push(sync);
                let srv_check = server.clone();
                let rt_check = rt.clone();
                tasks.push(tokio::spawn(async move {
                    // 保持 server 存活并定期更新连接状态由 sync 负责
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                        let _ = &srv_check;
                        let _ = &rt_check;
                    }
                }));
                println!(
                    "IEC104 从站: {}:{}（CA={}, SBO={}, 点表 {} 个遥测/遥信 + {} 个控制）",
                    config.dispatch.bind,
                    config.dispatch.port,
                    config.station.common_address,
                    config.dispatch.sbo_enforce,
                    map.points.len(),
                    map.controls.len()
                );
            }
            Err(e) => {
                eprintln!("构建 IEC104 从站失败: {e}");
                rt.shutdown().await;
                std::process::exit(1);
            }
        }
    } else {
        println!("IEC104 调度从站: 已禁用");
    }

    // 云端通道
    tasks.extend(spawn_cloud(rt.clone()));

    // Web
    let web_addr = match spawn_web(rt.clone(), shutdown_tx.subscribe()).await {
        Ok((addr, h)) => {
            tasks.push(h);
            addr
        }
        Err(e) => {
            eprintln!("启动 Web 失败: {e}");
            rt.shutdown().await;
            std::process::exit(1);
        }
    };

    println!("──────────────────────────────────────────────────────────────");
    println!("光伏四可采集控制终端 v{} 已启动", pv_gateway::VERSION);
    println!(
        "站点: {} ({}) · 容量 {:.1} kW · 模式 {}",
        config.station.name,
        config.station.id,
        config.total_capacity_kw(),
        config.control.initial_mode
    );
    println!("Web 控制台: http://{}/  访问令牌: {}", web_addr, rt.token);
    println!(
        "数据存储: {}（保留 {} 天）",
        config.storage.path, config.storage.retention_days
    );
    match config.cloud.mode.as_str() {
        "file" => println!("用户云通道: JSON 文件 {}", config.cloud.file_path),
        "mqtt" => println!(
            "用户云通道: MQTT {}:{} topic {}/telemetry",
            config.cloud.mqtt.host, config.cloud.mqtt.port, config.cloud.topic_prefix
        ),
        _ => println!("用户云通道: off"),
    }
    if config.simulation.enabled {
        println!(
            "模拟器: {}:{}（{} 台，仅演示/联调）",
            config.simulation.bind,
            config.simulation.port,
            config.inverters.len()
        );
    }
    println!("按 Ctrl-C 退出");
    println!("──────────────────────────────────────────────────────────────");

    // 初始轮询 + 周期轮询
    let rt_poll = rt.clone();
    tasks.push(tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_millis(
            rt_poll.config.polling.interval_ms.max(100),
        ));
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            iv.tick().await;
            rt_poll.poll_once().await;
        }
    }));

    let _ = tokio::signal::ctrl_c().await;
    println!("\n正在退出…");
    let _ = shutdown_tx.send(());
    for t in tasks {
        t.abort();
    }
    rt.shutdown().await;
    println!("已退出");
}

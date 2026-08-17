<div align="center">

# 🏭 SCADA 数据采集网关

**生产级 IEC 60870-5-104 数据采集平台：主站采集网关 + 双端协议模拟器**

[![License: MIT](https://img.shields.io/badge/License-MIT-lightgrey.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Linux%20·%20Windows%20·%20macOS-informational)]()
[![Rust](https://img.shields.io/badge/Rust-1.77%2B-orange)]()
[![Tauri](https://img.shields.io/badge/Tauri-2-blue)]()
[![Vue](https://img.shields.io/badge/Vue-3-brightgreen)]()

**Rust · Tauri 2 · Vue 3 · SQLite · InfluxDB / VictoriaMetrics**

![多主站链路实时通信日志](docs/screenshots/master-multi-ca-comm-log.png)

</div>

---

## 项目简介

面向发电 / 能源企业的 IEC 60870-5-104 数据采集与监控平台，四个组件一套代码库：

| 组件 | 形态 | 职责 |
|------|------|------|
| `scada_gatewayd` | 无头守护进程 | 采集 RTU/子站、工程变换、SOE 归档、时序存储、高可用集群、REST/WS 服务与静态托管 |
| `master-frontend` | 浏览器控制台 (Vue 3) | 实时总览 / 子站监视 / 事件记录 / 趋势曲线 / 配置管理 / 全局存储 / 高可用管理 / 协议调试 |
| `iec104master-app` | Tauri 2 桌面壳 | 与控制台共用服务层；内置 104 协议调试工具 |
| `iec104sim-app` | Tauri 2 桌面应用 | 从站模拟器（复用同一协议引擎） |

底层是纯协议引擎 `iec104sim-core`：主站/从站双端、帧重组、ASDU 全类型编解码、地址布局参数化、TLS 双向认证、k-w 流控。

## 核心能力

### 📡 协议采集
- **全标准 ASDU 类型**：遥信 / 遥测 / 累计量 / SOE（含 CP24/CP56 时标、打包 SQ=1 事件）；总召 / 对时 / 电度召唤 / 遥控（Select-Before-Operate 可选）
- **地址布局参数化**：CA 1/2 字节、COT 1/2 字节、IOA 1/2/3 字节，适配各种非标设备
- **链路级主备**：同站双链路同时在线、优先级仲裁、故障即切、高优先级稳定后抢占回切
- **TLS 双向认证**：主机名严格校验（可显式放宽）；k 发送窗口 + w 确认窗口流控

### 🛰️ 节点高可用
- 多网关节点**主备**（Active-Standby）或**负载均衡**（Load-Balancing）两种模式
- 多数派仲裁防脑裂、所有权哈希、心跳 2s、配置同步（AES-256-GCM 加密，凭据可选不进同步流）
- 切换事件时间线，控制台可查

### 💾 存储
- **SQLite v6**：配置库 + SOE 全量归档（独立线程批量事务，不阻塞采集）
- **时序库双后端**：InfluxDB 1.x / VictoriaMetrics（单机 / 集群双副本），行协议直通、热切换
- 工程变换（scale / offset / invert / 限幅）后入库；测点变位、SOE、周期快照三序列；趋势曲线回放

### 🔐 安全
- **双通道鉴权**：登录会话（Argon2id 哈希，7 天滑动）+ 机器令牌（节点互信 / 运维脚本）
- 登录限速 5 次 / 60 秒；默认密码写保护（严格模式可选）；CORS 白名单；密码脱敏读写
- 全链路有界缓冲（链路队列 4MB、时序缓冲 2 万行），时序库宕机丢弃计数不阻塞采集

### 🖥️ 控制台
- 浏览器免装客户端（REST 52 路由 + WebSocket 实时推送），纯中文界面
- 8 大页签 + 品质异常高亮 + 大点表虚拟滚动 + CSV 模板导入导出

## 架构

```mermaid
flowchart TB
    subgraph CONSOLE["控制台"]
        WEB["浏览器控制台<br/>master-frontend · Vue 3 + TS"]
        SHELL["Tauri 桌面壳<br/>iec104master-app"]
    end

    subgraph GW["scada_gatewayd 守护进程 (无头)"]
        API["REST (52 路由) + WebSocket<br/>鉴权中间件 · 静态托管"]
        subgraph SVC["scada_* 服务层 (与桌面壳共用)"]
            RTIME["scada_runtime<br/>链路 / 仲裁 / 分发 / 集群门控"]
            DB[("scada_db<br/>SQLite v6")]
            AUTH["scada_auth"]
            CLU["scada_cluster (HA)"]
            INF["scada_influx sink"]
        end
    end

    CORE["iec104sim-core 协议引擎<br/>帧重组 / ASDU 编解码 / 布局参数化 / TLS / 流控"]
    RTU[("RTU / 子站设备")]
    TS[("时序库<br/>InfluxDB 1.x / VictoriaMetrics")]

    WEB --> API
    SHELL --> SVC
    API --> SVC
    RTIME --> CORE
    CORE <-->|"IEC 60870-5-104 · TCP / TLS"| RTU
    INF --> TS
```

详细设计（模块职责、数据流、并发模型、鉴权 / 集群 / 存储、高可用拓扑图）见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 快速开始

### 部署（生产，Linux x86_64）

1. 下载部署包 `scada-gateway-<版本>-linux-x64.tar.gz`（含主程序 + 前端 + 安装脚本）
2. `tar xzf scada-gateway-<版本>-linux-x64.tar.gz && cd scada-gateway-<版本>-linux-x64 && sudo ./install.sh`（普通用户可用 `./install.sh --user`）
3. 访问 `http://<网关IP>:9090/?token=<安装时生成的令牌>`，默认账号 `admin / hxzn@8888`，首次登录建议立即改密
4. 时序库二选一：InfluxDB 1.x 或 VictoriaMetrics（docker compose 套件见包内 `db/`）

详见 [部署手册](docs/DEPLOY.md)（含单机 / 三节点高可用部署与升级）。

### 从源码构建

```bash
# 后端(需 Rust ≥ 1.77)
cargo build --release --workspace

# 前端(需 Node ≥ 18)
cd master-frontend && npm ci && npm run build

# 打部署包(主程序)
./scripts/make_deploy_pkg.sh
```

## 文档

| 文档 | 内容 |
|------|------|
| [功能手册](docs/FEATURES.md) | 控制台页签、协议支持矩阵、点表与工程值、能力总览 |
| [程序设计与架构](docs/ARCHITECTURE.md) | 系统组成与架构图（mermaid）、数据流、并发模型、鉴权 / 集群 / 存储设计、关键上限、测试体系 |
| [部署手册](docs/DEPLOY.md) | 单机 / 高可用部署、时序库三选一、systemd 安装、升级 |
| [运维手册](docs/OPS.md) | 服务管理、巡检、日志、备份、HA 运维、故障排查 |
| [时序库选型](docs/DB_SELECTION.md) | InfluxDB 1.x vs VictoriaMetrics 对比 |
| [高可用演练](docs/HA_PLAN.md) | HA 设计参数与历次演练记录 |
| [文档索引](docs/README.md) | 全部文档导航与快速检索 |

## 测试

- **Rust**：workspace 36 套件——单元（DB / 行协议 / 鉴权 / 会话 / 限速）+ 集成（headless 主从互操作、TLS 互认与重连、布局互操作、大 GI 吞吐、有界队列防死锁）
- **前端**：36 用例（vitest）——API 封装、格式化、状态管理

## 上游致谢

协议模拟器与桌面壳部分基于开源项目 [Karl-Dai/IEC60870-5-104-Simulator](https://github.com/Karl-Dai/IEC60870-5-104-Simulator)（MIT）扩展而来，在此致谢。

## License

[MIT](LICENSE)

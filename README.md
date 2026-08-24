<div align="center">

# 🏭 IEC60870-5-104-Simulator — SCADA 数据采集网关

**Rust-based IEC 60870-5-104 Industrial Gateway & Simulator**

面向发电 / 能源企业的 IEC 60870-5-104 数据采集与监控平台：主站采集网关 + 双端协议模拟器 + 节点高可用 + 时序存储 + 可视化控制台。

[![License: MIT](https://img.shields.io/badge/License-MIT-lightgrey.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Linux%20·%20Windows%20·%20macOS-informational)]()
[![Rust](https://img.shields.io/badge/Rust-1.77%2B-orange)]()
[![Tauri](https://img.shields.io/badge/Tauri-2-blue)]()
[![Vue](https://img.shields.io/badge/Vue-3-brightgreen)]()
[![IEC 104](https://img.shields.io/badge/IEC-60870--5--104-1f6feb)]()
[![HA](https://img.shields.io/badge/HighAvailability-Active--Standby%20·%20Load--Balance-0b7285)]()

**Rust · IEC 60870-5-104 · Tauri 2 · Vue 3 · SQLite · InfluxDB / VictoriaMetrics**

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
- 威胁模型与缓解矩阵见 [docs/security.md](docs/security.md)

### 🖥️ 控制台
- 浏览器免装客户端（REST 52 路由 + WebSocket 实时推送），纯中文界面
- 8 大页签 + 品质异常高亮 + 大点表虚拟滚动 + CSV 模板导入导出 + 测点搜索 / SOE 导出

## IEC 60870-5-104 Support Matrix

> 以下能力均有真实实现与测试覆盖（详见 [功能手册 §4 协议支持矩阵](docs/FEATURES.md)）。

| 类别 | 支持 | 说明 |
|------|------|------|
| 会话 | ✅ TCP / STARTDT / STOPDT / TESTFR / 自动重连 / 超时 | 双端全链路 |
| 监视方向 | ✅ 单点 / 双点 / 步位置 / 位串 / 归一化 / 标度化 / 短浮点 / 累计量 | 含 CP24/CP56 时标 |
| 控制方向 | ✅ 单命令 / 双命令 / 设点（归一化/标度化/短浮点）/ 步位 | Select-Before-Operate 可选 |
| 系统命令 | ✅ 总召 / 累计量召唤 / 时钟同步 | 遥信/遥测/电度分路 |
| 时标 | ✅ CP24 / CP56 | SOE 打包 SQ=1 |
| 地址布局 | ✅ CA 1/2 字节 · COT 1/2 字节 · IOA 1/2/3 字节 | 逐站可配 |
| 多站 / 多 CA | ✅ 连接隔离、状态隔离、重连与恢复 | 演示含双链路主备 |
| TLS | ✅ 双向认证（mTLS）、主机名校验、k/w 流控 | 可显式放宽 |

## 高可用与故障恢复（证据）

> 全部为真实演练/测试记录（2026-08-13，虚拟子站 + 本地多节点），完整矩阵见 [docs/FAULT_INJECTION.md](docs/FAULT_INJECTION.md)。

| 故障场景 | 实测行为 |
|----------|----------|
| Active 节点 kill -9 / 断网 | Standby 约 **2 秒**升主，链路接管，时序写入连续 |
| 主节点恢复 | 经 10s 抢占稳定期后回活跃，**无双连接** |
| 时序库不可用 | 丢弃计数不阻塞采集；HA 下仲裁失败自我隔离（防脑裂） |
| 从站断链 | 自动重连（自动化测试覆盖） |
| 负载均衡节点故障 | 6 秒内所有权重分配，全部链路在线 |
| 三节点多数派 | 2/3 保持活跃；1/3 自我隔离防脑裂 |
| 取消高可用 | 单机继续采集，其余节点解列不双采 |

## 性能与容量

- 大总召吞吐：35,000 点 GI **10 秒内**完成（自动化回归，`large_gi_throughput`），SQ=1 打包使 I 帧数远低于点数。
- 容量上限：批量加点 100,000 / IOA 3 字节 / k-w 窗口 16,383 / 链路队列 4MB / SOE 缓冲 2,000 点/站。
- Benchmark 表（并发连接 / points/s / P50/P95/P99 / CPU/RSS / 长稳）与复现方法见 [docs/PERFORMANCE.md](docs/PERFORMANCE.md)。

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

### 一键演示（Demo，最快路径）

```bash
# 1) 写入演示配置（单位/子站/双链路/点表）
cargo run --release -p iec104master-app --bin scada_demo -- seed /tmp/scada.db

# 2) 起无头从站模拟器（遥信翻转 / 遥测爬坡 / 电度累计）
cargo run --release -p iec104master-app --bin scada_demo -- slave 2404 &

# 3) 起网关（REST/WS + 控制台）
SCADA_GATEWAY_DB=/tmp/scada.db SCADA_GATEWAY_TOKEN=demo \
  cargo run --release -p iec104master-app --bin scada_gatewayd

# 4) 浏览器打开 http://127.0.0.1:9090 ，登录 admin / hxzn@8888
```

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

## 工程化与测试

- **Rust**：workspace 全部套件 **0 失败**（单测 + headless 主从集成 + TLS + 大 GI 吞吐 + 有界队列防死锁 + 故障/重连回归）。详见 [docs/FAULT_INJECTION.md](docs/FAULT_INJECTION.md)。
- **前端**：vitest 全部用例 **0 失败**（API 封装、鉴权、格式化、UI 组件交互、搜索/导出/空态区分回归）。
- 本地回归命令：

```bash
cargo test --workspace
cd master-frontend && npx vue-tsc -b && npm test
```

## 文档

| 文档 | 内容 |
|------|------|
| [功能手册](docs/FEATURES.md) | 控制台页签、协议支持矩阵、点表与工程值、能力总览、规模上限 |
| [程序设计与架构](docs/ARCHITECTURE.md) | 系统组成与架构图（mermaid）、数据流、并发模型、鉴权 / 集群 / 存储设计、关键上限、测试体系 |
| [部署手册](docs/DEPLOY.md) | 单机 / 高可用部署、时序库三选一、systemd 安装、升级 |
| [运维手册](docs/OPS.md) | 服务管理、巡检、日志、备份、HA 运维、故障排查 |
| [安全设计（Threat Model）](docs/security.md) | 资产、信任边界、攻击面、威胁与缓解、密钥管理 |
| [故障注入矩阵](docs/FAULT_INJECTION.md) | 故障场景 → 预期 → 证据（演练/测试）→ 状态 |
| [性能与容量](docs/PERFORMANCE.md) | 容量上限、已实测证据、Benchmark 待实测项与复现方法 |
| [高可用演练](docs/HA_PLAN.md) | HA 设计参数与历次演练记录（主备 / 负载均衡 / 三节点多数派） |
| [时序库选型](docs/DB_SELECTION.md) | InfluxDB 1.x vs VictoriaMetrics 对比 |
| [文档索引](docs/README.md) | 全部文档导航与快速检索 |

## 上游致谢

协议模拟器与桌面壳部分基于开源项目 [Karl-Dai/IEC60870-5-104-Simulator](https://github.com/Karl-Dai/IEC60870-5-104-Simulator)（MIT）扩展而来；本仓库在作者基础上完成了主站采集网关、节点高可用、时序存储、浏览器控制台等核心能力重构与扩展（见 git 历史），在此致谢上游。

## License

[MIT](LICENSE)

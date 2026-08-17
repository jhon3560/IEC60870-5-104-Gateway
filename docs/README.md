# SCADA 数据采集网关 — 文档索引

> 版本 v2.0.0 · 最后更新 2026-08-17

| 文档 | 内容 | 读者 |
|------|------|------|
| [ARCHITECTURE.md](ARCHITECTURE.md) | **程序设计与架构**：系统组成与架构图（mermaid）、高可用拓扑、部署视图、模块划分、数据流、并发模型、鉴权/集群/存储/安全设计、关键上限、测试体系 | 开发、集成、二次开发 |
| [FEATURES.md](FEATURES.md) | **功能手册**：控制台各页签功能、协议支持、高可用能力、API 摘要、规模上限 | 用户、集成、验收 |
| [DEPLOY.md](DEPLOY.md) | **部署手册**：单机/高可用部署、时序库三选一（含离线导入）、systemd 安装、升级 | 实施、交付 |
| [OPS.md](OPS.md) | **运维手册**：服务管理、日常巡检、日志解读、备份恢复、HA 运维、时序库运维、安全运维、故障排查 | 运维、值班 |
| [DB_SELECTION.md](DB_SELECTION.md) | 时序数据库选型对比（InfluxDB 1.x vs VictoriaMetrics 单机/集群） | 架构、选型 |
| [HA_PLAN.md](HA_PLAN.md) | 高可用设计参数与历次演练记录（主备切换/负载均衡/三节点多数派） | 架构、运维 |
| [DEV_PLAN.md](DEV_PLAN.md) | 开发规划与阶段完成记录（历史） | 开发 |
| ../REQUIREMENTS.md | 需求规格与验收对照 | 验收 |

## 快速导航

- **装完怎么用** → DEPLOY.md §3「首次使用」
- **链路连不上** → OPS.md §8「故障排查」
- **要加一台网关做高可用** → DEPLOY.md §4 + OPS.md §5
- **想知道里面怎么实现的** → ARCHITECTURE.md

# SCADA 数据采集网关 — 文档索引

> 版本 v2.0.0 · 最后更新 2026-08-17

| 文档 | 内容 | 读者 |
|------|------|------|
| [ARCHITECTURE.md](ARCHITECTURE.md) | **程序设计与架构**：系统组成与架构图（mermaid）、高可用拓扑、部署视图、模块划分、数据流、并发模型、鉴权/集群/存储/安全设计、关键上限、测试体系 | 开发、集成、二次开发 |
| [FEATURES.md](FEATURES.md) | **功能手册**：控制台各页签功能、协议支持、高可用能力、API 摘要、规模上限 | 用户、集成、验收 |
| [DEPLOY.md](DEPLOY.md) | **部署手册**：单机/高可用部署、时序库三选一（含离线导入）、systemd 安装、升级 | 实施、交付 |
| [OPS.md](OPS.md) | **运维手册**：服务管理、日常巡检、日志解读、备份恢复、HA 运维、时序库运维、安全运维、故障排查 | 运维、值班 |
| [DB_SELECTION.md](DB_SELECTION.md) | 时序数据库选型对比（InfluxDB 1.x vs VictoriaMetrics 单机/集群） | 架构、选型 |
| [POINT_MAPPING_NOTES.md](POINT_MAPPING_NOTES.md) | **点表配置转换注意**：Excel 点号→104 IOA 映射、抓包/总召方法、导入陷阱、验证清单（牟平接入实测） | 实施、集成 |
| [PROGRAM_ISSUES_REVIEW.md](PROGRAM_ISSUES_REVIEW.md) | **程序问题总结**：牟平接入暴露的问题（唯一约束/无批量删除/历史串名/无解码入口等） | 开发、架构 |
| [POINT_IMPORT_SPLIT_NOTE.md](POINT_IMPORT_SPLIT_NOTE.md) | **备忘：点表分开导入**：YX/YC 各自一个 CSV 分开导入的实操、程序支持性、注意事项 | 实施、集成 |
| [POINT_IMPORT_SIMPLE_FORMAT_REQ.md](POINT_IMPORT_SIMPLE_FORMAT_REQ.md) | **需求记录：两列点表直接导入**：待开发，API 参数设计 + 列数自适应方案 | 开发 |
| [HA_PLAN.md](HA_PLAN.md) | 高可用设计参数与历次演练记录（主备切换/负载均衡/三节点多数派） | 架构、运维 |
| [security.md](security.md) | **安全设计（Threat Model）**：资产、信任边界、攻击面、威胁与缓解、密钥管理 | 安全、架构 |
| [FAULT_INJECTION.md](FAULT_INJECTION.md) | **故障注入矩阵**：故障场景 → 预期 → 证据（演练/测试）→ 状态 | 测试、架构 |
| [PERFORMANCE.md](PERFORMANCE.md) | **性能与容量**：容量上限、已实测证据、Benchmark 待实测项与复现方法 | 性能、验收 |
| [DEV_PLAN.md](DEV_PLAN.md) | 开发规划与阶段完成记录（历史） | 开发 |
| ../REQUIREMENTS.md | 需求规格与验收对照 | 验收 |

## 快速导航

- **装完怎么用** → DEPLOY.md §3「首次使用」
- **点表对不上/数据串位** → POINT_MAPPING_NOTES.md（映射规律 + 抓包方法 + 验证清单）
- **YX/YC 分开导入** → POINT_IMPORT_SPLIT_NOTE.md（分开 CSV 导入实操）
- **链路连不上** → OPS.md §8「故障排查」
- **要加一台网关做高可用** → DEPLOY.md §4 + OPS.md §5
- **想知道里面怎么实现的** → ARCHITECTURE.md

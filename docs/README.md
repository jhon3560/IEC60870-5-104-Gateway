# SCADA 数据采集网关 — 文档索引

> 最后更新 2026-12-15（本轮审计/修复后）。**活文档只列在下面这张表**；
> 一次性规划/评审已移入 [`archive/`](archive/README.md)，不再维护，不代表当前实现。

| 文档 | 内容 | 读者 |
|------|------|------|
| [ARCHITECTURE.md](ARCHITECTURE.md) | **架构与实现**：组件/拓扑、模块地图、数据流、协议引擎（104 / 102 / Modbus / OPC UA）、北向（时序库 / MQTT）、并发模型、关键上限、测试体系 | 开发、集成、二次开发 |
| [FEATURES.md](FEATURES.md) | **功能手册**：控制台页签、协议支持矩阵（南向/北向/模拟器）、分组召唤、TLS/mTLS、高可用、REST API 摘要、规模上限 | 用户、集成、验收 |
| [PROTOCOL_ROADMAP.md](PROTOCOL_ROADMAP.md) | **协议能力现状与差距**：已实现到什么程度、哪些没做、下一步优先级 | 产品、开发 |
| [IEC102_FT12.md](IEC102_FT12.md) | **IEC 60870-5-102（FT1.2 标准链路层）**：帧格式、标准 ASDU、记录地址、互通验证、**未实现项清单** | 开发、现场联调 |
| [MODBUS_SPEC.md](MODBUS_SPEC.md) | **Modbus 主站**：TCP/UDP/RTU、点表映射、报文上限与分块、RTU 共享总线、已修缺陷 | 开发、联调 |
| [OPCUA_MQTT_SPEC.md](OPCUA_MQTT_SPEC.md) | **OPC UA 采集 + MQTT 北向**：轮询/写入模型、安全策略、限流与落盘、已知边界 | 开发、联调 |
| [STORAGE_BACKEND_GUIDE.md](STORAGE_BACKEND_GUIDE.md) | **时序存储**：InfluxDB 1.x / VictoriaMetrics 双后端、行协议、字段与标签、查询、落盘缓冲 | 运维、实施 |
| [security.md](security.md) | **安全设计**：信任边界、鉴权/限速、TLS/mTLS、OPC UA 安全策略、集群加密、**已知缺口** | 安全、架构 |
| [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) | **已知不足与设计取舍**（一份清单看完所有"没做/刻意不做/打了折扣"的地方） | 全部 |
| [AUDIT_2026-12.md](AUDIT_2026-12.md) | **2026-12 审计与修复纪要**：问题编号、证据、修法、残留项 | 开发、验收 |
| [IOT_EDGE_PLAN.md](IOT_EDGE_PLAN.md) | **4G 端侧物联网网关规划**（分支 `feature/iot-edge-gateway`）：裁剪/采集·透传·监听/诊断/远程维护/认证·授权(License)/防盗版/公网安全基线/UI/里程碑 | 产品、开发 |
| [IOT_CLOUD_PLAN.md](IOT_CLOUD_PLAN.md) | **端侧配套云端平台规划**（分支 `feature/iot-edge-gateway`）：账号租户/设备注册认领/远程控制/配置·OTA·诊断任务/告警报表/License 签发/开放 API/数据模型/里程碑 | 产品、开发 |
| [DEPLOY.md](DEPLOY.md) | **部署手册**：单机 / 高可用、时序库三选一、systemd、升级 | 实施、交付 |
| [OPS.md](OPS.md) | **运维手册**：服务管理、巡检、日志解读、备份恢复、HA 运维、故障排查 | 运维、值班 |
| [PAGE_MANUAL.md](PAGE_MANUAL.md) | **控制台页面手册**（逐页截图 + 说明） | 用户 |
| [../CHANGELOG.md](../CHANGELOG.md) | 版本变更流水（最新段在最前） | 全部 |

## 快速导航

- **装完怎么用** → [DEPLOY.md](DEPLOY.md) §3「首次使用」
- **支持哪些协议、到什么程度** → [FEATURES.md](FEATURES.md) §4 + [PROTOCOL_ROADMAP.md](PROTOCOL_ROADMAP.md)
- **接真实电表（102）** → [IEC102_FT12.md](IEC102_FT12.md)（用 `iec102_ft12`，不是旧 `iec102`）
- **接 Modbus / OPC UA** → [MODBUS_SPEC.md](MODBUS_SPEC.md) / [OPCUA_MQTT_SPEC.md](OPCUA_MQTT_SPEC.md)
- **链路连不上 / 数据不进快照** → [OPS.md](OPS.md) 故障排查
- **哪些事它做不到 / 为什么不这么做** → [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)
- **加一台网关做高可用** → [ARCHITECTURE.md](ARCHITECTURE.md) 高可用 + [OPS.md](OPS.md)

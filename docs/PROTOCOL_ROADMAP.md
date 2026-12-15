# 协议能力现状与路线

> 最后更新 2026-12-15。把"已经做到什么程度 / 还没做 / 下一步"写清楚。
> 逐条的不足与取舍见 [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)。

## 1. 现状地图

| 协议 | 角色 | 链路层 | ASDU/应用层 | 完成度 | 主要缺口 |
|---|---|---|---|---|---|
| IEC 60870-5-104 | 主站 + 从站(模拟器) | APCI(0x68 + 4B ctrl + k/w 15 位序号) | 全标准类型 | **生产可用** | 无 SAv5(62351-5)；从站 mTLS 仅 PEM |
| IEC 60870-5-102 | 主站 + 从站(测试用) | **FT1.2**(标准) | **标准 102**(累计量/单点/71/72/读命令解码) | **可接电表**(未接真实表验证) | 签名不校验；读命令只发最老周期类；`M_EI_NA_2`/私有类型原样 |
| IEC 60870-5-102（旧） | 主站 | 104 APCI | 私有方言 | 仅自家兼容 | 勿用于现场 |
| Modbus | 主站 | TCP / UDP / RTU | FC 01/02/03/04/05/06/10 | **生产可用** | 无 ASCII；RTU 跨进程共享串口不支持 |
| OPC UA | 主站 | TCP + 可选 Basic256Sha256/SignAndEncrypt | 轮询 read / write | **可用(轮询式)** | 无 Subscription/browse；nodeId 固定 `ns=2;i=id`；无 select |
| MQTT | 北向 | TCP(无 TLS 配置项) | publish JSON | 可用 | 无 TLS/retained；无订阅 |
| InfluxDB 1.x / VictoriaMetrics | 北向 | HTTP | 行协议写 / 查询 | 生产可用 | 轮询查询 |
| IEC 60870-5-103 | — | — | — | **未做** | 无支持（104 的 C_CS_NA_1「时钟同步」是类型 103，不是 IEC 103 规约） |

## 2. 已落地的重要能力（按时间）

- IEC104：全 ASDU、布局参数化（CA/COT/IOA）、k/w 流控、t0-t3、总召/电度/对时/遥控（SbO 可选）、
  **分组召唤**（QOI 21..36）、重复帧/乱序校验、遥控同键串行、归一化分母可配（默认 32768）。
- 多协议主站：Modbus（TCP/UDP/RTU，共享串口总线）、OPC UA（轮询/写/安全策略）、
  IEC102（标准 FT1.2）。
- 北向：InfluxDB 1.x / VictoriaMetrics 双后端 + 落盘补发；MQTT + 落盘补发。
- 模拟器：104 从站（Tauri，含 TLS/mTLS/分组召唤）+ 102 FT1.2 从站（core）。
- 高可用：主备/分片 + 多数派/见证者仲裁 + 加密配置同步；链路级主备。

## 3. 下一步优先级（建议）

| 优先级 | 项 | 理由 | 估计 |
|---|---|---|---|
| 高 | **IEC 62351-5 (SAv5) 认证 A-Profile** | 西门子/SICAM 高安全模式的硬门槛；缺它接不了 | 大（多消息类型 + 密钥/证书管理；建议先「站点关联 + 挑战应答」最小闭环） |
| 高 | **OPC UA Subscription + nodeId 配置** | 轮询大点表浪费带宽；现场 nodeId 很少是 `ns=2;i=id` | 中 |
| 中 | **IEC102 读命令形状补全**（地址范围/过去周期/时间范围 + 界面暴露）+ 签名按现场口径校验 | 部分电表只支持这些读法 | 中 |
| 中 | **MQTT TLS + retained** | 跨网络部署需要 | 小 |
| 中 | **反向代理 XFF 信任开关** | nginx 部署下限速/IP 日志失真 | 小 |
| 低 | 会话绝对上限 / RBAC / 遥控审计 | 合规与多人使用 | 小-中 |
| 低 | Modbus 从站 / OPC UA Server / IEC103 主站 | 暂无需求 | 大 |

## 4. 相关文档

- [IEC102_FT12.md](IEC102_FT12.md) — FT1.2 帧/ASDU/记录地址/未实现项
- [MODBUS_SPEC.md](MODBUS_SPEC.md) — Modbus 实现细节与限制
- [OPCUA_MQTT_SPEC.md](OPCUA_MQTT_SPEC.md) — OPC UA / MQTT 实现与限制
- [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) — 全部不足与取舍汇总

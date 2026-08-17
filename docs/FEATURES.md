# SCADA 数据采集网关 — 功能手册

> 版本 v2.0.0 · 控制台地址 `http://<网关IP>:9090` · 登录后使用（默认 admin / hxzn@8888；改密可选，见 DEPLOY.md）

## 1. 产品能力总览

| 能力 | 说明 |
|------|------|
| 协议采集 | IEC 60870-5-104 over TCP/TLS；全标准 ASDU 类型（遥信/遥测/累计量/SOE/打包事件，CP24/CP56 时标）；总召/对时/电度召唤/遥控（S/E 可选） |
| 链路高可用 | 同一子站配主备双链路，同时连接、优先级仲裁、故障即切、高优先级稳定后抢占回切 |
| 工程化 | 测点映射：比例/偏移/取反/上下限；品质位解析（IV/NT/SB/BL）；单位树分级管理 |
| 历史数据 | SOE 全量归档（SQLite）+ 测点变位/周期快照入时序库；趋势曲线回放 |
| 节点高可用 | 多网关节点：主备（Active-Standby）或负载均衡（Load-Balancing）；多数派仲裁防脑裂；配置加密同步 |
| 时序后端 | InfluxDB 1.x 或 VictoriaMetrics（单机/集群双副本），行协议直通，热切换 |
| 安全 | 登录会话 + 机器令牌双通道；默认密码严格模式（可选开关，默认关闭）；TLS 主机名严格校验；存储凭据加密同步（可选） |
| 界面 | 纯中文控制台；浏览器免装客户端；另提供桌面壳（含 104 协议调试工具与从站模拟器） |

## 2. 控制台页签

| 页签 | 功能 |
|------|------|
| **实时总览** | 全站状态卡：每站活跃链路、测点数、链路状态灯、最近数据时间；告警汇总入口 |
| **子站监视** | 单站实时快照：分类筛选（遥信/遥测/SOE/电度）、品质异常高亮、虚拟滚动大点表、数值格式化（比例/单位） |
| **事件记录** | SOE 全量记录：倒序、按站筛选、分页；变位前后值、品质、来源链路 |
| **趋势曲线** | 按测点多选、时间段回放（数据来自时序库）；集群模式下自动代理到拥有节点 |
| **配置管理** | 单位树增删改移；子站/链路（含 TLS、主机名校验开关）/测点/参数全表单；测点 CSV 模板导入导出；批量加点 |
| **全局存储** | 时序后端配置：存储类型（InfluxDB 1.x / VictoriaMetrics）、地址/库/账号、集群模式开关、快照间隔、同步开关；写入统计（成功/失败/丢弃/最近错误）；连接测试 |
| **高可用管理** | 集群拓扑：各节点角色（活跃/热备）、健康、所有权、心跳延迟；切换事件时间线；集群模式与参数配置 |
| **协议调试** | 104 协议调试工具（保留上游能力）：手动建连、逐帧日志、参数（t0-t3/k/w/QOI）配置；从站模拟器入口 |

## 3. 采集与链路功能细节

- **主备双链路**：链路角色 primary/backup/bypass + 优先级；主备同时在线，数据按 (CA, IOA, ASDU 类型) 去重；主故障自动切备，主恢复稳定期（可配）后自动抢占。
- **链路状态**：在线/降级/连接中/失败/已停止；实时统计（收点数、重连次数、距上次数据秒数）。
- **链路日志**：每链路收发帧日志（16 进制载荷 + 解析摘要），调试面板可查。
- **周期任务**（站参数可配）：总召间隔、电度召唤间隔、对时间隔；手动总召/对时/电度/遥控入口。
- **遥控**：单点/双点命令、设点、步位、归一化；Select-Before-Operate 可选；QU/QL 限定词可配。

## 3.1 点表与工程值

写点表通常只需「点号 IOA + 点名 + 分类 + ASDU 类型 ID」,其余字段按需:

```
协议原始值 (raw) → 工程变换 → 工程值 (engineered) → 存库 + 显示
                   invert → ×scale → +offset
```

| 层次 | 字段 | 说明 | 影响存库? |
|------|------|------|-----------|
| 协议层 | pointId(IOA)、asduTypeId、category | 决定如何解读字节,必填且必须与设备一致 | — |
| 工程层 | scale、offset | 工程值 = raw × scale + offset(如设备 0~32767 代表 0~110kV);SOE 归档与 Influx/VM 时序**存工程值**,原始值仅界面「原始值」列展示 | ✅ |
| 工程层 | invert | 取反,仅 YX 单点生效(0↔1),设备位语义与现场相反时勾选 | ✅ |
| 展示层 | targetName、unit | 点名与单位,纯标签;unit 不改数值,趋势图例/表头展示 | ❌ |

点表 CSV 模板自带逐列注释(`#` 开头,导入自动忽略),详见 DEPLOY.md §3。

## 4. 协议支持矩阵

| 类别 | 类型 ID | 说明 |
|------|---------|------|
| 遥信 | 1 / 3 | 单点/双点，含 CP56 时标（30/31） |
| 遥测 | 9 / 11 / 13 | 归一化/标度化/短浮点，含 CP24/CP56 时标 |
| 累计量 | 15 | 电度，含 CP56 时标（37） |
| SOE | 2 / 4 | 单点/双点带时标（CP24） |
| 打包事件 | 20 / 21 | 带变位检出的成组遥信（SQ=1） |
| 控制 | 45–51 / 58–64 | 单/双命令、设点（归一化/标度化/短浮点）、步位、SOE 类控制 |
| 参数 | 100 | 总召命令、110 计数量参数、101 计数量召唤、120 文件（解析层） |
| 服务 | — | U 帧启停/测试、S 帧监视确认、I 帧收发、对时（103）、总召（100）、电度召唤（101） |

地址布局参数化：CA 1/2 字节、COT 1/2 字节、IOA 1/2/3 字节（默认 2/2/3，逐站可配，主站收发与从站全链路生效）。

## 5. 高可用能力

| 模式 | 说明 |
|------|------|
| 主备 Active-Standby | 优先级最高者活跃，其余热备；活跃节点故障（超时 6s 可配）→ 次高优先接管；恢复后经稳定期（10s 可配）抢占回切 |
| 负载均衡 Load-Balancing | 按哈希把子站所有权分布到各节点；节点故障 → 存活节点接管其子站；恢复自动再平衡 |
| 仲裁 | 多数派：3 节点 ≥2、2 节点需见证者（witness）；仲裁失败自我隔离（fenced），全部链路停采，防脑裂 |
| 配置同步 | 在线广播（秒级）+ 离线追赶（启动拉取）；存储配置凭据 AES-256-GCM 加密，可关闭同步（节点独立库）；非拥有子站的趋势查询自动代理 |
| 状态聚合 | 任意节点 `/api/status` 返回全站（ownerNode 标注归属） |

## 6. REST API 摘要（全部需鉴权）

| 域 | 方法与路径 |
|----|-----------|
| 认证 | `POST /api/auth/login` `POST /api/auth/logout` `GET /api/auth/me` `POST /api/auth/change-password` |
| 健康 | `GET /api/health` |
| 单位 | `GET /api/tree` `POST /api/groups` `POST /api/groups/{id}/rename|move` `DELETE /api/groups/{id}` |
| 子站 | `POST /api/stations` `POST /api/stations/{id}(|/start|/stop)` `DELETE /api/stations/{id}` `POST /api/stations/enable` |
| 链路 | `GET /api/stations/{sid}/links` `POST /api/links` `POST /api/links/{id}(|/start|/stop)` `DELETE /api/links/{id}` |
| 测点 | `GET /api/stations/{sid}/points` `POST /api/points` `POST /api/points/{id}` `DELETE /api/points/{id}` `POST /api/points/bulk` `GET|POST /api/stations/{sid}/points/csv` `GET /api/points/csv/template` |
| 参数 | `GET /api/stations/{sid}/params` `POST /api/params` |
| 运行 | `GET /api/status` `GET /api/stations/{sid}/detail` `GET /api/stations/{sid}/links/status` `GET /api/stations/{sid}/links/{lid}/logs` `POST /api/stations/{sid}/gi|clock|counter` `POST /api/control` |
| SOE/趋势 | `GET /api/soe` `GET /api/trend` |
| 存储 | `GET|POST /api/influx/config` `GET /api/influx/stats` `POST /api/influx/test` |
| 集群 | `GET /api/cluster/status` `GET|POST /api/cluster/config` `GET /api/cluster/config-dump` `POST /api/cluster/config-sync` |
| 事件流 | `GET /api/ws`（WebSocket，事件：link_state / active_link / data / soe / status_snapshot / lagged / cluster_event） |

鉴权方式：`Authorization: Bearer <令牌>`（机器令牌或登录返回的 sessionToken）；浏览器同源自动带 Cookie；WS 可用 `?token=`。

## 7. 从站模拟器与演示

| 工具 | 用法 | 说明 |
|------|------|------|
| 桌面从站模拟器 | `iec104sim-app`（Tauri） | 图形化配置子站：多 CA、点表、布局、TLS、周期/突发数据 |
| 无头演示从站 | `scada_demo slave [port]` | 默认 2404，CA=1 布局 2/2/3，遥信翻转/遥测爬坡/电度累计 |
| 演示配置种子 | `scada_demo seed [db路径]` | 写入单位/子站/双链路/点表演示配置 |

## 8. 规模上限

| 项 | 上限 | 说明 |
|----|------|------|
| 单次批量加点 | 100,000 | 超限在反序列化层即报错 |
| IOA | 0xFFFFFF（3 字节） | 协议决定 |
| k / w | 16,383 | 协议决定，越界拒绝 |
| SOE 内存缓冲 | 2,000/站 | 溢出丢弃最旧，归档不受影响 |
| 登录尝试 | 5 次/60 秒/(IP+用户) | 超限锁定 |
| 会话 | 7 天滑动 | 登出立即失效 |

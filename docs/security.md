# 安全设计（Threat Model）

> 最后更新 2026-12-15。原则：**已落地的写"已实现"，没落地的明写"缺口/建议"**，不夸大。

## 1. 资产

| 资产 | 说明 | 敏感级别 |
|---|---|---|
| 配置库（SQLite **v14**） | 单位/子站/链路/测点/参数/集群配置，含时序库/MQTT 凭据 | 高 |
| 登录会话 / 机器令牌 | 浏览器会话（7 天滑动）、节点互信与运维脚本令牌 | 高 |
| TLS 证书与私钥 | 104 链路（含双向 mTLS）、OPC UA PKI | 高 |
| 落盘缓冲文件 | `influx_spool` / `mqtt_spool`（**明文**的行协议/JSON 行，含采集值） | 中 |
| 实时数据 / SOE 归档 | 点值、变位事件、时序数据 | 中高 |
| REST / WebSocket API | 50+ REST 路由 + WS 推送 | 中 |
| 采集链路（104/102/Modbus/OPC UA） | 与设备/子站的连接 | 中 |

## 2. 信任边界

```text
RTU/子站/电表/PLC/OPC UA ──(104·102·Modbus·OPC UA)──► scada_gatewayd ◄──(REST/WS·登录)── 浏览器
                                                          │  ▲
                                         (集群心跳/配置同步)│  │(AES-256-GCM)
                                                          ▼  │
                                                     对端网关节点          Tauri 桌面壳(同一服务层)
                                                          │
                                           时序库 InfluxDB / VictoriaMetrics / MQTT broker
```

- 边界 A 协议侧：设备输入（帧/ASDU/寄存器/OPC UA 消息）——不可信；
- 边界 B Web 侧：登录与写操作（配置/遥控/启停）；
- 边界 C 集群侧：节点间心跳与配置同步；
- 边界 D 存储侧：时序库/MQTT 凭据与写入。

## 3. 攻击面

| 面 | 入口 | 暴露 |
|---|---|---|
| 104 从站端口（模拟器） | 监听 TCP/TLS | 帧解析、序号/窗口、SBO、分组召唤 |
| 南向协议客户端 | 104/102/Modbus/OPC UA | 对端返回的畸形帧/异常响应/超大响应 |
| REST/WS | `/api/*` `/api/ws` | 登录、读、配置写、遥控、启停、CSV 导入、离线解析 |
| 配置导入 | CSV 点表 | 批量写入路径 |
| 集群同步 | 对端节点 URL | 配置密文同步（AES-256-GCM） |
| 桌面壳 | Tauri IPC | 路径白名单写入（CSV/配置导出）、原始报文注入 |
| 本地磁盘 | 落盘缓冲目录 | 明文数据文件（见 §6 缺口） |

## 4. 威胁与缓解（已实现）

| 威胁 | 缓解 |
|---|---|
| 未授权访问控制台 | 会话（Argon2id）+ 机器令牌双通道；**两级登录限速**：5 次/60s/(ip,user) 与 30 次/60s/IP；**未知用户名也跑一遍 argon2**（对齐耗时，防用户名枚举）；默认密码未改前拒绝写操作（`SCADA_GATEWAY_REQUIRE_PWD_CHANGE` 默认 1）；CORS 白名单；`?token=` 只允许 `/ws` 与 `/cluster/*` |
| 会话劫持 | 7 天滑动过期、登出即删、改密后旧会话即时失效；WS 每 30s 校验会话；桌面壳跨源用 Bearer 票据 |
| 协议恶意输入（104 从站） | APCI/ASDU 长度与边界校验；k/w ≤16383 越界拒绝；4MB 有界队列；TRUNCATED 帧丢弃；重同步不把用户数据 `E5` 当确认 |
| 协议恶意输入（南向解析） | `parse_hex_string` 按字符校验（非 ASCII 不再 panic）；`decode_cp56time2a`/`to_datetime` 用 `single()` 返回 Option；IOA 越界在 core/命令层/服务层三处拒绝 |
| 遥控发错点 | 同 (CA,IOA,类型) 串行化；IOA 超布局宽度报错不截断；SBO 服务端超时校验（模拟器） |
| 暴力破解 | 两级限速（见上），失败表封顶 4096 |
| 凭据泄露 | 密码脱敏读写；集群配置同步 AES-256-GCM（每次随机 12B nonce；解密失败 fail-closed）；未启用/空令牌直接拒绝同步 |
| 脑裂 | 3 节点严格多数派；2 节点需 witness（缺 witness 会告警）；不合格节点停采（fenced） |
| 资源耗尽 | 批量加点 ≤10 万；SOE 环 2000/站；SOE 归档通道 2 万；时序/MQTT 通道 2 万 + 落盘上限（128MB/64MB，超限丢最旧并计数）；日志 10,000；未匹配 IOA 10,000；WS 128 连接/8MB 消息/1MB 写缓冲；HTTP 体 8MB |
| 阻塞拖垮运行时 | 网关全部同步 SQLite 调用包 `spawn_blocking`；数据拉取不再抢 `conn` 锁 |
| 中间人（104） | 可选 TLS（主站 client 证书；从站单向 native-tls 或**双向 rustls `require_client_cert`**）；主机名默认严格校验 |
| 中间人（OPC UA） | 安全策略可配：`use_tls=true` → Basic256Sha256 + SignAndEncrypt + PKI 目录（强制校验证书、禁用示例密钥/信任未知证书）；默认 `None` 为明文（兼容历史） |
| 静态前端泄露源码/配置 | 静态服务白名单（拒 dotfile 与非前端后缀）；安全响应头（nosniff / X-Frame-Options / Referrer-Policy） |
| 桌面壳任意路径写 | `ensure_path_allowed`（文档/下载/桌面/临时目录；拒绝 `.` 开头组件；两个 App 一致） |

## 5. 敏感信息与密钥管理

- 不入 Git：真实客户/电厂名称、IP、点表、证书/私钥、令牌。
- 部署密钥走环境变量：`SCADA_GATEWAY_TOKEN`（机器令牌）、证书路径、`SCADA_GATEWAY_REQUIRE_PWD_CHANGE`。
- 落盘缓冲目录可用 `SCADA_INFLUX_SPOOL_DIR` / `SCADA_MQTT_SPOOL_DIR` 指到受权限控制的目录。

## 6. 已知缺口 / 建议（未落地）

| 项 | 说明 | 影响 |
|---|---|---|
| **IEC 62351-5（SAv5）应用层安全认证** | 未实现（西门子 SICAM 在高安全模式要求）。链路能建但不回应认证挑战 | 不能接要求 SAv5 的主站 |
| **无 RBAC** | 只有"已认证/未认证"和默认密码门；没有只读/操作员/管理员角色 | 多人使用时无法最小权限 |
| **会话无绝对上限** | 7 天滑动，用一次续一次；票据泄露且持续使用则永不失效（重启进程清空） | 泄露票长期有效 |
| **反向代理下 IP 限速误伤** | 限速按 `ConnectInfo` 真实对端 IP；套 nginx 后全为 127.0.0.1 → 30 次/60s 会锁所有人，日志 IP 也失真 | 反代部署时需在 nginx 层限速 |
| **令牌存 localStorage** | 桌面壳/控制台把会话票据放 localStorage（未发现 XSS 渲染点，Vue 模板默认转义，全仓无 `v-html`） | 若有富文本渲染需求需重评 |
| **落盘缓冲明文** | `influx_spool`/`mqtt_spool` 是明文行协议/JSON | 磁盘被读即可见采集值 |
| **MQTT 无 TLS 配置** | 仅明文 TCP 1883（未提供 broker TLS/客户端证书字段） | 跨网络发 MQTT 需走内网/隧道 |
| **`cargo audit` 未接 CI** | 依赖漏洞检查靠人工 | — |
| **无遥控/启停审计日志** | SOE 有来源链路，但"谁下的命令"仅在通信日志/HTTP 日志 | 合规场景不足 |
| **限流/操作日志** | 登录失败与鉴权失败有 `log::info`，未做告警聚合 | — |

## 7. 安全相关测试（自动）

- 鉴权：登录限速（两级）、未知用户耗时对齐、会话生命周期、改密流程与复杂度、失败表封顶。
- 默认密码严格模式；CORS/静态守卫（手工 + 路由测试）。
- 协议：布局互操作、码流解析、非 ASCII hex 拒绝、IOA 越界拒绝、command_deactivation、分组召唤、同键遥控串行。
- 集群：空令牌拒绝、密文同步、多数派矩阵。
- TLS：`tls_reconnect` / `tls_version_negotiation` / `tls_send_latency` / `tls_e2e`（含 **mTLS：有无客户端证书两条路径**）。

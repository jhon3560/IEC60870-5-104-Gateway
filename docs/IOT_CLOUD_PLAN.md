# 端侧物联网网关 · 云端平台（Cloud Server）规划

> 分支：`feature/iot-edge-gateway` · 2026-12-15
> 与 [IOT_EDGE_PLAN.md](IOT_EDGE_PLAN.md) 配套：设备侧负责"采/透传/监听 + 断网缓存 + 安全"，
> **云端负责"账号与设备归属、设备管理、远程控制/维护、OTA、授权签发、数据/告警/报表、开放集成"**。
> 没有云端，端侧只是一台孤立的盒子；有了云端，用户登录账号就能看到并控制自己的设备。

## 1. 要解决的问题

用户的一句话需求：**"云端有个服务器，设备能注册到我的账号，我登录后就能看到并控制自己的设备。"**

拆成平台必须提供的 6 件事：
1. **账号与组织**：注册/登录、多用户、角色、租户隔离（个人/企业/渠道）；
2. **设备接入与归属**：设备出厂带身份（SN/一机一密/证书）→ 上电自动注册到平台 → 用户**认领绑定**到自己账号（扫码/SN/注册码）→ 之后该设备的数据和控制只对归属账号可见可用；
3. **设备管理**：列表/分组/标签/在线状态/信号/固件版本/电量或磁盘、**设备影子**（desired/reported）、配置版本；
4. **远程控制**：下发写点（104/Modbus 写）、远程重启/重连/恢复出厂、远程配置、远程诊断、远程 Web/CLI（受 §设备侧安全机制约束）；
5. **数据与告警**：遥测入库（时序库）、实时值/历史曲线/报表/导出、告警规则与通知（微信/短信/邮件/Webhook）；
6. **商业闭环**：试用/授权（License）签发与到期管理、点数/设备配额、在线激活（与设备侧 §5.16 对接）。

## 2. 部署形态

| 形态 | 说明 | 何时用 |
|---|---|---|
| **SaaS 多租户**（默认） | 一个云服务承载多个客户；`tenant_id` 隔离；子域名/路径区隔 | 中小客户、快速上线 |
| **私有化单机** | 一个客户独占一套（docker-compose：cloudd + MQTT broker + 时序库 + 前端） | 政企/有合规要求客户 |
| 独立部署组件 | 云端只跑"管理面"（账号/设备/命令/OTA/授权），数据面用客户已有平台（EMQX/ThingsBoard/阿里云）| 已有 IoT 平台的客户 |

**组件（最小可用）**：
```
浏览器/小程序 ──HTTPS──► 云前端 (Vue3)
                            │
                     ┌──────▼──────────────┐
                     │  scada-cloudd       │  账号/租户/设备台账/影子/命令任务/
                     │  (Rust axum)        │  诊断任务/OTA/授权签发/告警/审计
                     └───┬──────────┬──────┘
                MQTT/TLS │          │ HTTP/TLS
              (EMQX/Mosquitto/rumqttd)  │
                         │          │
                   端侧设备(4G)   时序库(InfluxDB/VM)  + 关系库(Postgres/SQLite)
```

- **传输选择**：设备用 **MQTT over TLS（8883，双向认证）** 为主（4G 下长连接+省流量+服务端可主动下发），
  **HTTPS** 作为备用/拉取通道（拉配置、上传诊断包、下载固件）。
- **MQTT broker**：直接用 EMQX / Mosquitto，平台只做"订阅/发布 + 鉴权插件对接"（不自己写 broker）；
  私有化单机可用 `rumqttd`（纯 Rust，可嵌进 cloudd 进程）。
- **关系库**：Postgres（SaaS）/ SQLite（单机私有化，与现有 `scada_db` 同思路）；**时序库**：复用现有
  InfluxDB 1.x / VictoriaMetrics 双后端（`StorageBackend` trait）。

## 3. 账号 / 租户 / 权限模型

| 概念 | 说明 |
|---|---|
| 用户 User | 手机号/邮箱 + 密码（Argon2id）+ 可选 2FA；找回密码；登录限速；会话 JWT（短效 + 刷新） |
| 租户 Tenant（组织） | 个人账号首次注册自动建一个"个人租户"；企业可建组织并邀请成员；**所有业务数据都带 tenant_id**，查询强制带租户过滤 |
| 成员 Membership | 角色：`owner`（可转让/删除组织/付费/授权）/ `admin`（设备与成员管理）/ `operator`（下发控制/配置/OTA）/ `viewer`（只读）；可加"设备组级"细粒度权限（可选） |
| 渠道 Channel（可选） | 经销商可管理其下客户（子租户），设备所有权归属可控、分成/授权可统计 |
| 设备归属 | `device.tenant_id`（NULL = 未认领/出厂池）；认领 → 绑定到租户；支持**转移**（经双方确认）、**解绑**、**报废** |
| 审计 | 登录、邀请、绑定/解绑、配置下发、控制命令、OTA、授权变更、成员与角色变更全部记录（不可删，按租户隔离，可导出） |

## 4. 设备接入、注册与认领（核心流程）

### 4.1 设备身份（出厂）
- 每台设备出厂有：`SN`（唯一）、`product/model`、**一机一密 `device_secret`**（或 X.509 设备证书，见端侧 §5.15）、
  **硬件指纹**、以及印在机身/包装上的**二维码**（内容 = `SN + 注册码` 或一个认领链接/短码）；
- 出厂台账（产线工具导出 CSV）导入平台：`SN, model, secret 哈希, 证书指纹, hw_fp, 固件版本`。
  平台只存 `secret` 的哈希（服务端不需要原文；认证用 HMAC 复算，或直接存哈希校验）——
  注：**MQTT 一机一密需要服务端拿到可复算的 secret 或其哈希**（HMAC 验证只需 secret，故平台需存加密的 secret 或
  用"平台存哈希 + 设备用 HMAC(secret, ts) 以便平台用哈希？"不可行 → 结论：**优先 X.509 证书**（平台只需 CA 公钥，不存设备私钥）；
  次选一机一密 —— 平台存 secret（加密存于 KMS/数据库密文），或设备上送 `HMAC(secret, challenge)` 由平台用 secret 复算）。

### 4.2 设备上电注册（未认领状态）
1. 设备出厂预置平台地址（`mqtts://xxx:8883` / `https://xxx`）与身份；
2. 首次上网 → 用设备证书/一机一密 认证 → 平台校验证书链/签名、查台账（未登记直接拒）；
3. 平台登记/更新设备状态（`claimed=false`，出现在"待认领/未绑定"池）；设备开始上报心跳（含 SN、ICCID、IMEI、信号、固件版本、点数）；
4. **零接触**：如果是预注册给某租户（产线/订单已绑定）→ 直接归属该租户并套用该租户模板配置（ZTP）。

### 4.3 用户认领绑定
| 方式 | 流程 |
|---|---|
| **扫码**（推荐） | 云控制台/微信小程序扫机身二维码 → 显示 SN/型号 → 用户确认 → 绑定到自己租户 → 平台下发配置/启用 |
| **SN + 注册码** | 用户输入 SN + 设备标签上的注册码（8 位）→ 绑定 |
| **自动发现** | 设备在用户手机/局域网同网段（可选）或设备上送"绑定码"在设备本地网页显示，用户输入绑定码认领 |
| **批量导入** | 企业管理员 Excel 导入 `SN`（+注册码）批量认领到组织 |
| **API 预注册** | 客户系统调开放 API 预注册 SN + 指定租户，设备上线自动归属 |

- 绑定后：设备数据进入该租户、控制命令仅该租户可见可发；**未认领设备不能被控制**（只出现在待认领池）；
- 安全：认领需**已登录** + 注册码/二维码（防 SN 猜解抢绑）；争议设备可由平台管理员按出厂台账仲裁；**防抢绑**：SN 首次认领后锁定，转移需双确认。

### 4.4 设备上下线
- MQTT LWT（遗嘱）标记离线 + 心跳超时（如 3× 心跳周期）判离线；平台记录 `last_seen`；
- **在线状态同步**（对标行标 7.4.6）：对"显示在线"的设备可下发查询消息确认，防假在线/僵尸在线。

## 5. 平台功能（云控制台）

### 5.1 页面（云侧 10 页）
| 页 | 内容 |
|---|---|
| **登录/注册** | 手机号/邮箱注册、登录、找回密码、2FA（可选）、邀请注册 |
| **总览** | 租户设备总览：在线/离线/告警数、最近 7 天上线曲线（可选）、固件版本分布、信号分布、待认领设备数、授权到期提醒 |
| **设备列表** | 分组/标签/搜索/筛选（型号/固件/在线/信号/租户）；表格列：SN、名称、型号、固件、配置版本、在线、最后上报、信号 RSSI/RSRP、ICCID/IMEI、标签、操作（详情/重启/配置/诊断/解绑）；批量操作（批量配置/批量 OTA/批量分组/批量导出）|
| **设备详情** | ① 概览（状态/信号/流量/存储/上次重启原因/固件/配置版本）② **实时值 + 控制**（按点表显示值/质量/时间；写点按钮 → 值/确认 → 下发，审计）③ **设备影子**（desired vs reported 差异，可编辑下发）④ 配置（模板/版本/下发历史/回滚）⑤ 诊断（发起 ping/抓包/自检/拉诊断包/拉日志，看结果）⑥ 远程维护（远程 Web 链接/远程 CLI 会话、会话记录）⑦ OTA（单台升级/回滚）⑧ 事件与审计 |
| **远程控制/命令** | 选中设备下发：写点、重启、重连、恢复出厂（二次确认）、同步时间、拉日志、诊断；**命令队列/历史/结果/操作者**；权限（operator+）与审计；批量任务进度 |
| **配置与模板** | **设备模板**（设备类型 → 变量/点表/上报规则）集中维护；按模板实例化设备；配置版本、下发任务、回执、失败重试/回滚；导入导出（Excel/CSV/JSON） |
| **OTA 升级** | 固件包上传（版本/型号/校验/SHA256/签名）、**升级任务**（按标签/分组/型号/IMEI 段筛选 → 灰度分批 → 进度/成功/失败/重试/回滚）、定时/周期任务、离线包下载 |
| **告警** | 告警规则（离线/信号弱/流量超额/点数超限/温度/自定义阈值/设备端上报事件）、告警记录（实时/历史/确认）、**通知渠道**（邮件/短信/微信/Webhook）、告警统计 |
| **数据分析** | 遥测查询（设备+点+时间范围）、曲线（复用趋势查询）、报表（日报/月报，导出 CSV/Excel）、设备在线率/流量/信号分析 |
| **账号与授权** | 租户信息、成员与角色、邀请、设备转移、**授权/License**（签发/查看/续期/到期提醒/配额：设备数、点数）、订单（可选）、开放 API 密钥、审计日志、系统设置（平台地址、通知、品牌/白标可选） |

> 移动端（可选，P1）：**微信小程序 / H5** —— 扫码认领设备、看设备列表/状态、看实时值、收告警通知、简单控制（重启/下发写点）。
> 这与市面 4G 网关（有人云扫码、InHand DeviceLive APP）一致。

### 5.2 设备影子（Desired / Reported）
- 平台存 `desired`（用户/管理员期望配置：点表、上报周期、北向、阈值等）与 `reported`（设备上报的实际配置版本 + 摘要）；
- 差异展示 + "下发"按钮 → 走配置下发通道（签名 + 回执 + 失败回滚）；
- 设备影子也用于"离线期间改配置"：设备上线后先对齐 desired。

### 5.3 控制链路（用户 → 云端 → 设备 → 回执）
1. 用户在设备详情/控制页点"写点 123" → 云控制台校验权限（operator+）→ 生成命令 `{cmd_id, device_id, operator, action:"write_point", params:{ioa, value}, ts, nonce, ttl}`；
2. **平台私钥 ed25519 签名** → 通过 MQTT 下行 topic（或设备拉取）下发；
3. 设备按 §5.17 校验（签名/时间窗/nonce/TTL/白名单/参数 schema/权限开关）→ 执行（104/Modbus 写）→ 回执 `{cmd_id, result}`（含读回校验值）；
4. 平台记录命令状态（pending→sent→acked/failed/timeout）、操作者、耗时、结果；超时自动标 failed；
5. **安全约束**（与端侧配合）：写点需设备侧开"允许远程写"（默认关）；白名单点 + 取值范围 + 确认；全过程审计；
   **默认远端只读**，写控制显式开启（对标 ThingsGateway DTU "首次联调只验证读取"）。

### 5.4 配置下发
- 配置以 JSON 文档（与端侧 `scada_db` 的配置模型对应：南向设备/组/点位、北向、透传/监听通道、规则等）；
- 平台生成 `config_version`（单调）+ 摘要 + ed25519 签名 → 下发（MQTT `down/config` 或设备 HTTPS 拉取）；
- 设备校验 → 原子替换 → 回执 `applied/failed+reason` → 平台记录；失败自动回滚上一版（设备侧）；
- 支持"配置模板 + 参数化"（同一模板实例化多设备，只替换设备地址等少量字段）、批量下发（按标签/分组/型号）、灰度（先 N 台）。

### 5.5 诊断任务
- 平台发起：`ping`/`traceroute`/`dns`/`tcp`/`self_test`/`bundle`（诊断包）/`capture`（抓包，限时 60s）；
- 设备执行 → 结果/文件上传（对象存储或直接 HTTP 上传）→ 平台展示/下载（保留策略如 7 天）；**全审计**；
- 诊断需平台角色 `operator+` 且设备侧"允许远程诊断"开启；抓包/诊断包默认脱敏。

### 5.6 OTA 升级任务
- 固件包：上传（版本、适用型号、大小、SHA256、**ed25519 签名**、发布说明）→ 审核发布；
- 任务：目标筛选（标签/分组/型号/固件版本区间/指定设备列表）→ **灰度批次**（5% → 20% → 100%，每批观察窗口）→ 时间窗口（夜间）→ 并发限制（如 20 台/批 + 间隔）；
- 状态：`pending → downloading → verifying → installing → rebooting → success/failed/rolled_back`；失败重试、"强制离线后重试"（设备上线后继续）；
- 防回滚：设备侧拒绝低版本；平台展示每家设备的当前版本/历史。

### 5.7 授权（License）签发（对接端侧 §5.16）
- 平台按租户/设备/订单签发 License：`{license_id, tenant_id, device_sn, device_fp, features[], limits{tags, links, channels}, issued_at, expire_at, grace_days}` + ed25519 签名；
- 下发：设备在线 → 通过 `down/config` 下发或设备 HTTPS 拉取；离线 → 用户下载 License 文件本地导入/出厂预置；
- **配额**：租户设备数、每设备点位数、功能模块；到期前 30/7/1 天站内信/邮件/短信告警；到期宽限→降级；
- 试用：租户注册即试用（如 30 天 / 3 台设备 / 500 点），到期转付费或降级社区限额；
- 产线预授权：订单/产线批量生成 License（绑定设备 SN/指纹），随货发或首次上电自动认领。

### 5.8 开放集成
- **REST API**（OpenAPI 文档，租户级 API Key/Token + 权限范围）：设备列表、实时值、历史查询、下发命令、配置下发、任务状态、告警订阅；
- **Webhook**：告警/设备上下线/命令回执/OTA 结果推送到客户系统（带签名 + 重试）；
- **MQTT 订阅**（可选）：按租户/设备订阅遥测与事件（客户自建平台集成）；
- 可选对接第三方平台（ThingsBoard/阿里云/华为云）做镜像转发（P2）。

## 6. 与端侧的接口约定（建议稿）

### 6.1 MQTT（TLS 8883，双向认证）
| 方向 | Topic | 载荷（JSON） |
|---|---|---|
| 设备→云 | `dev/{product}/{dev_id}/up/state`（retained + LWT） | `{online, fw, cfg_ver, sn, model, iccid, imei, rssi, rsrp, uptime, links:[...], cache:{n,bytes}, time_synced}` |
| 设备→云 | `.../up/data` | `{ts, points:[{id, v, q, t}], batch:true}`（变化上报 + 心跳全量） |
| 设备→云 | `.../up/event` | `{type:"alarm"|"log"|"info", ...}` |
| 设备→云 | `.../up/reply/{cmd_id}` | `{cmd_id, ok, result, err}` |
| 设备→云 | `.../up/diag/{job_id}` | `{ok, report|bundle_url}` |
| 云→设备 | `dev/{product}/{dev_id}/down/cmd` | `{cmd_id, operator, nonce, ts, ttl, action, params, sig}` |
| 云→设备 | `.../down/config` | `{cfg_ver, sha256, sig, url? | inline}` |
| 云→设备 | `.../down/ota` | `{job_id, ver, sha256, sig, url, size}` |
| 云→设备 | `.../down/diag` | `{job_id, action, params(白名单)}` |

- `dev_id` = SN（或平台分配的 device_id）；`sig` = ed25519(平台私钥) 对规范化 JSON 的签名；
- 设备认证：`client_id = dev_id`，**TLS 客户端证书（推荐）** 或 `username=dev_id, password=HMAC(secret, ts)`；
- 未认领设备也能连上（用于上报 SN/等待认领），但**只允许上行 state**，拒绝接收任何 `down/*` 指令。

### 6.2 HTTPS 备用
- `POST /api/dev/register`（SN + 身份 → 返回 device_id/租户）；
- `GET  /api/dev/config?ver=`（拉最新配置）；
- `POST /api/dev/heartbeat`、`POST /api/dev/telemetry`、`POST /api/dev/reply`；
- `GET  /api/dev/cmd?wait=25`（长轮询取命令，无 MQTT 时用）、`POST /api/dev/diag/upload`（诊断包/抓包上传）；
- `GET  /api/dev/ota?ver=`（固件下载，带 Range 支持）。

### 6.3 控制台 API（浏览器）
- 标准 REST：`/api/v1/auth/*`、`/api/v1/tenant/*`、`/api/v1/devices/*`、`/api/v1/templates/*`、`/api/v1/commands/*`、`/api/v1/tasks/*`、`/api/v1/ota/*`、`/api/v1/alarms/*`、`/api/v1/telemetry/*`、`/api/v1/licenses/*`、`/api/v1/audit/*`、`/api/v1/openapi`；
- 鉴权：JWT（短效 access + refresh），租户从 token 解析，**SQL 强制 `where tenant_id = ?`**；
- 写接口 CSRF（Cookie 模式）/ token；速率限制；审计。

## 7. 数据模型（关系库草案）

```
tenants(id, name, type(personal|org|channel), parent_id, created_at, plan)
users(id, phone, email, password_hash, 2fa_secret, status, created_at)
memberships(tenant_id, user_id, role(owner|admin|operator|viewer))
invitations(id, tenant_id, email/phone, role, token, expires_at)
devices(id, sn UNIQUE, product, model, hw_fp, secret_enc/证书指纹, tenant_id NULL,
        name, group_id, tags[], claimed_at, claimed_by, fw_ver, cfg_ver,
        last_seen, status(online|offline|unclaimed), license_id, created_at)
device_shadow(device_id, desired_json, reported_json, updated_at)
device_templates(id, tenant_id, name, model, config_template_json)
config_versions(id, device_id/tenant_id, ver, sha256, sig, created_at, created_by)
commands(id, device_id, action, params_json, state, operator_id, created_at, sent_at, acked_at, result_json)
tasks(id, type(ota|config|diag|cmd_batch), filter_json, payload_json, state, progress_json, created_by, created_at)
ota_packages(id, version, model, size, sha256, sig, url, notes, created_at, created_by)
licenses(id, license_id, tenant_id, device_sn, device_fp, features[], limits_json, issued_at, expire_at, sig)
alarms(id, tenant_id, device_id, rule_id, level, message, ts, acked_by, acked_at)
alarm_rules(id, tenant_id, name, expr, level, enabled)
notification_channels(id, tenant_id, type(email|sms|wechat|webhook), config_json)
telemetry → 时序库（Influx/VM），tags: tenant_id, device_id, product, point_id
audit_logs(id, tenant_id, actor, action, target, params_digest, result, ts)
api_keys(id, tenant_id, key_hash, scopes, expires_at, created_at)
```

## 8. 安全（云端）

- 租户隔离：所有查询强制 `tenant_id`；跨租户访问返回 404（不泄露存在性）；导出/API 同样带租户；
- 账号：Argon2id、登录限速（同 IP/账号）、会话短效 JWT + 刷新令牌、支持 2FA（可选）、找回密码需验证码；
- 设备身份：X.509 证书链校验 / 一机一密 HMAC；**平台私钥签命令的 ed25519 私钥放 KMS/HSM/离线**（至少加密存储 + 权限隔离）；证书吊销列表；
- 命令安全：用户权限（operator+）→ 平台签名 → 设备校验；高危命令二次确认（前端 + 后端确认 token）；全量审计；
- 防滥用：每租户/设备命令限速；抓包/诊断包大小与保留期限制；OTA 灰度与并发上限；上传包验签；
- 数据保护：数据库/备份加密（可选）；日志脱敏（不落密码/密钥/完整 token）；上传的诊断包访问用带签名的临时 URL；
- 审计不可删：app 层只追加，按租户可查/导出；
- 平台侧部署：TLS 终止（反代）+ HSTS；管理端口不公网暴露；定期备份（DB + 时序库）；
- 合规：等保 2.0（身份鉴别/访问控制/安全审计/入侵防范/数据完整性保密性）；可选对接客户 SSO（OIDC）。

## 9. 与现有代码的复用

| 现有 | 云端用途 |
|---|---|
| `scada_auth.rs`（Argon2/会话/限速/耗时对齐/默认密码门） | 云账号认证基础（改成多租户 + JWT） |
| `scada_gatewayd.rs`（axum 路由/中间件/WS/静态托管/安全头） | 云控制台后端骨架 |
| `scada_db.rs`（SQLite 迁移/CRUD/配置导出） | 私有化单机版关系库；SaaS 换 Postgres（sqlx） |
| `scada_service.rs`（趋势查询/注入防护/CSV 导入） | 遥测查询/报表/点表导入复用 |
| `scada_influx.rs` + `StorageBackend`（Influx/VM） | 云端时序存储（双后端） |
| `scada_mqtt.rs`（rumqttc） | 云端 MQTT 接入客户端（订阅 up/*、发布 down/*） |
| `license.rs`（端侧 §5.16） | 平台签发同一格式 License（公私钥分离） |
| `master-frontend`（Vue3 组件/样式/图表） | 云控制台前端复用组件 |
| `scada_cluster.rs`（AES-GCM 工具/HTTP 客户端） | 平台间/备份工具可参考（云端多节点集群先不做） |

**建议新建 crate**：`crates/scada-cloudd/`（bin `scada-cloudd`：axum API + MQTT 接入 + 任务执行器 + 静态前端）+
`cloud-frontend/`（Vue3 云控制台）；与现有 `iec104master-app` 共用 `scada_influx` / `scada_auth` / `StorageBackend`（抽到 `scada-common`）。

## 10. 里程碑（云侧，与端侧并行/交替）

| 阶段 | 目标 | 验收 |
|---|---|---|
| **MC0 骨架 + 账号** (1-2 周) | `scada-cloudd`（axum + SQLite/Postgres + JWT）；注册/登录/租户/成员/角色；云前端登录 + 总览骨架；设备台账 CRUD + 导入 | 注册→建组织→邀请成员→角色权限生效；跨租户访问被拒（404） |
| **MC1 设备接入与认领** (2-3 周) | MQTT/TLS 接入（broker 用 EMQX/Mosquitto/rumqttd）；设备身份校验（证书/一机一密）；`up/state` `up/data` `up/event`；**待认领池 + 扫码/SN+注册码认领 + 批量导入**；上下线/影子状态 | 设备上线可在待认领池看到；扫码认领成功归属租户；未认领设备不能收下行命令；离线检测正确 |
| **MC2 远程控制与配置** (2-3 周) | 命令下发（写点/重启/重连/恢复出厂/同步时间）+ ed25519 签名 + 回执 + 状态机 + 审计；配置下发（版本+回执+回滚）；设备影子 desired/reported；操作权限（operator+）与二次确认 | 页面写点 → 设备执行 → 回执与读回值可见；无权限/未开远程写被拒；配置下发失败自动回滚 |
| **MC3 诊断与 OTA** (2-3 周) | 诊断任务（ping/自检/诊断包/抓包）发起→回执→结果展示/下载；OTA 包上传（验签）、任务（灰度/分批/窗口）、进度/失败重试/回滚 | 诊断包从云端一键拉取；OTA 灰度 5%→20%→100%，失败自动回滚并可见 |
| **MC4 数据/告警/报表** (2-3 周) | 遥测入时序库；设备实时值/历史曲线/报表/导出；告警规则与记录；通知（邮件/Webhook，微信/短信接第三方）；资产/在线/流量/信号统计 | 设备数据实时可见、按时间查历史；离线/信号弱/阈值告警触发并可通知 |
| **MC5 授权与开放接口** (1-2 周) | License 签发/配额/到期提醒/在线激活接口；REST API + API Key + Webhook；微信小程序/H5（可选） | 新租户注册得试用；签发 License 下发到设备生效；API 可拉取设备/实时值/下发命令；告警 Webhook 必达+重试 |
| **MC6 部署与加固** (1-2 周) | docker-compose（cloudd+broker+时序库+前端）；SaaS 多租户压测；备份恢复；安全基线（见 §8） | 一键部署；租户隔离测试；备份可恢复；审计不可删可导出 |

**验收口径（端云联调）**：设备出厂预置 → 上电见"待认领" → 扫码绑定到用户账号 → 看实时值 → 改配置下发生效 →
发写点收到回执 → 云端点"诊断包"下载 → 云端发起 OTA 升级成功（失败回滚）→ 授权到期降级 → 全程有审计。

## 11. 优先级与取舍

| 优先级 | 能力 |
|---|---|
| **P0** | 账号/租户/角色、设备台账与**认领绑定**、MQTT/TLS 接入 + 心跳/状态/遥测、**命令下发（带签名+回执+审计）**、配置下发（版本+回执+回滚）、设备影子、基础告警（离线） |
| **P1** | 模板与批量配置、OTA 任务与灰度、诊断任务与诊断包、历史查询/曲线/报表、告警通知（邮件/Webhook/微信）、License 签发与配额、开放 API + Webhook、扫码认领 + 小程序/H5 |
| **P2** | 渠道/分销多级租户、白标/子域名定制、SSO(OIDC)、多地域/集群、对接第三方平台（ThingsBoard/阿里/华为）、数据分析看板/规则联动 |

| 取舍 | 说明 |
|---|---|
| 不自研 MQTT broker | 用 EMQX/Mosquitto/rumqttd；平台只做接入与业务 |
| 不自研时序库 | 复用 InfluxDB/VM 双后端 |
| 云端先单机多租户 | 不先做分布式/HA 集群；DB 用 Postgres 保证后续可扩；备份恢复优先 |
| 控制默认只读 | 远程写点默认关，需设备侧开启 + 平台 operator 权限 + 二次确认 + 审计（对标行业做法） |
| 账号体系从简 | 手机号/邮箱 + 密码 + 可选 2FA；不做复杂 SSO（P2） |
| License 与端侧同格式 | 平台签发、端侧校验，公私钥分离；社区版无 License 按免费限额跑 |

## 12. 下一步（建议顺序）

1. **MC0**：`scada-cloudd` 骨架 + 账号/租户/角色 + 云前端登录/总览；
2. **MC1**：MQTT/TLS 接入 + 设备台账/认领（扫码/SN+注册码）+ 心跳在线；
3. **MC2**：命令签名下发 + 回执 + 配置下发/影子（与端侧 M2.5 对齐联调）；
4. **MC3/MC4**：诊断任务、OTA 任务、遥测/告警/报表；
5. **MC5/MC6**：License 签发/开放 API、docker-compose 部署与安全加固。

> 端侧（IOT_EDGE_PLAN）与云侧（本文件）的接口以 §6 为准；两边里程碑可并行，但 **MC1/MC2 需与端侧 M1/M2.5 对齐联调**。

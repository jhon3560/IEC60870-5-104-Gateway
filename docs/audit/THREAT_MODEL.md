# SCADA 威胁模型（THREAT_MODEL）

> **新方向（2026-12-17）**：光伏四可装置（4G 网关/DTU）v1.0 核心/DTU 软件基线已落地（crates/pv-gateway）；新增威胁草案 T-PV-01..10 见 [PV_FOUR_OBSERVABLE_ARCHITECTURE.md](../PV_FOUR_OBSERVABLE_ARCHITECTURE.md) §5；**v1.0 尚未纳入本威胁模型/审计/认证**，上线前须合入并复评。
> 版本：2026-12-17（v1，基于 2026-12 全盘复审计与 AUDIT_STATUS/ACCEPTED_RISKS 建立）。范围：/home/wjl/scada（IEC104 主/从、IEC102/FT1.2、Modbus、OPC UA、北向 Influx/MQTT/REST/WS、网关运行时/鉴权/集群/更新、Tauri 桌面端与前端、构建/发布）。配套：docs/audit/AUDIT_STATUS.md、docs/audit/ACCEPTED_RISKS.md、docs/KNOWN_LIMITATIONS.md、docs/security.md。
> 方法：资产/信任边界/攻击者能力 → 滥用用例 → 现有控制与残余 → 映射到 finding/接受风险；参考 STRIDE、MITRE ATT&CK（ICS/Enterprise）、IEC 62443（分区/管道/SL 理念）、OWASP ASVS、NIST 800-30。**非正式认证/未做外部渗透**；结论用于指导审计与发布门禁。
> Owner：架构/安全/研发；复审：每季度、重大新面（协议/更新/集群/OS/云）或事故后；所有残余链接到 ACCEPTED_RISKS，不在本文件重复接受。

## 1. 资产与安全目标

| 资产 | 目标（C/I/A/Safety） | 说明 |
|---|---|---|
| 现场遥测/遥信/累计量/事件（IEC104/IEC102/Modbus/OPC UA） | 完整性、可用性、真实性 | 错误数据可误导值班/控制；采集时间不可信需标记 |
| 遥控/遥调/对时/总召等控制与命令 | **完整性、真实性（最高）** | 未授权/错点/错 CA/重放控制影响现场安全 |
| 站点/链路/点表/协议参数配置、DB（SQLite） | 完整性、可用性、可恢复 | 错配置可导致错点遥控/断链；迁移/备份需可靠 |
| 账号/会话/CSRF/限速/审计日志 | 机密性、完整性 | 防爆破/劫持/越权/抵赖；日志不得含密码/令牌/点值 |
| TLS 证书/私钥/PKI、更新签名公钥 | 机密性、完整性 | 防 MITM/伪基站/恶意更新；密钥仅本地最小权限 |
| 北向数据（Influx/MQTT/REST/WS） | 完整性、可用性、机密性 | 越序/丢失/泄露影响上层；MQTT/Influx 凭据保护 |
| 集群配置/更新包/发布产物 | 完整性、真实性、可追溯 | 多节点配置不一致/恶意包影响全部站点 |
| 桌面端/前端与 Tauri 能力（文件/命令/导入） | 完整性、机密性 | 本地 UI 被 XSS/恶意导入/错误命令利用 |
| 构建/依赖/CI/发布链 | 完整性与供应链可信 | 依赖漏洞/被投毒的 action/npm 包/发布机 |
| 网关/桌面可用性 | 可用性 | 半开连接、慢握手、队列溢出、DoS 可拖垮采集/控制 |

## 2. 信任边界与攻击面（IEC 62443 分区理念，目标参考 SL1–SL2，未认证）

| 边界 | 组件/穿越点 | 攻击者能力假设 | 主要攻击面 |
|---|---|---|---|
| B1 现场总线/网络 | 串口 RS-485、Modbus TCP/UDP、IEC104 主/从 TCP、OPC UA TCP、外部从站/主站 | 可控制恶意/非标对端、重放/畸形帧、慢响应/半开、错误 CA/IOA/序号 | 帧解析/状态机/流控/超时/字节序/写回显/缓冲区/连接耗尽 |
| B2 本地桌面/Tauri | 操作员→Tauri 命令/文件系统/DB/导入/更新/本地 Web | 本地低权限用户/恶意文件/被诱导点击 | 命令注册与权限、路径白名单、导入解析、更新包、opener/CSP |
| B3 Web/API/WS | 浏览器/脚本→gatewayd HTTP/WS（经反代或本机） | 未认证/低权限用户/恶意网页（CSRF/XSS）/爆破 | 登录限速、Argon2、会话、CSRF、XFF、输入校验、SQLi、CSP/头、WS 鉴权 |
| B4 北向 | 网关→InfluxDB/MQTT Broker/REST 客户端 | 恶意/不可靠存储/中间人/凭据泄露 | 顺序/丢失/重试/落盘缓冲/凭据与 TLS/URL/重定向 |
| B5 集群/更新 | 节点间同步/更新服务器/更新包 | 恶意/被攻陷节点、伪造更新、网络中断 | 配置 revision 竞态、更新验签/解压、单飞、集群认证/TLS |
| B6 本地文件/DB/备份 | config/DB/WAL/日志/导出/备份/临时目录 | 本地写权限/恶意 DB 或配置/磁盘满 | 迁移、SQLite/WAL、导入校验、临时文件、权限、恢复 |
| B7 构建/供应链/运维 | Cargo/npm/GitHub Actions/发布机/第三方插件 | 供应链投毒、过期依赖、CI 权限滥用 | lockfile、advisories、action pin、构建机/签名密钥、SBOM |

## 3. 滥用用例与威胁清单（T-01..T-14）

| ID | 边界/资产 | 滥用/攻击场景 | STRIDE / ATT&CK / 62443 | 现有控制与证据 | 残余/状态 |
|---|---|---|---|---|---|
| T-01 | B1 协议解析 | 恶意/非标从站或主站发送畸形、截断、超长、错序号、错 CA/IOA/类型、慢响应、半开连接，导致错数据/错遥控/进程崩溃/链路挂起 | Tampering/DoS；T0800/T0813；62443 DoS/完整性 | IEC104-01..09、IEC102-1..4、FT12-1..3、MB-1..5、UA-1/2；fuzz 4 万+5000 畸形 ASDU；lib60870/c104/asyncua/pymodbus 互通；audit_fuzz_*/audit_probe_* | 已修主项；非标边界/功能缺口 Accepted（R07/R11）；真机现场 R10 |
| T-02 | B1/B2/B3 控制指令 | 未授权/越权遥控、错点（IOA 截断/错 CA 串扰）、过期/重放/绕过 STARTDT 执行、广播/多 CA 混淆 | Spoofing/Tampering/Elevation；T0855/T0831 | IEC104-02/03/06、MB-3/5、IOA 越界拒绝、CA 四元组匹配、STARTDT/STOPDT 门控、控制键串行；regression/参考互通 | 控制路径已加固；无 RBAC/细粒度遥控审计/SAv5（R11）；现场权限流程 R10 |
| T-03 | B3 认证/会话 | 密码爆破、限速绕过（XFF 最左/伪造）、Argon2 CPU/线程耗尽、默认密码/会话固定/CSRF、停用/改密并发 | Spoofing/Elevation/DoS；T1110/T1078 | C1（锁内预占+Argon2 闸门）、S1/S2、CSRF、Cookie、首改密；回归/并发探针 | C1 Resolved；反向代理 XFF/会话绝对上限/RBAC 为 Accepted（R11）；CSP/令牌存储见 T-04/R09 |
| T-04 | B3 Web/API | 恶意 JSON/深度、XSS、SQLi、路径/命令注入、配额耗尽、错误头/CORS | Tampering/Info/DoS；T1190/T1059 | parse_hex 非 ASCII panic 修复、serde_json 1.0.157、SQLite 参数化、路径白名单、CSRF、安全头；回归/探针 | 输入/依赖主项已修；CSP object-src/base-uri、opener 范围、npm dev 链为 Accepted（R09/R08）；无 DAST/浏览器 E2E（R10） |
| T-05 | B2 桌面/Tauri | 未注册/滥用 Tauri 命令（原始报文、文件读写、opener）、恶意配置/导入、XSS→命令、本地令牌泄露 | Elevation/Tampering/Info；T1059/T1204 | CG-01/02/05、命令注册静态测试、path_is_allowed、无 v-html、Tauri 权限/CSP；审计 | 原生命令已收敛；CSP/opener/identifier/localStorage 为 Accepted（R09）；死代码清理 R12 |
| T-06 | B6 本地文件/DB | 篡改配置/DB/WAL/更新包、恶意 SQLite、迁移失败、备份不可恢复、磁盘满写错 | Tampering/DoS；T1565/T1562 | 配置校验（协议/地址/端口/Modbus 参数）、IOA/值范围、DB v15 迁移幂等、路径白名单、原子写、防恶意 DB 评估；回归 | 恶意 DB/WAL（libsqlite3-sys 0.28）Accepted（R08）；备份/恢复演练需现场（R10）；导入/更新面继续审计 |
| T-07 | B5 集群/更新 | 旧配置覆盖新配置、伪造/降级更新包、多节点配置分裂、更新解压漏洞、单飞缺失 | Tampering/DoS；T1554/T1195 | C2（同锁同事务比较/revision 单调）、更新 minisign 验签、Tauri updater 前置签名、zip 仅 Windows updater；并发脚本 | C2 Resolved；更新无单飞/zip 4.6.1 为 Accepted（R06/R08）；集群认证/更新服务供应链需现场审计 R10 |
| T-08 | B5/B6 TLS/证书 | 弱 TLS/降级、错误证书/主机名、私钥泄露、mTLS 客户端证书缺失、发送阻塞导致 DoS | Spoofing/Info/DoS；T1557/T1040 | rustls 0.23.49/0.103.17/roots 1.0.12、mTLS、cert 有效期/主机名校验、tls_e2e（root ignored）、key 权限；审计 | TLS 依赖主项已修；TLS 发送分支阻塞写 Accepted（R05）；OPC UA 真实 PKI/Basic256Sha256 未动态验证（R07/R10） |
| T-09 | B1/B2/B3 可用性 | 黑洞/半开 TCP、TLS 慢握手、不 ACK 从站、大帧/大 JSON/队列溢出、慢客户端、资源耗尽 | DoS；T0814/T1499 | MB-1 超时、C4 异步 connect/TLS、C7 accept 独立、C8 及时 stop、C1 限速/闸门、队列/落盘上限、fuzz；探针 | 主项已修；C6 理论竞态、C9–C13、C8 残余、C10 锁粒度为 Accepted（R02/R06）；无全局 HTTP 限流/现场 DDoS 演练 R10 |
| T-10 | B2/B3/B4 信息泄露 | 日志/审计/错误回显/前端存储泄露密码、令牌、点值、密钥、URL；越权读取 | Info/Repudiation；T1552/T1530 | 审计脱敏、日志不含密码/令牌、错误统一、权限/归属检查、本地令牌边界；审计/测试 | localStorage 令牌/前端加固 Accepted（R09）；遥控审计/RBAC 缺口 Accepted（R11）；北向/运维主机权限 R10 |
| T-11 | B1 采集正确性/安全 | 数据回绕/旧值误用/错误时间/坏质量伪造/IG 双发/队列 last_sent 错更导致错误展示/控制 | Tampering/Repudiation；T0832/T0836 | X-1 已识别、UA-2 Bad 不伪造、MB-3 失败点 IV、IEC104-05/08/11/12、C5；回归 | X-1（i32 累计量回绕）Accepted deferred（R01）；wait_window/观测性 Accepted（R03/R04）；真实仪表/PLC 联调 R10 |
| T-12 | B7 构建/供应链/运维 | 过期依赖、被投毒 npm/action/插件、构建机/发布密钥泄露、回滚/发布误操作 | Supply Chain/Tampering；T1195/T1554 | Cargo.lock 更新、OSV/audit、semgrep/shellcheck、minisign、CI（本轮新增门禁）、Dependabot；报告/证据 | zip/npm dev 链/CI pinning 等 Accepted（R08）；无 SBOM/外部渗透/第三方评估（R10）；DSH 第三方插件仅按需审后使用（见 audit 报告） |
| T-13 | B2/B6 物理/本地运维 | 未授权人员接触桌面/主机/配置/备份/升级介质；运维误操作/错误配置/缺备份 | Tampering/DoS；T1565/T1490 | OS 权限/路径白名单/配置校验/备份建议/审计；文档 | 物理安全/运维流程/备份恢复演练属现场门禁（R10）；桌面端本地文件保护需主机加固 |
| T-14 | B1/B4 非标/兼容 | 为兼容非标从站/主站而放宽校验（GI 无 IOA、STARTDT 不响应、错 tx/UnitID、Modbus 回显/分片、FT1.2 方言），被恶意对端利用或造成歧义 | Tampering/Spoofing；T0831/T0855 | 默认标准+按站点显式兼容（IEC104-09/04、MB-2）、startdtCompat 默认 0、文档/UI 警示、回归与参考互通 | 默认标准已恢复；非标能力仅显式启用；BADC/单组容错/旧 102 等边界 Accepted（R02/R07/R11）；现场设备矩阵 R10 |

## 4. 风险排序与处置（Top 5）

1. **控制完整性/误遥控（T-02/T-11/T-14）**：主项已修（CA/IOA/STARTDT/门控/IOA 越界/控制键串行）；剩余 X-1、C6、wait_window、非标兼容边界接受；真机/现场为门禁。
2. **认证/会话/爆破（T-03/T-04）**：C1/S1/S2 修复；XFF/会话/RBAC 边界接受；建议后续补会话清理/RBAC/遥控审计与外部渗透。
3. **供应链/更新（T-07/T-12）**：minisign 前置 + lockfile 更新；zip/npm 链/CI pin 接受并加门禁；建议升级 zip/updater 与 SBOM/外部评估。
4. **本地桌面/Tauri（T-05/T-10）**：命令注册/路径白名单；CSP/opener/本地令牌加固接受；建议下次桌面版优先补。
5. **可用性/DoS（T-09）**：超时/异步握手/限速/队列边界已修；C6/C9–C13 接受；建议补全局并发/背压与现场演练。

## 5. 假设、不在范围与复审

- 假设：现场网络物理受控或已有边界防护；运维主机/更新签名密钥受控；外部 Influx/MQTT/OPC UA/从站为授权设备；真实设备与现场流程由实施负责。
- 不在范围/未认证：IEC 62351-5 SAv5、OPC UA Subscription/browse、MQTT TLS、正式 IEC 62443/ASVS 认证、外部红队/渗透、真实电表/PLC/ERTU 兼容矩阵、7 天现场稳定性（R10）。详见 KNOWN_LIMITATIONS 与 ACCEPTED_RISKS。
- 复审：季度/重大新面/事故后；新发现先入 AUDIT_STATUS，再由 Owner 在 ACCEPTED_RISKS 登记或修复；与本文件 T-ID 双向关联。
- 关联：docs/audit/CONFORMANCE_MATRIX.md（标准/需求逐项验证）、docs/AUDIT_SOP.md、docs/audit-2026-12-17/（详细证据）。

# SCADA 标准/需求符合性矩阵（CONFORMANCE_MATRIX）

> **新方向（2026-12-17）**：光伏四可要求（政策/CSEE 草案/地方“一发双收”）见 [PV_FOUR_OBSERVABLE_REQUIREMENTS.md](../PV_FOUR_OBSERVABLE_REQUIREMENTS.md)；v1.0 软件已实现核心子集（见 [crates/pv-gateway/README.md](../../crates/pv-gateway/README.md)），但**未认证/未现场验收**；不改变本矩阵既有协议结论。
> 版本：2026-12-17（v1，基于 2026-12 全盘复审计）。范围：SCADA 协议栈、北向、Web/API 安全、构建/发布；服务端/桌面端。
> 状态定义：**Verified**=有实现+自动化/参考互通/动态证据；**Partial**=主路径已验证但有明确缺口/未测边；**Not tested**=未验证/验证缺口；**N/A**=不在范围/未实现（需在 KNOWN/接受风险登记）；**Accepted**=已知缺口按接受风险处理（见 ACCEPTED_RISKS）。
> 依据：IEC 60870-5-104/101/102、Modbus Application Protocol V1.1b3 / Modbus over Serial Line V1.02、OPC UA Part 4/6/Security、MQTT 3.1.1、IEC 62351-3/5、IEC 62443、OWASP ASVS、内部规划/测试。**非正式认证/未做外部实验室测试；条款引用为描述性主题，不替代标准原文。**
> 证据来源：docs/AUDIT_2026-12-17.md、docs/audit-2026-12-17/、docs/audit/AUDIT_STATUS.md、docs/audit/ACCEPTED_RISKS.md、crates/ 测试与 scripts/。更新规则：新增协议能力/兼容开关/测试时同步更新对应行；审计时核对 Partial/Not tested 是否变化。

## 1. IEC 60870-5-104 / 101（主站与从站）

| 需求/标准项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| APCI 启动/停止（STARTDT/STOPDT 激活/确认、未激活不做 I 帧业务） | 从站门控+只回 S 确认；STARTDT 兼容参数 startdtCompat（默认标准）；回归/参考互通 | Verified | 非标不响应 STARTDT 需显式站点参数；已修 IEC104-02/09 |
| APCI 测试（TESTFR ACT/CON）、空闲/超时 t1/t2/t3 | 主/从测试帧、t1/t2/t3、t2 兜底确认；回归 | Verified | 主站 t1 不因未确认 I 帧断链为有意兼容；TLS 发送分支阻塞写 Accepted（R05） |
| 序号 V(S)/V(R)、k/w 窗口、重复/乱序/回绕帧、S 帧确认 | 从站 enqueue 同临界区/序号回滚/重复帧/peer N(R)/w 阈值；主站 V(R)/drain_acked/回绕单测（audit_iec104_slave_protocol、audit_iec104_master_compat、audit_probe_master_quirks） | Verified | wait_window 超 k 1s 强制放行 Accepted（R03） |
| APDU 长度/格式/短帧/未知类型/重同步/最大长度 | extract_apdu_frames 重同步、长度校验；fuzz 4 万输入、5000 畸形 ASDU；IEC104-08 | Verified | 超大/恶意对端 DoS 由限流/超时/边界缓解；现场 R10 |
| ASDU 单点/双点/归一化/标度化/浮点/累计量/成组/SQ/时标 CP24/CP56/质量描述符 | 核心 ASDU 编解码/主从回归；成组 GI/CI；SOE 归档；归一化分母可配 | Verified | X-1 累计量 4 字节 ≥2^31 i32 回绕 Accepted deferred（R01） |
| 总召唤/分组召唤/计数量召唤（QOI 20/21–36、QCC、ACT_CON/ACT_TERM、对象区长度/IOA 兼容） | 默认标准带 IOA=0（DB v15 迁移）；省略 IOA 非标兼容；QOI/QCC 长度兼容；GI/CI 回归、lib60870 互通 | Verified | 主站 GI ACT_CON/ACT_TERM 可观测性缺 Accepted（R04）；广播/重复控制响应低项 R07 |
| 遥控/遥调（C_SC/C_DC 等、S/E 选择执行、CA/IOA/类型匹配、IOA 越界拒绝、同键串行） | CA 四元组匹配、IOA 拒绝、控制键串行、SbO 布局、执行/撤销回归；IEC104-06、MB-5 | Verified | 无 RBAC/细粒度遥控审计（R11）；现场操作流程 R10 |
| 对时（C_CS_NA_1/时钟同步、未知 CA 负确认、时标处理） | 从站对时门控与 COT=46N；主站时钟同步；回归 | Verified | IEC 102/103 部分时钟语义见 legacy；TLS 对时边界 R10 |
| 测试命令 C_TS_TA_1(107) | 从站支持+c104/lib60870 test() 验证（IEC104-05） | Verified | — |
| 未知 CA / 未知 IOA / 未知类型 / 非法 COT 处理 | 未知 CA 统一 46N 不执行；IOA≠0→47N；未知类型按标准忽略/负确认策略；回归 | Verified | 广播 GI/CI 未知 CA 等低项 R07 |
| 文件传输/目录/参数装载等未实现 ASDU | 未实现，按未知类型处理/文档说明 | N/A | KNOWN/规划；按需扩展 |
| IEC 62351-3（TLS/mTLS、证书校验） | rustls 0.23.49/webpki 0.103.17、mTLS 客户端证书、TLS 1.2+、tls_e2e（root ignored）；回归 | Verified | TLS 发送阻塞写 R05；真实证书链/跨版本现场验证 R10 |
| IEC 62351-5 SAv5（认证/加密） | 未实现 | N/A | 上轮已知边界 Accepted（R11） |
| 参考实现互操作（lib60870 / c104 / 非标矩阵） | lib60870 双向 2/2；c104 test；audit_interop_lib60870（ignored 需二进制）；audit_probe_* | Verified | 真实主站/从站矩阵 R10 |

## 2. IEC 60870-5-102 / FT1.2（旧私有方言 + 标准链路）

| 需求/标准项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| FT1.2 帧格式/长度/校验/固定帧/可变帧/E5/重同步 | ft12 编解码、重同步、audit_legacy_ft12（4）、参考互通 | Verified | 固定帧 ACD/DFC、slave class2、SQ=1 边界 Accepted（R07） |
| 链路流控 FCB/FCV/ACD/DFC、重试、广播、从站重复帧 | FCB 重试不翻转、数据帧应答消费、重复帧重发上次应答、广播不应答；FT12-1..3 回归 | Verified | 只在明确场景覆盖；现场表计/ERTU R10 |
| 旧 102 主站（TESTFR、S 帧窗口、t1、断链清理、应用层） | IEC102-1..4 修复+回归；audit_legacy_iec102 | Verified | 旧方言只兼容最老周期类读命令（R11）；真实旧表计 R10 |
| 标准 102 ASDU（累计量/单点/产品规格/表计时间/读命令 100..123/记录地址/链路地址） | 标准 FT1.2 + ASDU 实现；Go 参考实现双向互通；71/72 类型、DFC 退避、宽度可配 | Verified | 全类型覆盖/真实电表兼容矩阵 R10 |
| 102 安全（认证/加密） | 无应用层安全；依赖串口/FT1.2-over-TCP 链路与现场 | N/A/Accepted | 现场隔离+R10 |

## 3. Modbus（TCP / RTU / UDP）

| 需求/标准项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| MBAP（事务/协议/长度/UnitID）、TCP 超时/连接/半开 | 自实现 MBAP+2s 响应超时+连接超时；3 次失败重连；audit_probe_modbus_tcp_stall；MB-1 | Verified | 超时参数 UI/现场调优 R07/R10 |
| 功能码 01/02/03/04/05/06/15/16、地址/数量上限、分块（≤125 寄存器/≤2000 位） | 分块/范围校验/回归；B1/B2、MB-4/5 | Verified | — |
| 异常码、短响应、协议号/MBAP 长度严格校验、写回显校验 | 严格校验+回归；MB-2 | Verified | UDP 写回显/RTU 广播边界 Accepted（R07） |
| 非标兼容：错事务号/UnitID/额外字节/分片/异常 | 容忍策略+回归；MB-2 | Verified | 默认严格，容忍仅明确范围；现场设备差异 R10 |
| 按块/区容错、失败点保留旧值+IV、坏区不拖死链路 | MB-3 修复+回归 | Verified | 单组失败组合/坏区上限现场验证 R10 |
| RTU 成帧/CRC/静默间隔/共享串口总线/迟到应答/回显 | 共享总线+每事务独占、迟到应答丢弃、回显/异常、PTY/回归；MB-4 | Verified | 回显/字节间隔/多从站协商现场 R10；strict unit/tid |
| 字节序/字序（Big/Little/WordSwap 等）、缩放、数据类型 | 编解码/回归；BADC 未实现（KNOWN） | Partial/Accepted | BADC 等非标字节序未支持（KNOWN §1.2） |
| UDP MBAP、广播/写回显 | UDP 校验+基础；广播写/回显/超时 UI 未覆盖 | Partial/Accepted | R07 |

## 4. OPC UA

| 需求/标准项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| 读（分块 ≤500、MaxNodesPerRead 自适应减半、地址/数量边界） | UA-1 自适应+asyncua 动态验证 | Verified | — |
| 写 setpoint（按节点当前类型适配、异常返回） | O3 修复+回归；类型转换 | Verified | 写安全/权限由外部 OPC UA 服务器负责；现场 R10 |
| Bad 状态/时间戳空值/数据质量处理 | UA-2 不伪造/旧值 IV；O6 空时标回退；asyncua badstatus | Verified | — |
| 安全策略（None/Basic256Sha256+SignAndEncrypt、PKI 配置、trust 边界） | 配置映射/强制 pki_dir/禁用示例密钥；静态核对 | Partial | 无真实证书/主机名/过期/降级动态验证（UA-4，R07/R10） |
| 用户名认证/身份认证 | 未接线（UA-3） | N/A/Accepted | R07 |
| Subscription/Browse/Method 等 | 未实现（仅轮询读写） | N/A | KNOWN；R11 |
| 真实 OPC UA 服务器互通 | 仅 asyncua 测试场景 | Partial | 现场服务器矩阵 R10 |

## 5. 北向（Influx / MQTT / REST / WS）

| 需求/标准项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| InfluxDB 1.x 行协议、字段/标签/时间戳/查询 | 行协议实现、测试、真实/模拟验证；report | Verified | URL 编码/重定向/配置读锁跨 HTTP、逐点/溢出顺序边界 Accepted（R07） |
| Influx 落盘补发（失败/满队列、重启续传、顺序、停用/原子切换） | 段 8MB/总 128MB、队首最旧批溢出、严格旧→新、停用、配置单锁；G3/IF-1..4 | Verified | dispatch 线程溢出 I/O（IF-6，R07）；现场长期运行 R10 |
| MQTT 3.1.1（QoS0/1、PUBACK/PUBCOMP、重连/队列、主题、凭据） | QoS 可配、游标仅在确认后推进、落盘缓冲、线程安全、严格旧→新、满队列；MQ-1..6b | Verified | 内存路径 QoS1 未写前落盘/极端溢出顺序（R07）；MQTT TLS 未实现（R11） |
| REST/WS 鉴权、输入校验、错误处理、事件流 | 路由/鉴权/WS；测试/探针 | Partial | 无系统 API 安全/OpenAPI/DAST 测试（R10）；见 §6 |
| 外部 broker/DB 不可用与恢复 | 失败落盘/重连/降级、测试 | Verified | 现场网络/长时间故障 R10 |

## 6. Web/API 与桌面安全（OWASP ASVS 子集）

| 需求/项 | 实现与证据 | 状态 | 缺口/接受项 |
|---|---|---|---|
| 认证/密码（Argon2id、未知用户等时、无默认密码/首改密、弱密码校验） | S1、C1、默认密码缓存、回归 | Verified | 无 MFA/SSO/RBAC（R11） |
| 登录/会话限速与抗 DoS（同 IP/用户、XFF 信任、Argon2 闸门） | C1、S2、XFF 最右；并发探针 | Verified | 反向代理多级 XFF/会话绝对上限边界 R11；无全局连接限流 |
| 会话/Cookie/CSRF/登出/改密 | CSRF、Cookie 属性、会话管理；测试/探针 | Verified | 无浏览器 E2E（R10）；本地令牌存储 R09 |
| 输入校验/输出编码/XSS/SQLi/路径/命令注入 | parse_hex 修复、参数化 SQL、路径白名单、无 v-html；测试/静态 | Verified | CSP object-src/base-uri 缺、opener 未限 scope（R09）；无 DAST（R10） |
| 安全头/CORS/TLS/反代 | 安全头、HTTPS 终止、TLS/mTLS；反代部署文档/nginx 模板（模板审查由部署面覆盖） | Partial | CSP 缺口（R09）；反代配置/现场检查 R10 |
| 文件/配置导入/更新/备份安全 | 路径白名单、校验、minisign 更新、DB 备份建议 | Partial | 导入模糊测试/备份恢复演练 R10；恶意 DB R08 |
| 审计日志/脱敏/告警 | 审计事件、不含密码/令牌/点值；回归 | Verified | 遥控审计/RBAC 缺口 R11；日志轮转/归档 R10 |
| 依赖/供应链（lockfile、advisories、CI、发布签名） | Cargo.lock 更新（serde_json 1.0.157/rustls 等）、OSV/audit、minisign、CI 门禁（本轮） | Partial | zip 4.6.1/npm dev 链/CI pin 风险 R08；无 SBOM/外部渗透 R10 |
| 桌面/Tauri 权限与命令 | 命令注册静态测试、路径白名单、无 v-html | Partial | opener/CSP/identifier/localStorage 加固 R09；桌面端外部渗透 R10 |

## 7. IEC 62443 / 工程流程（参考，非认证）

| 项 | 现状/证据 | 状态 | 缺口 |
|---|---|---|---|
| 分区/管道（现场/网关/控制中心/北向/供应链） | 本文/威胁模型划分；默认最小化暴露；TLS/mTLS、路径白名单、鉴权 | Partial | 无正式区域/管道设计与认证；网络隔离由现场负责 R10 |
| 最小权限/账户/审计 | 鉴权、限权 API、审计；无 RBAC/MFA | Partial | R11 |
| 补丁/漏洞管理 | lockfile/audit/OSV、更新签名；CI 门禁 | Partial | 无 SBOM/持续漏洞 SLA/外部评估 R08/R10 |
| 可用性/DoS/备份恢复 | 超时/限速/落盘、DB 备份建议 | Partial | 现场 7 天/故障演练 R10 |
| 变更/发布/审计流程 | AUDIT_SOP、AUDIT_STATUS/接受风险/威胁模型/本矩阵、CI 门禁；Tauri 签名发布 | Partial | 外部审计/合规认证未做；本矩阵为自评 |

## 8. 非标兼容矩阵（显式开关/默认标准）

| 非标场景 | 默认行为 | 兼容方式 | 证据/状态 |
|---|---|---|---|
| GI/CI 不带 IOA | 标准带 IOA=0（DB v15） | 站点参数 gi_ioa=0（显式非标） | IEC104-01/04；默认标准 |
| 从站不响应 STARTDT | 等待 CON（标准） | startdtCompat=1（显式兼容） | IEC104-09；UI/DB/运行时 |
| 从站不 ACK/窗口严格 | k/w 流控 | wait_window 超 k 1s 放行（策略接受 R03） | IEC104-11；KNOWN |
| Modbus 错 tx/UnitID/分片/额外字节 | 容忍（明确范围），协议号/MBAP/异常/回显严格 | 无开关（内建容忍） | MB-2；回归 |
| Modbus BADC/异常字节序 | 不支持 | 无（KNOWN 边界） | KNOWN §1.2 |
| 旧私有 102 方言 | 旧实现兼容 | 旧接口保留；标准用 ft12 | IEC102 回归；最老周期读 R11 |
| FT1.2 固定帧 ACD/DFC/class2 | 部分实现/接受 | 记录 R07 | KNOWN |

## 9. 缺口汇总与更新规则

- **Not tested / 验证缺口**：真实 PLC/电表/ERTU/OPC UA 服务器矩阵、OPC UA 真实 PKI、7 天现场/断电、备份恢复、外部渗透、SBOM/发布 provenance、浏览器 E2E/DAST（R10/R07/R08）。
- **Partial**：OPC UA 安全策略动态验证、IEC 102 全类型、Modbus UDP/RTU 广播、Web/API 认证深度（RBAC/MFA）、IEC 62443 正式评估。
- **Accepted 缺口**：X-1、C6、wait_window、IEC104-10、C8 残余、C9–C13、UA-3/4、FT12-4、MB-7、IF-5/6、SEC-03/06、前端加固、已知边界（R01–R12）。
- **新增/修改协议行为**：必须更新本矩阵对应行 + 回归/参考互通/威胁模型；审计 Phase 0/2 对照本矩阵抽查；未验证项不得写成 Verified。
- 关联：docs/audit/THREAT_MODEL.md、docs/audit/AUDIT_STATUS.md、docs/audit/ACCEPTED_RISKS.md、docs/AUDIT_2026-12-17.md、docs/audit-2026-12-17/。

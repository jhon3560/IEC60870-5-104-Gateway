# SCADA 接受风险与现场门禁登记（ACCEPTED_RISKS）

> 更新：2026-12-17。配套：docs/audit/AUDIT_STATUS.md、docs/AUDIT_2026-12-17.md、docs/KNOWN_LIMITATIONS.md、docs/AUDIT_SOP.md。
> 口径：**Accepted** = 经评估暂不修/按边界接受，需登记 owner、期限、缓解与复审；**Accepted (deferred)** = 计划下一版本修但当前接受；**Field** = 必须真机/现场验收的门禁项（不是“接受不修”）。
> 签字状态：本表由审计/研发整理，**均待发布负责人 + 安全负责人签字**；未签字项在 GA 前必须完成“修复 / 书面接受 / 降级范围”之一。Expiry 为复审日期，过期未复审自动升级为 Open。

## 1. 接受风险清单（SCADA）

| ID | 关联 finding | 风险/影响 | 处置 | 缓解/监控/回滚 | Owner | 到期复审 | 签字 |
|---|---|---|---|---|---|---|---|
| SCADA-R01 | X-1 | 4 字节累计量 ≥2^31 在共享 IntegratedValue(i32) 回绕为负（102/Modbus/OPC UA 共用） | Accepted (deferred) | 临时约束：4 字节累计量 >2,147,483,647 前改用 8 字节/双字或换算；文档标注范围；已留 ignored 复现；排期 i32→i64 类型改造 | 协议核心/数据模型 | 2027-03-31 | 待签 |
| SCADA-R02 | C6 | teardown 2s 超时后旧 receiver 与新一代共享 shutdown_flag/protocol，理论上可误收/错代（未动态复现） | Accepted (theoretical) | 避免 >2s 阻塞 teardown；teardown 后重建连接；增加连接 epoch/独立 Arc 作为后续修复；日志保留 | 主站运行时 | 2027-03-31 | 待签 |
| SCADA-R03 | IEC104-11/12 残余（wait_window 策略） | 从站 wait_window 超 k 约 1s 强制放行，未严格按对端 k 窗口；stop 已由 70s 降至 ~8s/0.5s | Accepted (policy) | 文档写明策略；现场按对端 k 配置与测试；后续评估可配窗口等待上限 | IEC104 从站 | 2027-06-30 | 待签 |
| SCADA-R04 | IEC104-10 | 主站不跟踪 GI ACT_CON/ACT_TERM，缺可观测性/告警/计数 | Accepted (backlog) | 文档写明；运维通过抓包/日志排查；后续加计数与告警（不阻塞功能） | IEC104 主站 | 2027-06-30 | 待签 |
| SCADA-R05 | 报告 §8.2 | TLS 发送分支仍为 std Mutex + 阻塞写（connect/handshake 已异步）；极端慢对端/大发送时可能占线程 | Accepted (boundary) | 现场 mTLS 对端网络受控；避免超大帧/慢链路；后续改 async writer | 运行时/TLS | 2027-06-30 | 待签 |
| SCADA-R06 | C8 残余、C9–C13 | C8 GI 任务 server 级取消残余；C9 FT1.2 串口未接共享总线/cmd 无界；C10 Tauri connections 锁粒度；C11 update 无单飞；C12 arbiter 不感知 panic；C13 dispatch 持锁范围 | Accepted (backlog) | 默认配置与单站试点约束；运维避免并发更新/大命令；后续逐项治理（优先 C9/C11/C12） | 运行时/前端/运维/更新 | 2027-06-30 | 待签 |
| SCADA-R07 | UA-3/UA-4、FT12-4、MB-7、IF-5/IF-6、MQTT 内存路径 | OPC UA 用户名认证未接线；Basic256Sha256/PKI 无真实证书动态验证；FT1.2 固定帧 ACD/DFC、slave class2、SQ=1 边界；Modbus UDP 写回显/广播/RTU 广播/超时 UI；Influx 配置读锁跨 HTTP、URL 未编码/重定向、溢出在 dispatch 线程 I/O；MQTT 内存路径 QoS1 未写前落盘/极端溢出顺序 | Accepted (backlog/boundary) | KNOWN 已写明；OPC UA 真实服务器/证书、Modbus UDP/RTU 广播、Influx 重定向需现场验证；避免依赖未验证链路；后续统一 WAL/发送队列 | 协议/北向/现场 | 2027-06-30 | 待签 |
| SCADA-R08 | SEC-03/SEC-06、依赖审计、CI/脚本 | cargo-audit 基线 17 条已知残余（全部在 .cargo/audit.toml allowlist）：zip 4.6.1×6（仅 Windows updater，minisign 验签前置，Linux/macOS 不走该路径）；libsqlite3-sys 0.28×1（本地 DB/WAL）；rsa 0.9.10×1（仅密钥解析，无解密 oracle）；cookie 0.18.1×1（Tauri 本地 cookie）；url 1.7.2/2.5.8×2（opcua/传递依赖，URL 来自配置）；rustls-webpki 0.102.8×5（仅 rumqttc 错误类型，实际 TLS 走 0.103.17，CRL 未启用）；另 npm dev/build 链 advisories（不进入 SPA 运行时）；本地实测 npm audit --omit=dev 在 frontend 报 5 high（lockfile 口径，静态 SPA）、master-frontend 报 400（lockfile 包树不一致），CI 暂 report-only，待刷新 lockfile/升级后转阻断；与 CI pin/OSV/codegraph 缺口一并跟踪 | Accepted (backlog) | 构建机/发布机可信；只用官方 npm registry；发布前人工复核；CI 已加 cargo-audit allowlist 门禁（新 advisory 会失败；当前 0 vulnerability、23 warnings：unmaintained + event-listener RUSTSEC-2026-0221 unsound，低可达性跟踪）；后续升级 zip/updater/npm/event-listener 与补 OSV/SBOM/codegraph CI | 研发/CI | 2027-03-31 | 待签 |
| SCADA-R09 | 前端/Tauri 加固 | CSP 缺 object-src/base-uri；opener 未限 scope；identifier 为 .dev；令牌 localStorage（已知） | Accepted (backlog) | 仅本地 Tauri/受控前端；无 v-html/innerHTML；生产构建限制来源；后续补 CSP/opener/identifier 与令牌存储 | 桌面/前端 | 2027-06-30 | 待签 |
| SCADA-R10 | 真机/现场（Field） | RK3506 BSP/U-Boot/RAUC 写槽切换/firstboot bind、真实电表/PLC/ERTU、4G/WiFi/RS485/OPC UA 真实服务器、7 天稳定性未现场验证；tls_e2e 2 例需 root | **Field**（发布门禁） | 发布前完成真机验收、RAUC 写槽/回退、7 天/断电/弱网、真实设备互通；tls_e2e 在 root 环境跑 | 实施/硬件/现场 | 发布前 | 待验收 |
| SCADA-R11 | 上轮 AUDIT_2026-12 §9 | IEC 62351-5 SAv5、OPC UA Subscription/browse、MQTT TLS、会话绝对上限/RBAC/遥控审计、反向代理 XFF、IEC102 仅最老周期类读、签名不校验、真实电表/PLC 未联调 | Accepted (known boundaries) | KNOWN_LIMITATIONS/规划明确；试点范围避开未实现能力；后续按路线图实现 | 产品/研发 | 2027-06-30 | 待签 |
| SCADA-R12 | CG-04/报告 §5 | 死 helper/重复实现（ClusterManager::http_post_json、DataCategory 等、Ft12Frame ACD/DFC 双实现、verify 等）；清理项非功能缺陷 | Accepted (cleanup backlog) | 不删除公开 API/测试依赖；新代码避免继续复制；后续统一/标注 | 架构/研发 | 2027-06-30 | 待签 |

> 备注：本表为风险接受“拟稿”，**不是已签字放行**；R01 为 deferred（有排期修复），R10 为 Field 门禁（不是接受不修）。签字前，任何未被接受的高/中危仍为 Open，不得 GA。

## 2. 门禁与复审

- **GA 前必须**：0 open High/阻断；所有 Medium 要么 Resolved 要么在本表有签字接受；R10 现场验收通过；独立复验通过；外部评估（如适用）无未处理阻断。
- **到期复审**：由 Owner 在到期前提交“继续接受/修复/降级”；逾期自动转 Open 并进入下一轮审计/发布门禁。
- **与 KNOWN_LIMITATIONS 的关系**：设计边界/已知能力缺口以 KNOWN 为准；本表补充 owner/期限/缓解/签字，避免“文档写了但没人负责”。

## 3. 关联文档

- 状态台账：docs/audit/AUDIT_STATUS.md
- 本轮报告：docs/AUDIT_2026-12-17.md（§8 残留与后续建议）
- 上轮：docs/AUDIT_2026-12.md（§9 仍未修）
- 已知边界：docs/KNOWN_LIMITATIONS.md；安全：docs/security.md
- 流程：docs/AUDIT_SOP.md；差距/技能：docs/AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md

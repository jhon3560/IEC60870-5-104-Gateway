# 全盘审计 SOP（SCADA + iot-gateway）

> 版本：2026-12-17（第一版，基于两轮全盘审计复盘与 DSH 审计技能调研）。配套技能：SCADA 仓库 .agents/skills/scada-audit/SKILL.md、IoT 仓库 .agents/skills/iot-audit/SKILL.md。
> 目标：把“每次审计都能发现新问题”转化为“风险可收敛、可放行、可复验”的工程流程。**目标不是零 finding，而是：无未关闭高危/阻断；中危已修或有书面接受；低危进 backlog；关键路径经独立验证与现场验收。**
> 背景与技能调研：[AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md](AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md)；已往报告：SCADA 仓 docs/AUDIT_2026-12-17.md、docs/AUDIT_2026-12.md；IoT 仓 docs/AUDIT_2026-12-17.md、docs/AUDIT_2026-12-16.md。配套技能与文档均随各仓库版本化。

## 0. 原则

1. **先定风险模型与退出标准，再开始扫代码**。没有威胁模型/接受标准，就会陷入“总能找到新问题”的无限循环。
2. **findings 分级、去重、可追踪**：P0–P3（或高/中/低）必须绑定证据、影响、owner、状态与验证方式；已接受边界与缺陷分开登记，不重复计数。
3. **审计与修复分离，修复必须被独立 review**：作者不自审；修复 diff 走两轴（Standards/Spec）+ 红→绿回归；全量审计不能替代 diff 审查。
4. **测试通过 ≠ 测试有效**：关键断言要验证“故意破坏会红”；检查 selector/路径/锁文件/默认开关；迁移做数量对账与重跑幂等。
5. **独立复验**：verify 使用干净 HEAD 副本 + 独立构建目录，不依赖修复者工作区；复跑全量与真实栈。
6. **证据可复现**：file:line、命令、日志、提交、测试名、证据哈希；报告只写可验证结论，未核实标注“未证实”。
7. **技能/插件只是加速器**：优先只读/数据型；第三方插件先审后用、隔离 profile、锁版本；不能替代领域知识与现场验证。
8. **停止规则**：连续独立复验不再出现新高危/阻断，且中危均已修复或有签字接受，即结束“全盘审计循环”，转入现场验收与持续门禁；不以“零 finding”为目标。

## 1. 审计类型与节奏

| 类型 | 触发 | 范围 | 产出 | 节奏 |
|---|---|---|---|---|
| 全盘审计 | 大版本、重大新面（OS/远程运维/协议栈）、发布前、重大事故后 | 全仓 + OS/部署 + 依赖 + 文档 | 主报告 + 子报告 + AUDIT_STATUS 更新 + 接受风险清单 | 里程碑/季度，不连续做 |
| 差异审查（PR/commit） | 每个修复或功能提交 | git diff（固定点..HEAD + untracked） | 两轴 review（Standards/Spec） | 每次提交 |
| 专项审计 | 安全/并发/协议/OS/供应链/某模块 | 指定攻击面/模块 | 专项报告 + 回归 | 按需/新增攻击面 |
| 发布门禁 | RC/试点/GA | 验收清单 + 现场证据 | 放行/不放行结论 | 每版本 |
| 事后复盘 | 线上/试点事故 | 根因 + 同类排查 | 复盘 + 回归 + 流程改进 | 事故后 |

## 2. 角色与独立性

- **Lead auditor**：定范围、固定点、威胁模型、退出标准；汇总、去重、分级、写主报告；不写全部修复。
- **Domain auditors**：按领域并行（协议/并发/前端/云端/端侧/OS/脚本/供应链），只读审计，输出带证据 findings。
- **Fix authors**：按 finding 修，红→绿；不得自审自己的修复 diff。
- **Independent verifier**：干净副本（git archive/固定 commit/独立 target）；复跑回归、负向/红→绿证据、真实栈、OS 构建；不读修复者未提交工作区。
- **Diff reviewers**：按 code-review 两轴（Standards/Spec）互相独立，避免互相掩盖。
- **Release owner**：接受风险签字（owner/期限/缓解/监控/回滚），决定放行。

## 3. 审计流程（Phase 0–8）

### Phase 0 — 启动、范围与威胁模型
- 固定基线：commit/branch、dirty 状态、依赖锁文件、构建/环境/数据；保存基线测试/clippy/fmt 结果。
- 确定审计类型、固定点、交付物、**退出标准**（事先写）。
- 做威胁模型（先于读代码）：资产清单、信任边界、攻击者可控输入、滥用用例、敏感操作、部署/供应链面；映射 STRIDE / MITRE ATT&CK / IEC 62443 分区 / OWASP ASVS；标出“远程维护/配置下发/OTA/Web 管理面/OS 镜像/证书与密钥”等高风险面。
- 加载配套技能：项目 audit 技能 + code-review（diff）+ cyber-skills 相关子技能（威胁建模/OT/SAST/fuzz/SBOM/DevSecOps）+ research（标准/一手资料）；已装 dsh-engineering-skills 时按其 18 维/3 遍方法。

### Phase 1 — 上轮 delta 与接受风险
- 读上轮 AUDIT_STATUS/报告/KNOWN_LIMITATIONS/接受风险清单；逐条标：Resolved / Still valid / Outdated / Accepted（含到期）。
- 专项核对“部分修复”：等待范围/重试/临时文件/超时公式/证据归档等（历史教训：A-04→E-11、A-12→E-08、A-13→O-04、O-11→O-18）。
- 不重复报告已冻结的接受边界；若边界仍成立，仅在审计范围变化或新证据时重开。

### Phase 2 — 标准/需求符合性矩阵
- 收集 Spec：协议标准（IEC 60870-5-104/102、Modbus、OPC UA）、计划/协议文档、ASVS/IEC 62443/内部验收单。
- 建矩阵：Requirement/条款 → 实现位置 → 测试/证据 → 结论（Verified / Partial / Not tested / N/A）。
- 非标兼容单列：方言/回显/分片/unit/tid/重试/无响应等显式边界，要求“默认标准、按需兼容、文档写明”。
- 用参考实现互通（lib60870/c104/asyncua/pymodbus）验证，不只看自测。

### Phase 3 — 静态、调用图、依赖与架构
- codegraph：备份旧库 → 重建 → SCC/自环/未解析调用/入口可达/路由/Tauri 命令注册核对；识别同名方法/宏/跨 crate 假阳性，人工复核。
- 静态：clippy/semgrep/shellcheck/secret 扫描/OSV 或 cargo-audit/依赖可达性分析/镜像与 SBOM。
- 架构/冗余：A/B/C 重复分类、do-not-touch 清单、可证伪重复测试、上轮 delta；不把架构债混入安全 finding。
- 静态结果必须动态/人工复核；不把工具告警直接当漏洞。

### Phase 4 — 差异审查（每次修复/PR 必备）
- 固定点 + 未跟踪文件；两轴并行子代理：Standards（仓库规范+Fowler 坏味道）与 Spec（需求/协议/回归目标）。
- 清单：是否遗漏同类路径；是否引入新失败模式（失败注入/边界值/取消/超时）；回归测试是否真能红；文档/证据是否同步；是否破坏兼容/迁移。
- 输出按两轴分开，不合并/不重排；作者不自审。

### Phase 5 — 动态与验证
- 单元/集成/真实栈；CPU/内存/并发/锁/超时/取消/断线；协议负向/畸形/分片/回显/重试；浏览器 E2E/API 负向/DAST；OS 镜像/firstboot/RAUC/升级回退；迁移数量对账与重跑幂等；soak/chaos（发布前）。
- fuzz：随机/变异 + coverage-guided（cargo-fuzz/proptest/AFL++）+ corpus/属性测试；崩溃/差异自动建单。
- 测试有效性：故意破坏关键断言/路径，确认测试会红；核对 selector、锁文件、临时目录、默认开关、响应收集、环境依赖。
- 红→绿：先复现失败（保存红日志/探针），再修复；不得先改实现再补测试。

### Phase 6 — findings 分级、修复与接受
- 每条 finding：ID、严重级（P0–P3 + 安全/业务影响）、标题、证据（file:line/命令/日志）、影响、修复、回归测试、状态、owner。
- 跨维度重复出现的问题升级为架构/流程问题；去重；合并同一根因。
- 修复：最小根因修复 + 回归；非作者 diff review；更新 AUDIT_STATUS；不在本轮修的写入接受风险/backlog（owner/期限/缓解）。
- 接受风险必须书面化：风险描述、影响、为何暂不接受修复、缓解/监控/回滚、到期复审、签字人。

### Phase 7 — 独立复验与收尾
- 干净副本 + 独立 target/cache 复跑全量测试、clippy/fmt、真实栈/脚本、OS 构建（证据刷新）、红→绿/负向；核对 A 类历史项无回归。
- 核对文档/证据一致性：README/CHANGELOG/KNOWN/security/协议/部署/证据哈希；不得引用过期数字或旧产物。
- 更新 AUDIT_STATUS、主报告/子报告、退出清单；报告给出一页 dashboard（Counts、0 open High、accepted 列表、未验证项）。
- 退出门禁：见 §4。

### Phase 8 — 发布、现场与持续门禁
- 外部独立评估/渗透/OT 评估（发布前）；真机 firstboot/RAUC 写槽回退/4G/RS485/断电/7 天浸泡/备份恢复演练。
- CI 门禁：已落地快速门禁（.github/workflows/test.yml / ci.yml：fmt、全仓 clippy、全仓测试、审计文档台账校验、shellcheck error、cargo-audit allowlist、npm prod audit、action SHA pin、Dependabot）；重型门禁用 scripts/audit-gate.sh --heavy（IoT：realstack/broker/cloud-sync/nginx/qemu/OS 重建；SCADA 以测试/前端/真实互通为主）。后续补 OSV/SBOM/镜像扫描/DAST/fuzz 定时。每 High/Medium 必有回归测试。
- 之后：按新攻击面/季度做专项；事故后复盘；不再频繁全量重扫。

## 4. 退出/放行标准（Gate）

- 开放 P0/高危/阻断：**0**。
- 中危：全部已修，或有书面接受（owner/期限/缓解/监控/回滚）。
- 低危：进 backlog，不阻塞。
- 关键路径（认证/授权/远程任务/配置下发/协议边界/OS 引导/升级/数据持久化/迁移）有回归 + 独立验证 + 真机/试点证据。
- 连续两轮独立验证无新高危，中危仅落在已接受清单。
- 外部评估（发布前）无未处理阻断；现场验收清单通过。
- 注：不以“审计零 finding”为 gate；下一次仍会发现 Low/边界/文档项，属正常。

## 5. 关键清单

### 5.1 启动清单
- [ ] 固定点/分支/未提交状态；基线测试/clippy/fmt/真实栈记录。
- [ ] 上轮 AUDIT_STATUS/KNOWN/接受风险已读并做 delta。
- [ ] 威胁模型（资产/边界/攻击者输入/敏感操作/滥用用例）已写。
- [ ] 标准/需求来源与矩阵负责人确定。
- [ ] 退出标准/时间盒/角色/独立性约定。
- [ ] 证据目录/日志命名/报告模板/技能加载。

### 5.2 测试有效性/E2E/迁移清单
- [ ] 每个关键断言：故意破坏实现能否变红？断言是否真的检查目标（锁路径/URL/字段/状态）？
- [ ] E2E selector 与源码一致；默认开关/行为标志明确；响应收集完整；环境隔离/端口/超时。
- [ ] 迁移：source/target 数量对账；重跑幂等；字段完整性；旧数据/旧版本回退；快照/哈希刷新。
- [ ] 真实二进制/真实栈至少一次；非仅 mock。
- [ ] 重试/取消/超时/断线/半开/断开连接的边界均有测试。

### 5.3 修复 diff 审查清单
- [ ] 根因是否修复，而非只修表面症状？
- [ ] 同类路径/同源实现是否一并修复（grep 全部调用点/变体）？
- [ ] 是否引入新失败模式（SIGPIPE/pipefail、锁顺序、panic、资源/临时文件、失败回滚、证据截断）？
- [ ] 回归测试在修复前会红；修复后绿；测试不是恒真。
- [ ] 兼容/迁移/文档/证据/CHANGELOG/KNOWN 同步。
- [ ] 非作者独立复核；clean-HEAD 复跑。

## 6. 模板

### 6.1 Finding 行

| ID | 严重级 | 标题 | 证据 | 影响 | 修复/回归 | 状态 | Owner |
|---|---|---|---|---|---|---|---|
| IOT2-X-01 | High/P1 | 一句话 | file:line / 日志 / 探针 | 业务/安全影响 | commit + test | open/fixed/accepted | @ |

### 6.2 AUDIT_STATUS 行（实际文件 docs/audit/AUDIT_STATUS.md；配套 ACCEPTED_RISKS.md）

| ID | 级别 | 主题 | 状态 | 证据/提交 | 回归测试 | Owner | 接受/到期 |
|---|---|---|---|---|---|---|---|
| IOT2-C01 | High | 登录限速 TOCTOU | Resolved | 42c58a4 | auth_tests::... | cloud-dev | — |
| IOT2-O-01 | High | data.ext4 布局 | Resolved | 42c58a4 | os-build 重建 | os | — |
| 待定 | Medium | ... | Still valid / Accepted | ... | ... | ... | 2027-01-31 / 签字 |

状态枚举：Resolved / Still valid / Outdated / Accepted / Won't fix（需书面风险接受）。

### 6.3 接受风险行

| ID | 风险 | 影响 | 不修理由 | 缓解/监控/回滚 | Owner | 到期复审 | 签字 |
|---|---|---|---|---|---|---|---|
| R-x | 共享 machine-id/SSH host key | 设备间信任扩散 | 需 firstboot 生成唯一值，排期 | 默认禁 sshd；启用前轮换；文档警示 | 运维/研发 | 2027-01-31 | 产品/安全 |

### 6.4 机器可读 findings（可选 JSON/SARIF 字段）
id, severity, title, category, files, lines, evidence, impact, fix_commit, regression_tests, status, owner, accepted_until, source_audit.

## 7. 反模式（来自两轮审计复盘）

- 只做全盘审计、不做每次修复的 diff review；自己修自己审。
- 测试“通过”但断言恒真/查错对象/被后续命令掩盖；不验证断言会红。
- 修复只修一个入口，漏同类路径/同源实现；用 A-12/A-13/A-04/O-11 的残余反复提醒。
- 只记录不验证的“修复”；证据日志/哈希过期；报告引用旧数字。
- 把已接受边界、文档漂移、Low 级硬化项与 High/Medium 混在一起计数 → 看起来永远修不完。
- 没有 owner/期限/退出标准；审计变成拖延发布的理由。
- 只靠 codegraph/工具告警；不做假阳性复核、不做参考实现互通与真实栈。
- 无威胁模型、无标准矩阵、无 CI 门禁、无外部评估/现场验收。

## 8. 项目入口

- SCADA：技能 .agents/skills/scada-audit/SKILL.md；**状态台账 docs/audit/AUDIT_STATUS.md、接受风险 docs/audit/ACCEPTED_RISKS.md、威胁模型 docs/audit/THREAT_MODEL.md、符合性矩阵 docs/audit/CONFORMANCE_MATRIX.md**；历史 docs/AUDIT_2026-12-17.md、docs/AUDIT_2026-12.md；边界 docs/KNOWN_LIMITATIONS.md；安全 docs/security.md；证据 docs/audit-2026-12-17/；门禁 scripts/audit-gate.sh、scripts/check-audit-docs.py、scripts/check-pv-profile.py、.github/workflows/test.yml；**新方向：光伏四可装置需求/架构 docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md、PV_FOUR_OBSERVABLE_ARCHITECTURE.md 与 deploy-templates/pv/（契约基线，未实现/未审计）**。
- IoT：技能 .agents/skills/iot-audit/SKILL.md；**状态台账 docs/audit/AUDIT_STATUS.md、接受风险 docs/audit/ACCEPTED_RISKS.md、威胁模型 docs/audit/THREAT_MODEL.md、符合性矩阵 docs/audit/CONFORMANCE_MATRIX.md**；历史 docs/AUDIT_2026-12-17.md、docs/AUDIT_2026-12-16.md；协议 docs/IOT_PROTOCOL.md；边界 docs/KNOWN_LIMITATIONS.md；证据 docs/audit-2026-12-17/、deploy-templates/iot/evidence/；门禁 scripts/audit-gate.sh、scripts/check-audit-docs.py、.github/workflows/ci.yml。
- 跨仓调研与差距：docs/AUDIT_SKILLS_AND_PROCESS_GAPS_2026-12-17.md（两仓同文）。
- 技能使用：项目 audit 技能为主；diff 用 code-review；安全/OT/威胁建模用 cyber-skills；标准查证用 research；测试设计用 qa-skills（若装）；方法论框架用 dsh-engineering-skills（若装）。不要求第三方运行时代码。

## 9. 已落地工具（2026-12-17）

- **台账/风险/威胁/矩阵**：docs/audit/AUDIT_STATUS.md、ACCEPTED_RISKS.md、THREAT_MODEL.md、CONFORMANCE_MATRIX.md；scripts/check-audit-docs.py 校验必需文件、风险 ID 唯一/引用闭合、到期/签字栏、关键章节与相对链接。
- **本地门禁**：scripts/audit-gate.sh（SCADA：文档/shellcheck error/clippy/test/cargo-audit + --frontend；IoT：文档/shellcheck error/fmt/clippy/test/cargo-audit，--heavy 追加 release/ARM/realstack/broker/cloud-sync/nginx/qemu/OS 临时重建）。本地无外网可用 CARGO_AUDIT_DB=/path/to/advisory-db 指定 RustSec DB。
- **CI**：SCADA .github/workflows/test.yml（rust 双平台/Ubuntu clippy 阻断/audit-policy/audit/frontend npm prod audit report-only，见 R08）；IoT .github/workflows/ci.yml（文档/shellcheck/fmt/全仓 clippy/test/cargo-audit）；动作固定 SHA；.github/dependabot.yml；.cargo/audit.toml allowlist 仅含已登记接受项。
- **重型门禁**：需 Mosquitto 2.0.11 解包、docker、ARM 工具链、qemu-arm-static 的 realstack/broker/cloud-sync/nginx/qemu/OS 重建仍由发布机执行 scripts/audit-gate.sh --heavy（CI 托管 runner 未接重型任务，避免环境漂移；可在自托管 runner 接）。
- **未接/后续**：OSV 全量/SBOM/Trivy/镜像扫描/DAST/浏览器 E2E/AFL++ 定时；外部渗透/OT 评估；详见 ACCEPTED_RISKS R10/R12 与流程报告 §4.3。
- **光伏四可产品基线（2026-12-17）**：docs/PV_FOUR_OBSERVABLE_REQUIREMENTS.md、docs/PV_FOUR_OBSERVABLE_ARCHITECTURE.md、deploy-templates/pv/、scripts/check-pv-profile.py（模板契约校验，已接 CI/audit-gate）；当前仅需求/契约，运行时未实现、未审计、未认证；实现前须冻结目标网省点表/逆变器映射/安全与认证输入。

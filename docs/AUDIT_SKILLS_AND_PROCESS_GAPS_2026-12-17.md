# DSH 审计技能调研与我们的审计流程差距分析

> 调研日期：2026-12-17。范围：DSH（DeepSeek Harness，本机 0.2.2-rc.5）插件/技能生态中的代码审计、安全审计、Review、QA 能力；对照：SCADA + iot-gateway 两轮全盘审计（docs/AUDIT_2026-12-17.md 与 docs/audit-2026-12-17/）。
> 结论先行：**DSH 目前没有官方中央插件市场，也没有官方“审计技能”套餐**；官方只有内置 Official 插件和实验性自定义插件索引（Discover）。社区/第三方有可用的审计方法论与 review 插件，可选择性采用；但真正要补的短板不是“再装一个插件”，而是**威胁建模、标准符合性矩阵、上轮发现 delta、修复 diff 独立 review、QA/CI 门禁、风险接受与退出标准**。

## 1. 事实核查：DSH 官方到底有什么

### 1.1 没有官方中央插件市场/官方索引源

- 本地 @deepseek-ai/dsh 0.2.2-rc.5 的 dsh-plugin-market README：**No index source is configured by default**（indexes 默认为空），Discover 仅在开启实验性 Custom plugin indexes 后出现，且索引源由用户自行添加。
- 官方插件索引文档 `docs/user/guide/plugin-market.md`（deepseek-ai/deepseek-harness master；本地 0.2.2-rc.5 同路径）原文：**DSH ships no index source**；用户需在 Plugins → Discover → Add index source 添加 URL；并明确 **Indexes are third-party content... DSH checks the file format but not those claims. Add only sources you trust.** 本地 `dsh-experimental-plugin-market-bundle` README 更直接：**There is no official index; Discover lists only the index sources the user adds.** `dsh-plugin-market` 文档还标注 **Unsigned indexes**。官方给出的发现路径是给插件仓库加 GitHub topic `dsh-plugin`，不是官方市场。
- 官方“Official”页不是市场，而是安装包内置的 official bundles：dsh-official-bundles 中 optional 16 个（auto-review、forge、inspector、plugin-market、ralph、voice、terminal 等）、on-demand 2 个（claude-code / codex 子代理）；**没有代码审计/安全审计技能包**。
  - dsh-experimental-auto-review 是工具调用前的安全审查（逐次 allow/deny），不是代码审计。
  - dsh-experimental-forge-bundle 是 PR/变更请求/工作树面板，不是审计。
  - dsh-experimental-plugin-market-bundle 是启用 Discover 第三方索引的开关。
- 官方技能机制（docs/subsystems/skills.md）：技能来自本地文件系统 provider（项目 .dsh/skills、项目 .agents/skills、自定义目录、~/.dsh/skills、~/.agents/skills、bundled），**DSH 不自带远程技能市场**。本会话可见的 code-review、research、tdd、diagnosing-bugs 等来自 ~/.agents/skills（Matt Pocock 工程技能包），不是官方审计产品。
- GitHub Discussion #1115（“强烈建议尽快建立官方的插件市场…”）是社区在呼吁官方建市场；评论明确“官方真该做个插件市场了”“官方还没反应过来”，讨论集中在投毒风险、provenance、安装验证、权限边界与审核机制。另有 #13161（0.2.1-rc.4 实测 Discover 始终为空、包内只有 example.com 占位 URL）、#2423（“官方还没做，社区先上了”）、#3351（社区 dshlib 以安全扫描/OSV/provenance 做可信展示，声明 certification ≠ vulnerability-free）。**官方市场尚未落地。**
- DSH 仍标注 Developer preview，README 明示会有 breaking changes；官方插件/技能生态仍在快速变化。

### 1.2 社区/第三方市场与审计相关条目（均非官方）

- **dsh.so**（https://www.dsh.so/zh/data/；FAQ 自认“它不是 DeepSeek 官方市场”，页脚“独立社区项目”）：索引 https://cdn.dsh.so/market/index.json 当前 **16,687 个条目**（站点自述全量 36,789 个；索引只收通过其沙盒安装验证 L4/L5 且结论低风险的子集，16,687 条均带 install-verified/risk-low 标签）；索引描述自己标注 **Third-party content — review before installing**；安全扫描/沙盒验证均为站点自述，DSH 不认证、索引无签名；install-verified / risk-low 不是完整审计或官方背书。其自产插件 `@dsh-so/dsh-code-security` 的 risk-low 来自同一市场，存在自审/利益冲突，应特别谨慎。
- **dshplugin.store**（https://www.dshplugin.store/）：第三方社区目录，从 GitHub topic `dsh-plugin` 同步（35,426 仓库，2026-12-05）；未见审核/签名机制说明。例如 dsh-audit（Shark00I/dsh-audit，0★，2026-10-28）是“插件审计控制台”：安装前静态审计第三方 DSH 插件、运行期监控敏感操作；审的是 **DSH 插件**，不是你的业务代码。
- **skillhub.360.com** 等社区技能站（第三方、多为可移植技能，兼容性与安全性需自行验证）：搜索 audit/review/security 可见不少方法论型审计技能，例如：
  - engineering-security-engineer（peterhdd）：STRIDE/DREAD 威胁建模、OWASP Top 10、密钥/依赖、认证授权、API/供应链安全、合规要点、事件响应，附 3 个本地脚本与 5 份参考文档；
  - fable-security（immamdouhaboammar）：只读安全审查，追踪攻击者可控输入→敏感操作，验证并校准 finding，输出带边界/前提/修复属性证据且不泄露原始密钥；
  - review-pr（warpdotdev/common-skills）：按正确性/安全/错误处理/测试质量评审本地 PR 补丁，输出含严重级/建议/行号的 review.json，并用脚本核对行号；
  - review-resolution / cr-received（sentimony）：逐条归一化 PR 评论/CI 报告，独立验证真伪与时效，分类接受/驳回/部分/延后/上报，只修有证据支持的根因，再复审——正好补“上轮 finding delta/复核”缺口；
  - dsh-attacker（vincentjiang06，2.0.3，skillhub / ClawHub）：名字像攻击工具，实际描述为**防御性静态审查**（冻结材料、核对新/旧侧证据、两互补视角、证据缺口，不执行目标）；但页面 360 安全结论为“可疑”（CONTEXTUAL_POLICY_AUTHORIZED，MEDIUM），OpenClaw 静态扫描与 VirusTotal 均未扫描，且限 DSH Desktop 0.2.3-alpha、需联网；默认不采用，除非自行审全文并接受风险；
  - technical-debt（asyrafhussin）：按代码/安全/设计/依赖/测试/性能/数据/文档/基础设施/流程 10 类做 PASS/FAIL/N/A 技术债审计并排优先级账本；
  - 另有 lots 的审计/scan 类（Auditd、network audit、SEO audit、dbt model auditor、inspirai-audit 等）多为特定领域/工具包装，按需筛选。
  这些技能是第三方可移植资产，不是 DSH 官方审核过的插件；安装/使用前审 SKILL.md 与脚本，优先只读/数据型。
- **PyPI dsh-engineering-skills 0.1.2**（第三方、MIT、Alpha、数据型 Markdown 技能包，无运行时依赖）：六个工程纪律技能（见 §2.1），其中 code-review-methodology、redundancy-and-boundary-audit、repo-analysis 与审计直接相关；PyPI 未声明源码仓库/issue 链接（未证实维护情况，且与同名 GitHub 项目易混淆）；不在 dsh.so 索引。
- 社区讨论还提及 mydsh.dev/plugins、dshbase.com/plugins 等目录，以及大量个人/小团队发布的 review、security、QA、fuzz 插件；成熟度、维护与供应链风险差异很大。

### 1.3 本机已安装的审计相关技能（未全部接入 DSH）

- DSH 可见：~/.agents/skills 下的 code-review（两轴 Standards/Spec，并行子代理，Fowler 坏味道基线）、research、diagnosing-bugs、tdd、codebase-design、improve-codebase-architecture、triage、pr 等；office 来自官方 dsh-skill-office。
- 本机 ~/.pi/agent/skills（Pi 技能，**不在 DSH 自动加载目录**，可复制/路由到 ~/.dsh/skills 或项目 .dsh/skills）：
  - cyber-skills：路由到 ~/opt/Anthropic-Cybersecurity-Skills 的 **818 个安全技能**（34 领域；MITRE ATT&CK / NIST CSF / OT-ICS / AI 安全映射）。含威胁建模（MITRE / OWASP Threat Dragon）、NIST 800-30 风险评估、IEC 62443 安全区、Modbus/SCADA 异常与命令注入检测、OT 漏洞评估、PLC 固件安全、Semgrep 自定义 SAST、AFL++、Trivy/容器/CIS 加固、SBOM/Grype/in-toto、DevSecOps 等。
  - vm-sync-audit：某 VictoriaMetrics fork 的对抗性审计技能：基线命令、关键不变量/红线、编号 finding（严重级/证据/修复/回归/commit/残留）、mutation/fuzz/e2e 验证；其“简洁审计输出 + 红线”结构可复用为项目审计 skill 模板。

## 2. 值得用的审计技能/插件短名单

> 优先级：**数据型/本地技能 > 只读 review 插件 > 任务管理型审计插件**。第三方插件会以当前 profile/agent 权限执行代码，先审后用；优先隔离 profile 试用；锁定版本/commit；看 tarball、install/prepare 脚本、依赖与网络权限。

### 2.1 方法论技能（优先采用）

| 名称 | 类型/来源 | 官方? | 价值（对应审计环节） | 风险/注意 |
|---|---|---|---|---|
| **dsh-engineering-skills 0.1.2**（PyPI；6 个 data-only SKILL.md） | 第三方技能包；可装到 ~/.dsh/skills | 否（数据型） | ① code-review-methodology：18 维/3 遍、P0–P3、8 组角度家族、E2E/迁移审查角度、通用验证清单；② redundancy-and-boundary-audit：强制先做上轮扫描 delta（Resolved/Still valid/Outdated）、可证伪重复测试、A/B/C 分类、do-not-touch；③ repo-analysis：5 阶段跨仓架构审计；④ CI 诊断、shell 安全、发布工程 | 方法论偏复杂 agent 系统，部分维度需按 SCADA/IoT 裁剪；安装前读 SKILL.md；数据型风险低 |
| **code-review**（本机 ~/.agents/skills） | 本地社区技能（Matt Pocock 工程技能包） | 否 | 固定点 diff 的**两轴审查**：Standards（仓库规范+Fowler 坏味道）与 Spec（需求/spec 符合性），双并行子代理，避免两轴互相掩盖；用于修复 diff/PR 审查 | 需要固定点与 spec；我们的项目需指定基线、把 docs/规划/协议当 spec；需配置 issue tracker |
| **cyber-skills + 818 安全技能库**（~/.pi/agent/skills，库在 ~/opt/Anthropic-Cybersecurity-Skills） | 本地技能路由+参考库 | 否（Anthropic 安全技能库） | 威胁建模、NIST 800-30、IEC 62443、OT/Modbus/SCADA 评估、Semgrep 规则、AFL++、Trivy/SBOM/in-toto、DevSecOps、CIS 加固；补“安全框架/OT 领域视角” | 含攻击性技术，仅授权资产使用；部分技能依赖商业工具需替换；当前未接入 DSH，需复制路由或手动查阅 |
| **qa-skills / dsh-qa-skills 0.6.0**（fishzjp，npm，74★） | 第三方插件/技能包（10 个测试技能 + 核心知识库） | 否 | 需求分析→测试策略→用例编写/评审→E2E/API 自动化（Playwright/API）→探索性→回归→缺陷分析；补 QA 计划、浏览器 E2E、可执行用例与回归记忆 | 先审来源/依赖（npm 无 deps）；隔离试用；流程需映射项目 |
| **vm-sync-audit**（本机 ~/.pi/agent/skills） | 本地项目专用对抗审计技能 | 否 | 简洁审计模板：基线命令、红线不变量、编号/严重级/证据/修复/回归/残留；可复制成 scada-audit / iot-audit 模板 | 针对特定 Go 项目，仅借结构 |

### 2.2 审计/Review 工作流插件（隔离 profile 评估）

| 名称 | 版本/来源/标签 | 定位 | 建议 |
|---|---|---|---|
| **@feng0531/dsh-code-review** | 0.96.3；f-e-n-g-0531/dsh-code-review；dsh.so 标 install-verified/risk-low、5–19★、周下载 10k–100k | 只读 Git/SVN 变更 review：先预览核对范围，再让当前 Agent 产出有证据的问题报告；不改代码/不提交 | 最适合 diff/提交级审查；依赖 fast-xml-parser + schemastery；隔离试用 |
| **dsh-code-security**（STARDUSTLC666） | 0.10.6；npm；dsh.so 标 install-verified/risk-low、1–4★ | 本地确定性安全扫描：代码/git diff 的漏洞、密钥、依赖风险，校验修复并导出 SARIF | 与 CI/SARIF 结合价值高；先审规则与实现；dsh.so 标签为自评 |
| **@aisecbox/dsh-audit** | 1.1.0；npm；0★ | 扫描安全问题、triage、共享 checklist、修补依赖、汇总结果 | 偏扫描/处置编排；实现未核实，先隔离试用 |
| **@jkin8010/dsh-code-review** | 0.9.7；jkin8010/dsh-code-review；零 npm 依赖，基于 alibaba/open-code-review（需外部 ocr CLI） | 改动/提交/分支/架构/模块/信息流评审 + 实时进度 + 热力图 | 功能更重、依赖外部 CLI；团队 review 工作台候选 |
| **@dsh-so/dsh-code-security** | 0.2.2；npm；0★；市场运营方 dsh.so 自产 | 进程级 Gate + 会话进入 profile 的代码扫描 | **市场自产插件，risk-low 来自同一市场（自审冲突）**；不建议作为独立审计依据，需独立复核 |
| **dsh-code-audit** | 0.7.1；mlf519/dsh-code-audit；9★ | 任务化安全代码审计：按漏洞提示词或审计 Skill 驱动 Agent，跟踪进度/漏洞/轨迹并导出审计报告；依赖 node-unrar-js | 与“审计任务化+报告”最接近；项目年轻，先试用并审代码 |
| **dsh-doublecheck** | 0.9.44；PerryLink/dsh-doublecheck；63★ | 交付前质量门禁：grill 需求、测试实现、delivery-proof/delivery-review/red-green-tdd，给出 deliverable/rework 结论 | 与“放行/退出标准”契合；先借技能思想再决定装插件 |
| **dsh-security-pack** | 3.0.5；PerryLink/dsh-security-pack；3★ | 8 个双语安全审计技能 + plugin_vet 安装前供应链校验 | 参考其技能清单/plugin_vet；成熟度低，审后使用 |
| **dsh-safe-anything** | 0.1.4；Fanqi89/dsh-safe-anything；20–99★ | MCP 工具检查代码、密钥、云/移动配置、脆弱依赖、不安全 AI Agent 配置 | 补充扫描器；覆盖面需验证，不替代 Semgrep/OSV/Trivy |
| **dsh-fuzz** | 0.1.0；rannyrjjy/dsh-fuzz | 差分 fuzz 与逻辑越权测试规划/执行/判定，默认只读 | 思路可借，版本太新；常规 fuzz 用 cargo-fuzz/proptest/AFL++ 进 CI |

### 2.3 插件供应链自审（安装任何第三方插件之前）

- **dsh-audit**（Shark00I/dsh-audit，dshplugin.store；dsh.so 索引名 dsh-audit-2，Git commit 分发，0★）：安装前静态审计插件（数据目的地、命令执行、凭据、自启动、出站、install 脚本，S–D 评分）+ 运行期敏感操作监控；作者声明只读文本、不导入/不执行/不解包，但“不审计自身”；未独立核验源码。
- **dsh-plugin-vet**（0.5.40）、**dsh-sentinel-scanner**（0.4.4）、**dsh-trust-check**（0.2.8）、**dsh-plugin-sentinel**（0.1.0）、**dsh-plugin-trustlens**（0.1.0）：静态扫描/能力披露/风险评分/LLM 审计，成熟度不一；不能代替人工看源码。
- 社区讨论里的验证基线可借鉴：递归查 bundle 清单（monorepo 子包）、fresh-profile 安装、静态扫描四类（硬编码密钥/危险命令/数据外传回调/越权权限）、绑定不可变版本/commit、权限边界声明、兼容范围、安全报告入口、可撤回机制。核心：**provenance 与权限边界先于评分/推荐**。社区实践还有 dshbase.com/plugins、dsh-vet（A–F 评级/开放报告契约）、dshlib（CHA2A L0–L4）等，均为第三方，未独立复验。
- **名称/scope 陷阱**：索引中 @deepseek-ai/dsh-client-skill-security-inspector 看似官方，但 npm 无此包（404）、本地 DSH 安装包与 dsh-official-bundles 清单均无此包，仓库作者为 kakapengta；不能按 @deepseek-ai/ scope 判定官方。

### 2.4 不建议/需避免误用

- dsh-experimental-auto-review：官方但只是 tool-call 安全审查，不是审计技能。
- dsh-audit：审 DSH 插件，不是业务代码审计。
- dsh-secure-audit：审 DSH prompt 注入、中文 PII、配置脱敏，不是代码审计。
- dsh-security（npm 占位包）与 id7869/dsh-security（codex-security 流程重建，0.1.1、2★）同名不同物；前者只是预留名，别装错。
- 名为 dsh-code-review 的 awesome-deepseek-harness 是资源列表，不是 review 工具。
- @dhicoc/dsh-reverse-skill、HTB 渗透技能包等属攻击/逆向/安全研究，仅授权场景使用，不能替代日常审计；dsh-attacker 名字有误导，实际是防御性静态 review（见 §1.2），但 skillhub 页面显示 360 安全结论为“可疑”（CONTEXTUAL_POLICY_AUTHORIZED，MEDIUM），OpenClaw 静态扫描与 VirusTotal 均未扫描，且限 DSH Desktop 0.2.3-alpha、需联网，**默认不采用**，除非自行审全文并接受风险。
- 不要因 dsh.so 标了 install-verified/risk-low 就无条件信任：它是第三方验证，索引自身声明第三方内容、安装前自行确认；供应链接管、脚本与权限仍需人工/隔离验证。

## 3. 对比：我们的审计流程哪里强、哪里不够

### 3.1 已经做得好的（应保留）

1. **多代理并行 + 独立验证**：4 个专题 agent + 干净 HEAD 独立 verify；红→绿；降低自我确认偏差。
2. **codegraph 深度使用**：SCC/自环/未解析调用/入口可达/跨 crate/路由映射，并识别其假阳性（同名方法、宏、generate_handler! 未建模）。
3. **动态与真实环境**：真实 Mosquitto/nginx/PKI/Modbus/真实二进制、参考实现（lib60870/c104/asyncua/pymodbus）、4 万解析输入+5000 畸形 ASDU、并发探针、OS 完整重建 + 容器 verify/firstboot/RAUC。
4. **证据与文档闭环**：file:line、测试、日志、子报告、KNOWN_LIMITATIONS、升级/回退注意、CHANGELOG；每轮修复有回归。
5. **领域覆盖广**：代码/测试/UI/Tauri/OS/脚本/依赖/文档/协议；SCADA 修 11 高危，IoT 第二轮修 3 高危 + 19 中危（另有第一轮），合计 40+ 中危与大量低危/加固项。
6. **不迷信工具**：对 codegraph 死代码/重复实现做人工/文本复核；对 OSV 告警做可达性分析（webpki 错误类型 vs 实际 TLS）。

### 3.2 对照技能后暴露的不足（按影响排序）

| # | 不足 | 我们审计中的证据 | 可借用技能/方法 | 建议动作 |
|---|---|---|---|---|
| 1 | **没有威胁建模/风险模型阶段**，依赖审阅者经验 | 高危 sudoers 提权、登录限速 TOCTOU、data.ext4 布局、共享 machine-id/SSH host key 等靠逐文件扫描发现，非攻击面推演；缺 assets/trust boundary/abuse case/attack tree | cyber-skills：MITRE ATT&CK / OWASP Threat Dragon、NIST 800-30、IEC 62443；dsh-engineering-skills 的 Security/Governance 维度 | Phase 0 产出资产清单、信任边界图、STRIDE/攻击面表、ICS 分区与远程维护滥用用例、风险评分准则；finding 回填攻击面/风险 |
| 2 | **标准/规范符合性没有条款级可追踪矩阵** | IEC104/IEC102/Modbus/OPC UA 做了参考实现互通与边界测试，但没有把“标准条款/规划需求→测试/证据”映射；非标边界散落报告 | research（一手标准/文档）+ code-review 的 Spec 轴；cyber-skills 的 IEC 62443/OT 评估 | 建 requirements→test→evidence 矩阵（IEC 60870-5-104/102、Modbus、OPC UA、ASVS、IEC 62443、内部规划），标 Verified/Partial/Not tested/N/A |
| 3 | **上轮 finding 的 delta 与已接受风险登记缺失** | A-04→E-11、A-12→E-08、A-13→O-04、O-11→O-18：部分修复/残余下轮才暴露；KNOWN 里边界与缺陷混列；无 owner/期限/接受签字 | redundancy-and-boundary-audit 的 **Step 0：上轮扫描逐条 Resolved/Still valid/Outdated**；code-review-methodology 的 fixed/unfixed 跟踪 | 建 AUDIT_STATUS 表：ID/严重级/状态（已修/仍有效/已接受/过时）/证据 commit/owner/期限/验证方式；每次审计先做 delta；接受风险书面签字 |
| 4 | **修复 diff 缺独立双轴 review** | O-18 是 lead 复跑 OS 构建时才发现并修复的 os-build 证据归档 pipefail/SIGPIPE 缺陷（旧 evidence 尾部截断根因之一，说明既有修复未覆盖该路径）；A-13 等待范围只覆盖 CA；selftest/realstack 假断言长期“通过” | code-review（Standards/Spec 两轴并行子代理）；code-review-methodology（P0–P3、通用验证清单、多角度） | 每个修复 commit/PR 必须由非作者做两轴 review；清单核查“是否遗漏同类路径/是否引入新失败模式/回归测试是否真能红”；全量审计不能替代 diff review |
| 5 | **测试质量/E2E/迁移审查不足**（测试通过≠测试有效） | broker-selftest e7c 锁路径查错恒真、realstack 脱敏断言被后续 grep 掩盖、verify 探针断言 bug、A-13 同秒边界；无浏览器 E2E；DB v14→v15/config 历史/OS 产物迁移缺系统角度 | code-review-methodology 的 E2E/LLM 测试审查角度（DOM selector 对照源码、默认开关、响应收集、环境依赖）与迁移审查角度（数量对账、重跑幂等、字段完整性、路径穿越）；qa-skills | 增加“测试有效性审查”：grep 断言对象/selector、故意破坏验证断言会红、迁移做 source/target count + 重跑幂等 + 抽样；补 Playwright/API 用例与 QA 回归记忆 |
| 6 | **多角度迭代不足**：各 agent 大范围扫，迁移/兼容/错误恢复/数据流/E2E 测试本身覆盖不均 | 某些领域靠个别 agent 深度；跨维度关联（Security+Governance+Runtime）少 | code-review-methodology 的 8 个 angle families、一次只查一个 family、Review→Fix→Repeat ×N；Cross-Dimension Correlation | 固定角度轮次清单（架构/数据流/安全/并发/兼容/错误处理/测试质量/代码质量/迁移/E2E），每轮聚焦一组；跨维度重复问题升级为架构问题 |
| 7 | **QA/浏览器/DAST 缺口** | 前端/管理页/告警页主要靠 HTTP 断言与 vitest（SCADA 前端 174 通过）；无 Playwright 浏览器 E2E、无 DAST/ZAP、无视觉/无障碍/真实用户流 | qa-skills；cyber-skills 的 OWASP ZAP/DAST、RESTler API fuzz | 补浏览器 E2E 与 API 负向用例（登录/改密/告警/任务/配置下发/回滚），临时探针沉淀为可复跑套件；前端安全测试进 CI |
| 8 | **fuzz/属性测试深度不足** | 随机帧 20k/40k、HTTP 边界、SNTP 随机包；没有 coverage-guided（AFL++/cargo-fuzz/proptest）、无 corpus/differential fuzz、无 fuzz 进 CI；Modbus/FT1.2 状态机未做属性/模型测试 | cyber-skills 的 AFL++/RESTler/fuzz-in-CI；dsh-fuzz 的差分/越权 fuzz 思路 | cargo-fuzz/proptest + corpus；协议编解码/状态机属性测试；CI 定时 fuzz；崩溃/差异自动建单 |
| 9 | **审计没固化成 CI/DevSecOps 门禁** | 一次性脚本与临时日志；CI 仅部分 clippy，缺 realstack/qemu/OS 构建/OSV/semgrep/shellcheck/镜像扫描；IoT CI action 标签可变、clippy 仅子集；审计完仍会漂移 | cyber-skills：DevSecOps、Semgrep 自定义 SAST、Trivy、SBOM/Grype/in-toto、CIS 加固；dsh-doublecheck 的 delivery gate | 现有审计脚本变 CI job：fmt/clippy/test/realstack/qemu/OS build/shellcheck/OSV/依赖/secret/SBOM/镜像扫描；PR 必过门禁；发布出 SBOM+签名/provenance |
| 10 | **架构/冗余/边界审计未形成机制** | codegraph 列 18/44/78 个死候选、双实现清单（verify_down_task_signature 等）；部分只记录不处理；没有“上轮扫描 delta/do-not-touch/可证伪重复测试”；无架构可维护性度量 | redundancy-and-boundary-audit（Step 0、A/B/C、do-not-touch、grep 验收）；repo-analysis；codebase-design/improve-codebase-architecture | 单独做架构/冗余审计（不混入安全审计）；建 do-not-touch 与 A/B/C 清单；跨仓（SCADA/IoT）共享协议/工具盘点，决定抽取或明确分家 |
| 11 | **finding 管理/退出标准/报告可消费性不足** | 子报告 40–70KB；High/Medium/Low 混入 Low/文档/测试项；无统一 P0–P3、owner、工作量、接受人、机器可读清单；审计何时停靠讨论而非事先定义 | code-review-methodology 的 P0–P3/热力图/fixed-unfixed；NIST 800-30/风险登记；dsh-doublecheck 的 deliverable vs rework | 统一 finding schema（JSON/SARIF + 一页 dashboard）、P0–P3/业务影响、owner/期限/接受状态；审计前书面定退出标准（0 open High；Medium 全修或有签字接受；余项进 backlog） |
| 12 | **缺外部独立验证/合规审计** | 两轮均为同一模型/团队内部多代理；虽有干净 HEAD 独立验证，但不是第三方渗透/OT 评估/认证；无真实硬件/现场验证 | 外部渗透测试、OT 安全评估、IEC 62443/ASVS 差距评估；cyber-skills 的 NIST/IEC/合规清单 | 发布前一次外部独立评估/渗透（Web 管理面、远程运维、OS 镜像/RAUC/供应链）；真机+7 天试点作为独立门禁 |
| 13 | **技能“知道但未用”** | 本机已有 code-review、cyber-skills、research、diagnosing-bugs、tdd、vm-sync-audit，但本轮审计没有显式加载这些技能；更多靠临场流程 | 把技能纳入审计 SOP；项目内 .agents/skills 共享 | 编写项目专用 scada-audit / iot-audit 技能（Phase 0–8 + 清单 + 输出 schema）；要求审计 agent 启动时加载相关技能；技能随仓库版本化 |

### 3.3 技能不能替代的部分（避免盲从）

- 社区审计技能多面向 Python/JS/Agent 系统，**不会自动懂** IEC 60870-5-104/102 的 STARTDT/FCB/IOA 方言、Modbus RTU 回显、RAUC A/B、RK3506 firstboot、4G/RS485 现场；这些必须靠自己的协议/OS 领域知识和参考实现互通。
- 第三方插件/技能可被投毒、可 prompt 注入、可要求宽权限；大量 0–10★ 新插件无长期维护证据；不要因为“市场/标签”免审。
- 方法论技能能减少漏项/重复，但不能把未知未知清零；**现场试点、渗透、真实硬件浸泡**仍是最终门禁。
- dsh.so 的 install-verified/risk-low 是第三方验证标签，不等于完整安全审计或官方背书；DSH 官方明确第三方索引仅格式校验。
- 部分安全技能依赖商业产品（Claroty、Cellebrite 等）；我们只有开源工具链（Semgrep/OSV/Trivy/AFL++/ZAP/Playwright 等），应按“方法/检查项”迁移而非照搬工具命令。

## 4. 建议落地路线

### 4.1 立即（0–1 周，低成本、无第三方运行时代码）

> **已落地（2026-12-17）**：本仓新增 [docs/AUDIT_SOP.md](AUDIT_SOP.md)、项目技能 .agents/skills/scada-audit/SKILL.md，以及实际台账 [docs/audit/AUDIT_STATUS.md](audit/AUDIT_STATUS.md) 与 [docs/audit/ACCEPTED_RISKS.md](audit/ACCEPTED_RISKS.md)（SCADA：66 行状态表，Resolved 48/Accepted 14/Outdated 3/Field 1）；IoT 仓库同步 SOP、.agents/skills/iot-audit/SKILL.md、台账与接受风险（IOT-A+IOT2+V2 共 61 行，Resolved 57/Accepted 4；另 Field 1）。delta 确认生产代码自审计提交后无漂移、回归通过、Open High=0；未修项与现场门禁全部登记并待签字/验收。并已继续落地第 3 项：docs/audit/THREAT_MODEL.md、docs/audit/CONFORMANCE_MATRIX.md、scripts/check-audit-docs.py、scripts/audit-gate.sh、.cargo/audit.toml、.github/workflows 门禁与 dependabot/action SHA pin。后续补 OSV/SBOM/DAST/浏览器 E2E/外部评估与重型 CI。

1. **采用 dsh-engineering-skills 的 3 个核心方法**：code-review-methodology、redundancy-and-boundary-audit、repo-analysis 加入项目 .agents/skills 或 ~/.dsh/skills（数据型；先读源；可解包后手工复制 SKILL.md，避免不必要安装）。
2. **每个修复 PR/commit 走 code-review 两轴**：Standards（仓库规范+坏味道）与 Spec（需求/协议）双并行子代理；固定点=上次审计/修复前 commit；Spec 来源=docs/AUDIT、IOT_PROTOCOL、计划文档。
3. **建“审计状态/接受风险”表**：把 AUDIT_2026-12-17 与 AUDIT_2026-12-16 的 IOT-A/IOT2/SCADA 编号逐条标 Resolved/Still valid/Outdated/Accepted；每次新审计先做 delta；接受项需 owner、期限、缓解与验证方式。
4. **把测试有效性纳入审计**：关键断言做“故意破坏→必须红”检查；核对测试 selector/路径/锁文件与实现一致；E2E 与迁移按 code-review-methodology 的角度逐项过。
5. **写项目专用审计技能**（scada-audit / iot-audit）：基于 vm-sync-audit 的紧凑结构 + 本文 Phase 0–8；放两个仓库 .agents/skills 并版本化。

### 4.2 短期（1–2 周，补框架与 CI）

1. **威胁建模**：两个项目各做一份威胁模型（资产/信任边界/STRIDE/远程维护滥用/IEC 62443 分区/固件与供应链），从 cyber-skills 加载对应技能作清单；产出与审计 finding 双向映射。
2. **标准/需求矩阵**：IEC104/IEC102/Modbus/OPC UA/ASVS/IEC 62443/内部计划 → 测试/证据；缺口显式列 Not tested。
3. **CI 门禁**：semgrep、OSV/cargo-audit、secret scan、shellcheck、fmt/clippy、test、realstack/qemu、OS build、SBOM/Trivy 镜像扫描；PR 阻断 High；定期 fuzz/AFL++。参考 cyber-skills 的 DevSecOps/SAST/Trivy/SBOM/in-toto 技能。
4. **QA 计划**：引入 qa-skills 思路，补 Playwright 浏览器 E2E（登录/改密/告警/任务/配置回滚/实时页）、API 负向、探索性测试与回归记忆；执行证据入库。
5. **依赖/插件准入**：任何 DSH 插件/技能安装前用 dsh-audit / plugin_vet 或人工审 tarball、install 脚本、依赖、权限；锁版本；隔离 profile；prefer data-only skills。

### 4.3 发布前（门禁）

1. 外部独立评估/渗透（Web 管理面、远程任务/配置、OS 镜像/RAUC/供应链、OT 协议边界）。
2. 真机 firstboot/RAUC 写槽回退/4G/RS485/断电/7 天浸泡/备份恢复演练。
3. 按事先定义的退出标准签字：0 open High；Medium 全部修复或有接受记录；Low 进 backlog；Accepted 清单冻结并有人负责；之后进入季度/新增面审计，而不是再来一轮全量。

## 5. 来源与证据

### 5.1 DSH/官方
- 本地 @deepseek-ai/dsh 0.2.2-rc.5：node_modules/@deepseek-ai/dsh-plugin-market/README.md（indexes 默认空、Discover 实验性、远端方法）、dsh-experimental-plugin-market-bundle/README.md、dsh-experimental-auto-review/README.md、dsh-official-bundles/src/bundles.ts（OPTIONAL/ON_DEMAND 列表）、docs/subsystems/skills.md（本地技能根与 rank）。
- 官方仓库：https://github.com/deepseek-ai/deepseek-harness （README：open-source、developer preview、breaking changes）；插件索引文档（DSH ships no index source; third-party content；调研抓取保存于 /tmp/audit-skills-research/raw/gh-plugin-market.md）；官方文档站 https://deepseek-harness.github.io/deepseek-harness/ 。
- 官方文档：docs/user/guide/plugin-market.md（https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/guide/plugin-market.md）与本地 0.2.2-rc.5 同路径；dsh-plugin-market / dsh-experimental-plugin-market-bundle / dsh-experimental-auto-review / dsh-official-bundles / docs/subsystems/skills.md。
- GitHub Discussions：#1115（https://github.com/deepseek-ai/deepseek-harness/discussions/1115，30 评论）、#13161、#2423、#3351；官方 README 的 dsh-plugin topic。

### 5.2 社区/第三方（非官方）
- dsh.so 数据接口：https://www.dsh.so/zh/data/ ；市场索引：https://cdn.dsh.so/market/index.json （16,687 条；title/description 明示第三方案件、安装前自行确认；站点声明与 DeepSeek 无隶属关系）。
- dshplugin.store / dsh-audit：https://www.dshplugin.store/plugin/Shark00I/dsh-audit 。
- skillhub（360 社区技能站）：https://skillhub.360.com/ ；检索结果与原始 JSON 保存在 /tmp/audit-skills-research/raw/skillhub-*.json（engineering-security-engineer、fable-security、review-pr、review-resolution、dsh-attacker、technical-debt 等，均为第三方可移植技能，非 DSH 官方审核；dsh-attacker 页面安全结论“可疑”，见 §2.4）。
- dsh.so FAQ/首页（独立社区项目、36,789 总量/35,592 扫描自述）；dshplugin.store/catalog/list.json（35,426 条，2026-12-05）；skillhub 搜索 API。
- 调研子报告：[docs/audit-2026-12-17/dsh-market-audit-skills.md](audit-2026-12-17/dsh-market-audit-skills.md)（264 行，含来源清单、原文短引用、未证实项与对比表；原始抓取仍在 /tmp/audit-skills-research/）。
- PyPI dsh-engineering-skills：https://pypi.org/project/dsh-engineering-skills/0.1.2/ （6 skills；wheel 实读 code-review-methodology 等 SKILL.md）。
- npm 元数据（2026-12-17 查询）：@feng0531/dsh-code-review 0.96.3、@jkin8010/dsh-code-review 0.9.7、dsh-code-audit 0.7.1、dsh-doublecheck 0.9.44、dsh-qa-skills 0.6.0；dsh.so 索引中的 install-verified/risk-low 标签。
- 本机技能：/home/wjl/.agents/skills/code-review/SKILL.md 等；/home/wjl/.pi/agent/skills/cyber-skills/SKILL.md、vm-sync-audit/SKILL.md；/home/wjl/opt/Anthropic-Cybersecurity-Skills/index.json（818 skills）。
- 本研究原始记录：/tmp/audit-skills-research/（dsh-so-index.json、eng-skills/、raw/、调研子报告 dsh-market-audit-skills.md）。

### 5.3 我们自己的审计材料
- SCADA：docs/AUDIT_2026-12-17.md、docs/audit-2026-12-17/{iec104,legacy-protocols,scada-concurrency,static-codegraph,lead-notes}.md；docs/AUDIT_2026-12.md。
- IoT：docs/AUDIT_2026-12-17.md、docs/audit-2026-12-17/{cloud,edge,os,verify}.md；docs/AUDIT_2026-12-16.md。
- 关键证据：SCADA 564 passed/0 failed/7 ignored、前端 174、lib60870 互通、4 万解析输入；IoT 312/312、真实栈 77/77、OS 重建 verify 81/0、firstboot 49+33+26；以及本轮 partial-fix 链与假断言案例（见 §3.2）。

> 说明：本文为流程改进建议，不修改任何代码/审计结论；研究代理原始笔记与上述第三方链接内容为外部资料，已按“第三方/未证实”标注，采纳前请结合官方仓库与项目实际复核。

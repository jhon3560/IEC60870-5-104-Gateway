# DSH 插件市场 / 技能生态中的代码审计、安全审计与 Review 调研

- 调研时间：2026-12-17（Asia/Irkutsk；dsh.so 页面数据时间戳为 2026-12-16，dshplugin.store 同步时间为 2026-12-05）
- 本机 DSH：`@deepseek-ai/dsh@0.2.2-rc.5`，安装路径 `/home/wjl/.local/share/pi-node/node-v24.23.0-linux-x64/lib/node_modules/@deepseek-ai/dsh`（只读）
- 证据分级：**【一手核实】**=本地官方包源码/文档、官方仓库 API 原文、页面/API 原始数据；**【第三方自述】**=市场或作者自述、未独立验证；**【未证实】**=无法从原始来源确认。
- 本笔记只做事实收集；未安装任何第三方插件，未修改 `/home/wjl/scada` 或 `/home/wjl/iot-gateway`。

## 0. 结论摘要

1. **截至 2026-12-17，DSH 没有官方中央插件市场，也没有官方索引源（official index）。** 官方仓库 `master` 文档与本地 0.2.2-rc.5 包文档都明确写着 "DSH ships no index source"；随包分发的 Discover（发现）只是"读取用户自行添加的第三方索引"的实验性功能，DSH 只校验索引格式，不审核、签名或背书插件。
2. **"Official 插件列表" ≠ 市场。** 它指 `dsh-official-bundles` 编译进安装包的官方 bundle 清单（可选/按需官方包）。该清单里**没有**代码审计、安全审计或代码 Review 插件；与 Review 有关的官方项只有实验性的 `dsh-experimental-auto-review`，而它是**工具调用前的权限/风险复核**，不是代码审计。`dsh-experimental-plugin-market-bundle` 也只是给"自定义索引"打开 Discover 的官方实验 bundle。
3. **dsh.so 是第三方独立市场，不是官方市场。** 它自述 "DSH.SO Install-Verified & Security-Audited Plugin Market"，索引仅收录通过其沙盒安装验证（L4/L5）且安全结论为低风险的条目（当前索引 16,687 条，全部带 `install-verified` + `risk-low` 标签；站点自述共收录 36,789 个插件）。其 FAQ 自己写明"它不是 DeepSeek 官方市场"；其安全扫描与验证均为站点自述的自动化流程，DSH 侧不验证、不签名。
4. **dshplugin.store 是第三方社区目录**，从 GitHub topic `dsh-plugin` 同步（35,426 个仓库，2026-12-05 同步），核心是仓库索引 + README 展示；页面未见审核或签名机制说明。用户指定的 `Shark00I/dsh-audit` 在此有页面（0 star，2026-10-28 创建/更新），实际是**插件安装前静态审计 + 运行时监控的审计控制台**，不是代码审计。
5. **skillhub.360.com 是 360 的第三方技能平台**（108,468 个技能，来源含社区上传与 ClawHub）。其中 `vincentjiang06/dsh-attacker` 是面向 DSH Desktop 的**静态 Review 技能**（两个互补视角、证据核对、只读取不执行目标），不是 DSH 插件；页面显示 360 安全结论为"可疑"（CONTEXTUAL_POLICY_AUTHORIZED，置信度 MEDIUM），且 OpenClaw 静态源码扫描与 VirusTotal 均标注"未扫描"。
6. **PyPI `dsh-engineering-skills` 是第三方方法论技能包**（6 个 SKILL.md，含 18 维 3 遍 code review 与 redundancy/boundary audit），不是 DSH 插件 bundle，MIT，v0.1.2；通过 `pip install` + `dsh-engineering-skills install ~/.dsh/skills` 或直接复制到 `~/.dsh/skills` 使用。它提供的是真实审计方法/流程，而不是只包装扫描器；PyPI 元数据未声明源码仓库（【未证实】）。
7. **官方仓库讨论 #1115 正是"要求建立官方插件市场 + 安全规范"的集中诉求**（2026-08-14，30 条评论）。讨论中已出现社区验证实践与工具（dshbase 实机验证 1,777 个插件、dsh-vet 审计 CLI/report contract 等），并反复提醒不要轻信非官方市场；后续 #13161（2026-11-13，0 评论）实测 0.2.1-rc.4 的 Discover 始终为空、包内唯一 URL 是 `example.com/index.json` 占位符；#2423 亦写明"官方还没做，社区先上了"。
8. **真正提供"审计方法/流程"的多为 skill/skill pack 或带规则+工作流的插件；大量 "security/audit" 条目其实是审批、密钥、权限、运行时防护类 guard，或只做扫描器包装。** 第三方市场的 `install-verified`/`risk-low` 是市场自己的标签，不是官方认证；不要在报告中把它们当作独立安全结论。

## 1. 官方事实：有没有官方中央插件市场/索引源？

### 1.1 官方文档与本地包原文

| 来源 | 原文（短引用） | 说明 |
|---|---|---|
| 官方仓库 `docs/user/guide/plugin-market.md`（`master`，2026-12-17 通过 GitHub API 读取）与本地 0.2.2-rc.5 同路径文档 | "DSH ships no index source. Select **Discover**, choose **Add index source**, and enter the URL of an index file." / "打开**插件**，在**实验性插件**下找到**自定义插件索引**并打开开关……DSH 不内置任何索引源。" | 官方插件索引指南明确：无内置索引源，需用户自行添加。 |
| 同上，第 34 行 | "Indexes are third-party content. An index chooses each plugin's title, description, icon, author, and source; DSH checks the file format but not those claims. Add only sources you trust, and check the source in the confirmation before installing." / "索引是第三方内容……DSH 检查文件格式，但不验证这些声明。" | 官方只做格式校验，不做背书信审。 |
| 本地 `dsh-experimental-plugin-market-bundle/README.md` | "There is no official index; Discover lists only the index sources the user adds." / "目前没有官方插件索引；发现标签页只列出用户添加的索引源。" | 最直接的一句话证据。 |
| 本地 `dsh-plugin-market/README.md` | "No index source is configured by default, so the Host sends no index request until a user adds one."；Known Limitations: "**Unsigned indexes** — index content, including a Git entry's name and version, is the index's claim; the installed manifest decides what is installed." | 默认 `indexes: []`；索引**未签名**；安装以 manifest 为准。 |
| 本地 `docs/subsystems/skills.md` | 本地 skill 发现优先级包含 `<projectRoot>/.dsh/skills`、`<projectRoot>/.agents/skills`、`<dshHome>/skills`、`<agentsHome>/skills` 等；"The local provider does not synthesize built-in system skills; deployments supply packaged skills through configured bundled roots or dedicated providers." | 技能可按本地目录/打包 provider 加载；并非有统一官方技能市场。 |
| 官方仓库 README | "Add the `dsh-plugin` topic to your plugin repository for discoverability." | 官方给出的"发现"路径是 GitHub topic，不是官方市场。 |

> 说明：官方仓库 `master` 的 `docs/user/guide/plugin-market.md` 在 2026-12-17 读取时与本地 0.2.2-rc.5 文档一致；官方仓库元数据：`pushed_at = 2026-12-16T08:21:56Z`，`default_branch = master`（GitHub API）。本地包版本 `0.2.2-rc.5`（`package.json`）。

### 1.2 "Official 插件列表"究竟是什么

- `@deepseek-ai/dsh-official-bundles` 是**安装方持有的静态清单**：`PROFILE_TEMPLATES`、`OPTIONAL_BUNDLES`、`ON_DEMAND_BUNDLES` 等（`src/bundles.ts`）。`dsh-plugin-manager/README.md` 明确："`listBundles` marks shipped optional bundles and on-demand catalog entries as `official`, independently of package installation."；"Official bundles follow the DSH version and are not listed"。
- `OPTIONAL_BUNDLES`（16 项）中与 Review/市场相关的只有：
  - `@deepseek-ai/dsh-experimental-auto-review`：官方实验性可选 bundle；在每次原生/PTC 工具调用前用当前模型做风险审查，"Auto review is experimental: it can allow unsafe actions, deny useful work, and spend additional tokens." 它是**操作安全/权限复核**，不是代码审计。
  - `@deepseek-ai/dsh-experimental-plugin-market-bundle`：启用自定义插件索引（Discover）的官方实验 bundle，默认关闭。
- `ON_DEMAND_BUNDLES` 只有 `@deepseek-ai/dsh-subagent-claude-code` 与 `@deepseek-ai/dsh-subagent-codex`。**官方清单中没有代码审计、安全审计或代码 Review 专用插件。**
- Web 插件页的 "Official" 表达见 `dsh-client-ui-plugin-manager/README.md`："It explains that this page configures official plugins and installs or manages other plugins"；**它不是市场页**，而是本机官方可选 bundle 与已安装 bundle 的管理页。
- 本会话技能目录里的 `code-review` 等技能来自 `/home/wjl/.agents/skills`（用户级 `user-agents` 本地技能目录），不是官方包内置或官方市场条目；按 `docs/subsystems/skills.md`，`user-agents` 是本地发现源之一。其内容/来源未在本次核验（【未证实】是否与任何社区技能包同源）。

### 1.3 官方仓库讨论中的直接证据

- **#1115**「强烈建议尽快建立官方的插件市场，做好标准和安全规范，并有审核奖励等机制」：2026-08-14 由 @Re13orn 发起，Ideas 分类，30 条评论，截至读取仍为 open。正文："官方需要尽快建立官方的插件市场，不仅是做好标准和规范，安全问题也是重中之重，严格审核插件投毒……"。评论中：
  - @CHENyiru3："好多发帖子说自己建立了什么市场，什么交流群，我是建议大家一概不要轻信。还是等官方运营吧"。
  - @labmimors 建议先标准化 provenance（源码仓库、不可变版本/sha256、权限边界、兼容 dsh 版本、维护者身份、安全报告入口），并提出"开放收录、机器验收、人工抽检、风险分级、随时撤回"五层。
  - @ylwl1997（dshbase 维护者）："在 dsh 0.1.0-rc.6 上真机验证了 1,777 个社区插件（1,580 个通过装/载/跑三级测试）"，并建议官方制定可复用安全扫描基线；其验证清单与扫描规则开源在 dshbase.com/plugins。
  - @rogerdigital 发布 dsh-vet（安装前安全审计 CLI，A–F 评级，开放报告契约 `dsh-vet/v1`；后续到 0.4.0），称"官方市场仍是正确的长期答案；在那之前，希望它能让'该不该装这个插件'有一个可共享的依据"。
  - 所读取的 30 条评论中未见官方维护者给出市场排期或承诺（身份未逐一核验，仅就评论内容观察）。
- **#13161**「需要一个可信赖的官方插件市场：现在没有可信入口、发现成本高、质量靠运气」：2026-11-13，0 评论。正文实测（0.2.1-rc.4）："官方随包分发了 `dsh-plugin-market` 和完整的 `format: 1` 校验器，但 `indexes` 默认为空，包内唯一出现的 URL 是 `https://example.com/index.json` 这个占位符。装入 `experimental-plugin-market-bundle` 后，「设置 → 插件 → 发现」始终是空的。"；又称社区索引 "属于第三方，可信度也不由官方保证"。
- **#2423**（dsh-hub.cc 社区插件商店，2026-08-16）：评论指出 "4000+ 插件的插件商店上线——#1825'插件市场'的社区落地版（官方还没做，社区先上了）"。
- **#3351**（2026-08-19）：社区实验 dshlib，"the community has called for plugin security and provenance (e.g. #1115)"；以 CHA2A L0–L4、安全扫描、OSV 依赖漏洞等做可信展示，并声明 "certification ≠ vulnerability-free" / "trustworthy ≠ vulnerability-free"。

**判定（已核实）：DSH 无官方中央市场、无官方索引源；"Official" 只是安装包自带的官方 bundle 清单，不是市场。** 任何声称"官方市场/官方源"的站点、文案或插件，都需要以官方包与官方文档为准另行核实。

## 2. 三类入口对照

| 层级 | 是什么 | 官方/第三方 | 审核/签名/验证 | 代码审计/Review 供给 |
|---|---|---|---|---|
| 内置 Official 插件列表（`dsh-official-bundles`） | 编译进安装包的官方 bundle 清单：profile 模板、可选（Experimental）、按需官方包 | **官方**（安装方持有） | 随 DSH 版本发布；不是开放市场 | **无**代码审计插件；只有 `dsh-experimental-auto-review`（权限/操作复核，实验性） |
| 实验性自定义插件索引（Discover） | 官方提供的实验功能：用户自行添加 format 1 索引 URL，浏览/搜索/安装 | 功能官方，**索引源与内容为第三方** | DSH 仅校验格式；**索引未签名**，不审计插件内容；安装前有确认框 | 取决于用户添加的索引（如 dsh.so 等） |
| 社区第三方索引/市场/目录 | dsh.so、dshplugin.store、dsh-hub.cc、dshlib、skillhub.360.com 等 | **第三方，非官方** | 各站自定：自动扫描/沙盒安装实测/仅同步 GitHub topic/无声明；均非 DSH 官方认证或签名 | 见下文章节 |

## 3. 第三方市场与技能来源事实

### 3.1 dsh.so（DSH.SO 插件市场）

- **性质**：独立社区项目。页脚："© 2026 dsh.so — 独立社区项目。" FAQ 原文："它不是 DeepSeek 官方市场——不收费、不做交易、不评分，也不托管插件代码；插件仍由作者发布，安装指向官方或作者声明的来源。" 因此它是**第三方市场**；站点文案中的"与官方源并存"与 DSH 官方文档"DSH ships no index source"矛盾，不应据此认为官方存在索引源（【未证实/与官方文档不符】）。
- **索引（format 1）**：`https://cdn.dsh.so/market/index.json`（另有 `top-rank.json` 榜单源）。2026-12-17 下载：
  - HTTP 200，Content-Length 12,899,751，Last-Modified 2026-12-16 07:15:44 GMT。
  - `format: 1`，标题 "DSH.SO Install-Verified & Security-Audited Plugin Market"；描述明确："Third-party content — review before installing." / "第三方内容，安装前请自行确认。"
  - 索引含 **16,687** 个插件；16,687/16,687 都带 `install-verified` 与 `risk-low` 标签（本次统计）。索引含 16 个分类（含 `security`、`dev`）。
  - 站点自述总量为 **36,789** 个插件；数据接口页说明全量市场源"只收当前 dsh 版本安装验证通过且安全档确认为低风险 的组合包；critical / medium / 未审计与装不上的条目一律排除"，因此索引是筛选后的子集，不是站点全量。
- **其自述的验证/安全方法（第三方自述，未独立验证）**：
  - 首页："收录 36,789 个 DSH 插件，其中 35,592 个已安全扫描，28,790 个在沙盒里真装过，20,237 个真跑通"；"安全扫描 · 两层 ... 静态规则扫全库：依赖漏洞 · 可疑权限 · 硬编码密钥 · 供应链；判到中及以上的再进模型动态审计（读脱敏源码、不执行代码）"；统计显示 "14 严重 · 不要装 / 254 高 · 先别装 / 1,104 中 · 看发现 / 34,220 低 · 通过≠安全"，另有 "1,084 待扫描当作未审计"。
  - 接入方式：启用实验插件"自定义插件索引" → 插件 → 发现 → 添加索引源，粘贴 `https://cdn.dsh.so/market/index.json`（该页称兼容 DSH v0.2.1-alpha.4+；本次未在该版本实测）。
  - **审核/签名状态**：dsh.so 自行做自动化安全扫描与安装验证，但 DSH 官方不参与、索引本身无签名；其 "risk-low / install-verified" 是 dsh.so 的结论，不能替代用户审核。站点数据许可 CC BY-NC 4.0。
- **代码审计/Review 相关条目**（全部为第三方，label 均为 dsh.so 自评的 `install-verified` + `risk-low`）：
  - `dsh-code-audit`（@mlf519/dsh-code-audit，v0.7.0，npm，★5–19，周下载 100–1k）："Task-based security code audit plugin that drives DSH agent sessions to find vulnerabilities, track progress and export professional audit reports."
  - `dsh-code-security`（STARDUSTLC666，v0.10.6，npm，★1–4，周下载 1k–10k，engines `>=0.2.2-rc.3`）："Local deterministic security scanner that reviews code and git diffs for vulnerabilities, secrets and dependency risks, then verifies fixes and exports SARIF."
  - `@dsh-so/dsh-code-security`（dsh-so，v0.2.2，npm，★0，周下载 1k–10k）："Security audit plugin for DSH with two layers: an always-on process-level Gate and sessions that scan code entering your profile." 这是**市场运营方 dsh.so 自己发布的插件**，其 "risk-low" 也来自同一市场，存在利益冲突/自审问题，需特别谨慎。
  - `@feng0531/dsh-code-review`（v0.96.3，npm，★5–19，周下载 10k–100k）："Read-only Git/SVN code review plugin that reads specified changes and explicit context, reusing the host DSH agent model to report evidence-backed issues."
  - `dsh-security-pack`（@PerryLink/dsh-security-pack，v3.0.5，npm，★1–4，周下载 1k–10k）："A bilingual security-audit skill pack with eight skills plus a plugin_vet pre-install supply-chain gate for DeepSeek Harness."
  - `dsh-audit-2`（@Shark00I/dsh-audit，v1.0.0，Git，commit `130b5ced…`，★0）：索引描述与 dshplugin.store 页面一致——"Audit console for DSH plugins: pre-install static audit with S–D grading plus a runtime monitor of sensitive plugin operations."
  - `@aisecbox/dsh-audit`（v1.1.0，npm，★0，周下载 100–1k）："AiSecBox audit bundle for DeepSeek Harness that scans for security issues, triages findings, annotates a shared checklist, patches dependencies and summarises results."
  - `dsh-security-judge`（@youchen-yc，v1.5.3，npm，★0）："Reviews coding sessions against mandatory code-security architecture rules..."（偏会话/架构规则门禁）。
  - 另可按名搜索到 `dsh-skill-scan`、`dsh-plugin-security-review-2`、`dsh-review-kit`、`dsh-review`、`@stardustlc/dsh-review` 等（部分为代码 Review/插件安全静态审查，样本未逐一展开）。
  - **计数说明**：在 16,687 条索引中，全字段包含 "audit" 302 条、"review" 933 条、"security" 581 条；按名称/标题命中 audit/review/security（排除 `preview` 等误匹配）约 125 条。大量条目是审批、密钥、权限、运行时防护、日志/财务/合规审计，不是代码审计。**不能把 "audit/security" 字样等同于代码审计能力。**
- `dsh.so` 也提供 `/zh/data/` 机器可读接口（安全认证、安装认证、插件索引、下载/星标榜、MCP + Skill）；其安全认证 URL 形如 `https://www.dsh.so/artifact/<author>/<name>.json`（本次按索引中部分名称直接请求返回 404，未逐一验证正确 URL 形态；故安全认证细节仅引用站点页面自述）。

### 3.2 dshplugin.store（DSH Plugin Store）

- **性质与同步**：首页："Community plugins synced from the GitHub topic `dsh-plugin`."；"35426 repositories indexed · synced 2026-12-05 03:39 UTC"；"Everything is a plugin"。这是**社区目录**，不是官方市场，也不是插件托管方（条目指向 GitHub 仓库）。
- **搜索/数据**：页面搜索框"Name, owner, description, topic"在浏览器端对目录数据过滤；目录数据可从 `https://www.dshplugin.store/catalog/list.json` 获取（35,426 条；字段：id/owner/name/description/stars/categories/topics/createdAt/pushedAt/isInstallablePlugin）。按 `audit|code.?review|security` 过滤出 596 条（含大量非代码审计类：财务/日志/审批等）；代表性代码审计/Review/安全条目：
  - `MichengAI/dsh-code-review`（★19）：Codex 风格代码审查、独立子 Agent、中英文报告。
  - `omdsh-dev/dsh-security-audit`（★17）：本机安全审计插件（配置/插件来源/会话/网络暴露面，只读脱敏报告）。
  - `mlf519/dsh-code-audit`（★9）：`DeepSeek Harness安全代码审计管理插件`。
  - `f-e-n-g-0531/dsh-code-review`（★9）。
  - `PerryLink/dsh-security-pack`（★3）：安全审计 skill pack + plugin_vet。
  - `STARDUSTLC666/dsh-code-security`（★2）：40+ 规则静态扫描、Git 改动审查、依赖审计、SARIF、修复复核。
  - `Shark00I/dsh-audit`（★0，category `lists`；目录内 description 为空；创建/推送均为 2026-10-28）：用户指定条目，页面有完整 README。
- **页面详情（dsh-audit）**：标题 `dsh-audit · DSH Plugin | @Shark00I`；meta 描述："dsh-audit is an open-source DeepSeek Harness (DSH) plugin by @Shark00I in the lists category. Stars: 0, Language: JavaScript."；正文：
  - "An audit console for DeepSeek Harness plugins: check a plugin before installing it, then watch what it actually does."
  - "Pre-install audit — a local directory, .tgz / .tar.gz, npm spec, or https tarball. Text only: nothing is imported, executed, or unpacked to disk."
  - "S–D grading — every third-party plugin gets a grade and a 0–100 score backed by evidence: data destinations, command execution, credentials, autostart, outbound sends, install scripts."
  - "Runtime monitor — plugin start/stop, sensitive operations (file delete/write, process start, outbound network, credential access, plugin management), and token estimates..."
  - "Never audits itself — dsh-audit skips itself in both scanning and monitoring."；"the audit reads text only; it never imports or runs the inspected plugin. Installed-plugin scans make no network calls. The runtime monitor sends nothing; data stays in `$DSH_HOME/dsh-audit/`."
  - Requirements：DSH >= 0.2.1-rc.0（Desktop 与 dsh web）、Node >= 20、Windows 10+/macOS 12+/Linux、pure ESM；无运行时依赖。安装（页面）：Desktop → Plugins → Add plugin 选择目录/archive，或 `dsh plugin --profile desktop add link:<absolute path to dsh-audit>`；Web：`dsh plugin --profile web add link:<abs path>`，以及 "`dsh web dsh plugin --profile web add dsh-audit # once published to npm`"（即该页面写作时 npm 发布尚未完成；dsh.so 索引中该条目 source 为 Git commit）。
- **维护/验证/风险**：目录本身**未见审核或签名机制说明**（仅 GitHub topic 同步 + README 展示 + star/更新时间）；页面含赞助广告（如 Claude 账号、AdsPower、RoxyBrowser）。dsh-audit 0 star、单作者、创建与最近推送同一天（2026-10-28），无独立审查证据；其"不审计自身"是明确边界，意味着无法用它自证。dsh.so 索引将其标为 install-verified/risk-low，但未提供可核验的扫描报告（本次未取得）。安装前建议独立审阅仓库源码。

### 3.3 skillhub.360.com（360 安全技能中心）

- **性质**：360 运营的第三方技能平台；技能中心显示 108,468 个技能；页脚："本网站Skills技能来自互联网社区或开发者上传，使用前请注意甄别，内容版权归作者所有。" 另有 "所有数据均已通过 360 Secure SkillHub 安全扫描" 的平台自述；并感谢 ClawHub（数据来源之一）。
- **检索方式**：站点提供搜索 API（`https://skillhub.360.com/api/v1/search?q=<关键词>` 与 `/api/v1/skills?keyword=<关键词>`，本次可直接访问）。对 `q=dsh` 的首屏 25 条中，11 条与 DSH 相关；明确面向代码/安全审查的是：
  - `vincentjiang06/dsh-attacker`（DSH Attacker，v2.0.3，更新 2026-12-01，热度 7.34，MIT-0，8 个文件、2 个版本）："在单个 DSH 代理会话内，用两个互补视角审查用户提供的代码、diff、设计、论点、策略或修复方案：冻结材料、核对每条引用的新旧侧证据、先回答问题再给出有证据支持的发现、修正建议与证据缺口，并声明材料范围与审查模式；全程只做静态阅读，不执行目标。"
  - `oh-my-dsh/dsh-plugin-upgrade-skill/dsh-upgrade-audit`：审计两个 DSH 版本之间对消费者可见的变更（升级兼容性审计，**非安全审计**）。
  - `linboomboom/dsh-capability-loop`：DSH 治理闭环，含只读体检与 grill 自对抗评审等（**非专门代码审计**）。
  - 对 `q=audit`、`q=review`、`q=security` 首屏 25 条均未筛出 DSH 专属技能（多为通用 Claude/agent 技能）；该结果为搜索首屏样本，**未穷举**。
- **dsh-attacker 的安装与兼容**：页面安装按钮文案："帮我安装这个技能：`npx secure-skills-cli add vincentjiang06/dsh-attacker`"；兼容性标注"**Dsh Desktop 专属**"（正文兼容性候选：DSH Desktop 0.2.3-alpha.2 与 0.2.3-alpha.3）；"联网要求：需要联网；数据出网：必须出网"。它是 **SKILL.md 技能**（可带可选 runner `scripts/dsh_review.py`），不是 DSH 插件 bundle，也不是 dsh.so 索引条目（dsh.so 索引中搜 `attacker` 为 0 条）。
- **360 安全审计页显示的风险状态（页面原文）**："360 行为纵深安全审计引擎 … 安全结论 **可疑**；矩阵研判结果 **CONTEXTUAL_POLICY_AUTHORIZED**；置信度 **MEDIUM**；OpenClaw LLM clean；OpenClaw 静态源码扫描 **未扫描**；VirusTotal **未扫描**"；质量评审五项：任务边界 4/4、输入输出 3/4、可执行性 3/4、依赖透明度 3/4、失败处理 3/4。即：平台自身扫描结论并非"通过/低风险"，静态扫描与 VirusTotal 均未完成；且该技能需要联网/出网、仅限 DSH Desktop 特定 alpha 版本，使用风险需自行评估。
- **定位**：dsh-attacker 的正文要求先冻结材料、只用静态阅读、引用新旧侧证据、回答先于发现、声明范围与审查模式，且不做 PoC/不执行目标；属于**真正提供 Review 方法/流程**的技能，而非工具包装。它默认使用 DSH 已配置的 DeepSeek 模型（"Use one DSH agent on DSH's official DeepSeek Flash route for the whole review"），不另起会话或直连模型。

### 3.4 PyPI `dsh-engineering-skills`

- **包里是什么**：PyPI 元数据（`https://pypi.org/pypi/dsh-engineering-skills/json`）：名称 `dsh-engineering-skills`，最新版本 **0.1.2**（历史 0.1.0/0.1.1/0.1.2），作者 Chen (Jarry) Pan，MIT，Python >=3.9，无依赖（`requires_dist: null`），分类 "Development Status :: 3 - Alpha"；**无 project_urls / home_page**（源码仓库未在 PyPI 元数据中声明 →【未证实】）。
- **描述**：`Six engineering-discipline SKILL.md packs for AI coding agents (systematic code review, CI triage, shell safety, redundancy/boundary audit, cross-repo analysis, release engineering) plus a tiny installer CLI.` 六个技能：
  1. `code-review-methodology`：18 维、3 遍代码审查框架（执行/集成 → 架构/系统 → 可靠性/正确性），含多角度迭代审查、E2E 测试审查角度、迁移审查角度与 12+ 派生规则。
  2. `ci-diagnosis-and-fix`：GitHub Actions 大面积红时的系统化定位、分类、修复、验证。
  3. `shell-safety`：禁用会卡死 headless 会话的交互式 CLI，强制超时规则与预检清单。
  4. `redundancy-and-boundary-audit`：仓库级重复代码 triage + 可证伪的同步测试 + A/B/C 分类（真重复 / 同名不同概念 / 同形不同域）+ 边界、命名、多角度验证。
  5. `repo-analysis`：5 阶段跨仓架构审计（scan → 7 类原语模式抽取 → gap mapping → 价值判断 → 结构化输出，含 5+ 仓批量流程）。
  6. `release-engineering`：Python 包发布到 GitHub + PyPI + awesome lists 的端到端流程。
  - 文中声明 "methodology-first — no code to install, no runtime, no lock-in: copy the `skills/` directory and the agent loads them."，同时说明也以 data-only Python 包 + 安装 CLI 分发（wheel 携带相同 SKILL.md，无代码依赖）。
- **安装/使用**（PyPI 描述原文）：
  ```bash
  pip install "dsh-engineering-skills"
  dsh-engineering-skills list                 # see the 6 skills
  dsh-engineering-skills install ~/.dsh/skills          # DeepSeek Harness user skills dir
  ```
  或从源码/其他 agent 复制：`cp -r skills/* ~/.dsh/skills/`（Claude Code `~/.claude/skills/`、Codex `~/.codex/skills/`）。校验脚本：`python scripts/validate_skills.py`。
- **定位/风险**：**真正的审计方法/流程型技能包**，不是 DSH 插件 bundle，也不是代码扫描器包装；但它**不是官方**，不在 dsh.so 索引中（本次查 0 条），PyPI 元数据无源码仓库/Issue 链接，无法从 PyPI 直接核验维护与溯源；也未见第三方安全审计结论。安装只是复制 Markdown 技能到用户技能目录，DSH 下次加载时生效。
- **易混淆**：GitHub 上另有同名项目 `tianji-qingtian/dsh-engineering-skills`（把 Matt Pocock 的 27 个 skills 打包为 DSH 插件 bundle），与 PyPI 上这个 6 技能包**不是同一项目**；搜索时需区分。本机 `~/.agents/skills` 中有 `code-review` 等一组技能（目录结构与 Matt Pocock skills 相似），但本次未读取内容/未证实与本 PyPI 包的关系。

### 3.5 GitHub 讨论 #1115 等（官方市场诉求与社区验证方法）

见 §1.3。要点补充：
- #1115 的诉求不是"某个插件"，而是**标准 + 安全审核 + 官方分发**；社区对非官方市场的态度谨慎（"一概不要轻信"、"还是等官方运营吧"）。
- 讨论中出现的验证方法可归纳为：源码与发布可追溯、不可变版本/哈希、fresh-profile 真装与运行验证、静态安全扫描（密钥/危险命令/数据外传/权限）、权限声明与兼容范围、维护活跃度、公开可复现的安全报告、风险分级与撤回机制。`dshbase`、`dsh-vet`、`dshlib` 是这些方法的社区实践（均非官方）。
- 与 2026-12-17 的现状对照：官方仍未提供索引源或市场（见 §1.1），#13161 的"发现为空"问题在官方文档层面仍成立。

## 4. 审计/Review 相关条目对比表（代表性）

> 表中"安装"均为第三方条目的通用路径：启用 Discover（实验性"自定义插件索引"）→ 添加索引源 → 搜索条目 → 确认来源后安装；或按索引 source 用 `dsh plugin --profile <profile> add <npm包名或commit固定Git spec>`。除特别注明外，作者/版本/star/下载量均来自 dsh.so 索引（2026-12-16 快照）或页面自述，未独立验证。

| 条目 | 类型 | 官方？ | 到底是什么（方法 vs 包装） | 安装/使用 | 维护/验证/风险状态 | 证据 |
|---|---|---|---|---|---|---|
| `@deepseek-ai/dsh-experimental-auto-review` | 官方可选实验 bundle | **官方** | 每次工具调用前由当前模型判定风险并 allow/deny/ask；**权限/操作安全复核**，不是代码审计 | Plugins → Experimental plugins 开启，或 `dsh plugin --profile web add @deepseek-ai/dsh-experimental-auto-review`；`/permission auto` | 实验性；可放行不安全操作/误拒/额外 token；非确定性；官方文档已列限制 | 本地 `dsh-experimental-auto-review/README.md`；`bundles.ts` |
| `@mlf519/dsh-code-audit` | DSH 插件（npm） | 第三方 | "task-based security code audit plugin that drives DSH agent sessions to find vulnerabilities, track progress and export professional audit reports"；提供**审计工作流/报告管理**，漏洞发现依赖宿主模型 | Discover 添加 dsh.so 源后安装；source=npm；engines `>=0.1.1-rc.2 <0.3.0` | v0.7.0；★5–19；npm 周下载 100–1k；dsh.so 标 install-verified/risk-low（自评）；未见独立报告 | dsh.so index；store row `mlf519/dsh-code-audit` |
| `@feng0531/dsh-code-review` | DSH 插件（npm） | 第三方 | 只读 Git/SVN 代码审查，读取指定变更与显式上下文，复用宿主 DSH agent 模型输出"evidence-backed issues"；**Review 流程插件** | Discover/CLI；source=npm | v0.96.3；★5–19；周下载 10k–100k；install-verified/risk-low（自评） | dsh.so index；store |
| `dsh-code-security`（STARDUSTLC666） | DSH 插件（npm） | 第三方 | 本地确定性安全扫描器：review code/git diff 的漏洞、密钥、依赖风险，校验修复并导出 SARIF；**规则扫描器 + 工作流** | Discover/CLI；source=npm；engines `>=0.2.2-rc.3` | v0.10.6；★1–4；周下载 10k–100k；install-verified/risk-low（自评） | dsh.so index；store |
| `@dsh-so/dsh-code-security` | DSH 插件（npm） | 第三方（**市场运营方自产**） | 两层：常驻进程级 Gate + 会话扫描进入 profile 的代码；安全审计 + 运行时门禁 | Discover/CLI；source=npm | v0.2.2；★0；周下载 1k–10k；其 risk-low 来自**同一市场**，存在自审/利益冲突；无独立验证 | dsh.so index；store `STARDUSTLC666`/dsh.so |
| `dsh-security-pack`（PerryLink） | DSH 插件 + 技能包（npm） | 第三方 | 双语安全审计 skill pack：**8 个技能** + plugin_vet 安装前供应链门禁；声称方法+门禁 | Discover/CLI；source=npm；engines 覆盖 0.1.x–0.2.x | v3.0.5；★1–4；周下载 1k–10k；install-verified/risk-low（自评）；旧名 dsh-skill-pack-security 已迁移 | dsh.so index；store `PerryLink/dsh-security-pack` |
| `@Shark00I/dsh-audit`（index 名 `dsh-audit-2`） | DSH 插件（Git） | 第三方 | 插件审计控制台：安装前文本静态审计 + S–D/0–100 评分 + 运行时监控；**插件安全审计，不是代码审计**；明确不运行/不解包被审插件、不审计自身 | Desktop Add plugin 或 `dsh plugin --profile web add link:<abs path>`；索引 source=git（commit `130b5ced…`）；页面称 npm 发布后可直接 add dsh-audit | v1.0.0；★0；store 分类 lists；创建/推送 2026-10-28；无独立审核；自审豁免是明确边界 | dshplugin.store 页面；catalog/list.json；dsh.so index |
| `@aisecbox/dsh-audit` | DSH 插件（npm） | 第三方 | AiSecBox 审计 bundle：扫描安全问题、triage、共享 checklist、修补依赖、汇总；**安全扫描/处置编排**，细节未见源码 | Discover/CLI；source=npm | v1.1.0；★0；周下载 100–1k；install-verified/risk-low（自评）；store 0★/创建 2026-12-03 | dsh.so index；store row |
| `dsh-doublecheck`（PerryLink） | DSH 插件（npm） | 第三方 | 工程纪律 bundle：grill 需求、测试实现、交付质量门禁；**交付前 Double-check 流程**，非安全/代码审计 | Discover/CLI；source=npm；engines `>=0.2.2-0 <0.4.0-0` | v0.9.44；★20–99；周下载 10k–100k；install-verified/risk-low（自评） | dsh.so index；repo PerryLink/dsh-doublecheck |
| `dsh-qa-skills`（fishzjp） | DSH 插件/技能（npm） | 第三方 | QA 框架：方法论 + 10 个技能 + benchmark，覆盖全生命周期测试；**QA 方法**，非安全审计 | Discover/CLI；source=npm；repo fishzjp/qa-skills | v0.6.0；★20–99；周下载 1k–10k；install-verified/risk-low（自评） | dsh.so index；store row |
| `dsh-engineering-skills` | **PyPI 技能包 + 安装 CLI**（非 DSH 插件） | 第三方 | 6 个 SKILL.md 方法论：18 维 3 遍 code review、redundancy/boundary audit、CI、shell safety、repo analysis、release；**真正的审计方法** | `pip install "dsh-engineering-skills"`；`dsh-engineering-skills install ~/.dsh/skills` 或 `cp -r skills/* ~/.dsh/skills/` | v0.1.2；MIT；Alpha；PyPI 无源码/issue 链接；不在 dsh.so 索引（0 条）；无第三方安全审计信息 | PyPI JSON/页面 |
| `vincentjiang06/dsh-attacker` | **SKILL.md 技能**（skillhub.360.com / ClawHub） | 第三方 | 单 DSH 会话内两视角静态 Review（代码/diff/设计/论点/策略/修复），冻结材料、新旧侧证据核对、先答后证、fix audit；**真正的 Review 方法** | `npx secure-skills-cli add vincentjiang06/dsh-attacker`；DSH Desktop 专属 | v2.0.3；MIT-0；2026-12-01 更新；**360 安全结论"可疑"（medium）**；静态源码与 VirusTotal 未扫描；需联网/出网；DSH Desktop 0.2.3-alpha | skillhub 页面/搜索 API |
| `@deepseek-ai/dsh-client-skill-security-inspector` | 自述为 DSH 安全插件（Git） | **非官方（名称易误认）** | 安装前检查不受信任 Skill：浏览器本地预检 + 可选 LLM 复核；名称带 `@deepseek-ai/` 前缀 | 索引 source=git（`github.com/kakapengta/DSH-Skill-Security-Inspector`，commit） | 作者 kakapengta；★1；v0.1.0-rc.8；**npm 无此包（404）**，本地安装包与 `dsh-official-bundles` 清单均无此包；不能因 scope 当作官方 | dsh.so index；npm registry 404；本地包检查 |

**补充（非代码审计但同名/近义，防误选）**：
- `dsh-audit-log` / `dsh-audit-bundle` / `dsh-audit-ledger`：运行时日志/证据链/合规账本，不是代码审计。
- `dsh-auditor`（daijiaoshou-ds）：中国会计审计工作台（序时账、现金流量表），与代码安全无关。
- `dsh-auto-review` 系列（多个社区包）：审批/沙盒提权复核，与官方 auto-review 概念相近，不是代码审计；多包同名，安装前需核对来源。
- `dsh-plugin-security-review-2`、`dsh-vigil`、`dsh-warden-2`、`dsh-plugin-doctor-10` 等：面向 DSH 插件安装前的静态安全审查/监控。

## 5. 是否真正提供"审计方法/流程"还是只做工具包装？

**基于页面/描述（未逐包读源码）的分类：**

- **方法论/流程型（明确给出审查维度、步骤、证据要求、边界）**：
  - `dsh-engineering-skills`（PyPI）：18 维 3 遍 code review、A/B/C 重复分类、边界/命名/多角度验证、5 阶段跨仓审计——纯 SKILL.md，无运行时代码。
  - `dsh-attacker`（skillhub）：冻结材料 → 两互补视角 → 引用证据核对 → 先回答问题 → 发现/修正/证据缺口 → 声明范围/模式；fix audit；不执行目标。**流程约束最强**，但 360 审计结论"可疑"、静态/VT 未扫。
  - `dsh-security-pack`：自述为 8 个安全审计技能 + plugin_vet 门禁；是否"方法"取决于 8 个 SKILL.md 的实际内容（本次未读取，【未证实】逐项质量）。
  - `dsh-qa-skills`：自述有方法论 + 10 skills + benchmark（偏 QA 全生命周期，不是安全审计）。
  - `dsh-doublecheck`：需求 grill、测试验证、交付门禁（偏交付质量，不是漏洞审计）。
- **工作流/编排型（把宿主模型或扫描器串成审计流程）**：
  - `@mlf519/dsh-code-audit`：任务式安全代码审计、漏洞跟踪、进度、报告导出；核心发现依赖宿主模型。
  - `@feng0531/dsh-code-review`：读取 Git/SVN 变更 + 上下文，复用宿主模型输出证据化问题。
  - `dsh-code-security`（STARDUSTLC666）：确定性规则扫描 + Git diff + 依赖审计 + SARIF + 修复复核，是工具包装 + 流程。
  - `dsh-audit`：静态文本审计（S–D 评分）+ 运行时监控；擅长插件供应链/行为审计，不提供代码漏洞审计方法。
  - `@aisecbox/dsh-audit`：扫描/triage/checklist/补丁/总结的编排；实现细节未核实。
- **仅权限/运行时防护（不应算代码审计）**：官方 `dsh-experimental-auto-review`、各社区 `dsh-auto-review*`、`dsh-approval-*`、`dsh-secret-guard`、`dsh-skill-scan` 等。它们在"代码进入模型/执行前"做拦截，但不产出代码审计报告或审查方法。

**判断**：生态中**确实存在**提供审计方法/流程的技能与插件（尤其 `dsh-engineering-skills`、`dsh-attacker`，以及自述 8 技能的 `dsh-security-pack`）；但数量最多的是审批/防护/扫描器包装。dsh.so 的 `risk-low`/"安全审计市场"不改变这一点：它是第三方自动化结论，且没有官方签名或审核。

## 6. 未证实、冲突与需要谨慎的说法

| 说法/现象 | 状态 | 说明 |
|---|---|---|
| "DSH 官方插件市场/官方索引源已存在" | **已核实为否** | 官方 master 文档与 0.2.2-rc.5 文档均写 "DSH ships no index source"；官方实验 bundle README 写 "There is no official index"。 |
| dsh.so "与官方源并存"、"官方插件" 文案 | **与官方文档冲突 / 未证实** | dsh.so 自身 FAQ 明确 "它不是 DeepSeek 官方市场"；DSH 官方文档无官方源。应视为站点营销措辞，而非事实。 |
| dsh.so "安全审计" 结论（35,592 已扫描、14 严重等） | **第三方自述** | 站点自述静态 + 模型动态审计；本次未取得逐插件可验证扫描报告或方法源码；其索引中的 `risk-low` 全部来自该站。 |
| dsh.so 索引数量 16,687 vs 站点 36,789 | **已核实差异，解释合理** | 索引只收 install-verified + 低风险子集；站点总量为全量收录。不要混用。 |
| dshplugin.store 条目经过审核/签名 | **未证实** | 页面只说明从 GitHub topic 同步；未发现审核流程或签名说明；dsh-audit 0★、单日创建、无独立审查。 |
| dsh-audit 的"文本只读、不导入/不执行/不解包" | **作者自述** | 页面写有明确边界，但本次未读其源码验证；且明确"不审计自身"。 |
| dsh-audit 可通过 npm 安装 | **未证实/页面时点未发布** | 页面写 "`dsh plugin --profile web add dsh-audit # once published to npm`"；dsh.so 索引 source 为 Git commit，表明以 Git 源分发。 |
| dsh-attacker 平台安全结论 | **页面已核实为"可疑"** | 360 页面："安全结论 可疑；CONTEXTUAL_POLICY_AUTHORIZED；置信度 MEDIUM；OpenClaw 静态源码扫描 未扫描；VirusTotal 未扫描。" 具体含义以平台解释为准。 |
| `@deepseek-ai/dsh-client-skill-security-inspector` 为官方包 | **未证实/高度可疑** | npm 404；本地 DSH 安装包无该目录；官方 `OPTIONAL_BUNDLES`/`ON_DEMAND_BUNDLES` 无此包；作者为 kakapengta；来源为 Git。scope 前缀不代表官方。 |
| `dsh-engineering-skills` 的源码仓库与维护情况 | **未证实** | PyPI 元数据无 project_urls/home_page；同名 GitHub 项目是另一回事；PyPI 无独立安全审计信息。 |
| 本机 `code-review` 等技能来自官方 | **已核实为否** | 位于 `/home/wjl/.agents/skills`（user-agents 本地技能源），不在官方包或官方市场；与 PyPI 包关系未证实。 |
| dsh.so 的每个条目都真正完成了 L4/L5 | **未独立验证** | 仅索引标签/站点统计自述；本次未复跑沙盒安装或扫描。 |
| 各插件的 star/下载量、维护活跃度 | **索引快照** | 来自 2026-12-16 索引或 2026-12-05 store 同步；脚本/搜索时点可能变化。 |

## 7. 来源清单（访问时间：2026-12-17，除注明外）

### 官方一手（本地安装包，只读）
- `/home/wjl/.local/share/pi-node/node-v24.23.0-linux-x64/lib/node_modules/@deepseek-ai/dsh/package.json`（version 0.2.2-rc.5）
- 同目录 `docs/user/guide/plugin-market.md` / `plugin-market.zh.md`（"DSH ships no index source"，第 23、34 行）
- 同目录 `docs/subsystems/skills.md`（本地技能发现源）
- 同目录 `README.md` / `README.zh.md`
- `node_modules/@deepseek-ai/dsh-experimental-plugin-market-bundle/README.md`（"There is no official index"）
- `node_modules/@deepseek-ai/dsh-plugin-market/README.md`（默认无索引、Unsigned indexes）
- `node_modules/@deepseek-ai/dsh-plugin-market/src/index.ts`、`src/index-url.ts`（`indexes` 默认 `[]`；仅校验 URL 格式）
- `node_modules/@deepseek-ai/dsh-official-bundles/src/bundles.ts`、`src/plugin-manager.ts`（官方清单；OPTIONAL/ON_DEMAND/EXPERIMENTAL）
- `node_modules/@deepseek-ai/dsh-plugin-manager/README.md`（official 标记、Official bundles 规则）
- `node_modules/@deepseek-ai/dsh-client-ui-plugin-manager/README.md`（"official plugins" 页面说明）
- `node_modules/@deepseek-ai/dsh-experimental-auto-review/README.md`（自动复核机制与限制）
- 本地技能目录：`/home/wjl/.agents/skills/code-review/SKILL.md` 等（user-agents 本地技能；仅核验路径/列表，未读全文）

### 官方仓库 / GitHub（通过 `api.github.com` 读取；网页 `github.com` 直连超时）
- 仓库元数据：`https://api.github.com/repos/deepseek-ai/deepseek-harness`（`pushed_at` 2026-12-16，`default_branch` master）
- README：`https://github.com/deepseek-ai/deepseek-harness`（API raw 读取）
- 官方插件索引指南：`https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/user/guide/plugin-market.md`（及 `plugin-market.zh.md`）
- Discussion #1115：`https://github.com/deepseek-ai/deepseek-harness/discussions/1115`（正文 + 30 条评论，API 读取）
- Discussion #13161：`https://github.com/deepseek-ai/deepseek-harness/discussions/13161`
- Discussion #2423：`https://github.com/deepseek-ai/deepseek-harness/discussions/2423`
- Discussion #3351：`https://github.com/deepseek-ai/deepseek-harness/discussions/3351`

### 第三方市场/技能来源
- dsh.so 首页：`https://www.dsh.so/zh/`（"独立社区项目"、FAQ、安全统计、"自定义索引"说明）
- dsh.so 数据接口：`https://www.dsh.so/zh/data/`（索引源说明、接口列表）
- dsh.so format 1 索引：`https://cdn.dsh.so/market/index.json`（2026-12-17 下载，Last-Modified 2026-12-16；16,687 条）
- dsh.so 精选榜单：`https://cdn.dsh.so/market/top-rank.json`（页面提及；本次未下载）
- dshplugin.store 首页：`https://www.dshplugin.store/`（GitHub topic 同步说明、35,426 仓库、同步时间）
- dshplugin.store dsh-audit 页：`https://www.dshplugin.store/plugin/Shark00I/dsh-audit`
- dshplugin.store 目录数据：`https://www.dshplugin.store/catalog/list.json`（35,426 条）
- PyPI 项目页：`https://pypi.org/project/dsh-engineering-skills/`；JSON API：`https://pypi.org/pypi/dsh-engineering-skills/json`（v0.1.2）
- skillhub.360.com 首页：`https://skillhub.360.com/`；技能中心：`https://skillhub.360.com/skills`
- skillhub.360.com 搜索 API：`https://skillhub.360.com/api/v1/search?q=dsh`（以及 q=audit/review/security）
- skillhub.360.com dsh-attacker：`https://skillhub.360.com/skills/vincentjiang06/dsh-attacker`
- skillhub.360.com dsh-upgrade-audit：`https://skillhub.360.com/skills/oh-my-dsh/dsh-plugin-upgrade-skill/dsh-upgrade-audit`（搜索 API 结果）
- dsh-vet（社区审计 CLI，讨论 #1115 提及）：`https://github.com/rogerdigital/dsh-vet`（本次未直接抓取仓库，仅引用讨论原文；【未独立核实】其功能与 0.4.0 状态）
- dshbase 验证目录：`https://dshbase.com/plugins`（讨论 #1115 提及；本次未直接抓取）
- dshlib：`https://compliancehub.cn/store/`、`https://github.com/dshlib/dshlib`（讨论 #3351 提及；本次未直接抓取）

## 8. 最终结论

- **官方市场是否存在：否。** 截至 2026-12-17，DSH 官方（`deepseek-ai/deepseek-harness` master 文档、本地 `@deepseek-ai/dsh@0.2.2-rc.5`）没有中央插件市场、没有官方索引源、也没有索引签名/官方审核机制。官方只提供：① 编译进安装包的 Official bundle 清单（可选/按需），② 实验性的"自定义插件索引/Discover"功能，由用户自行添加第三方索引。
- 目前所有可搜索到的"插件市场/索引"（dsh.so、dshplugin.store、dsh-hub.cc、dshlib 等）均为**第三方**；其中 dsh.so 最接近"可安装的 format 1 索引市场"，并自建自动化安全扫描/沙盒安装验证，但它明确不是 DeepSeek 官方市场，DSH 也不认证其结论。
- 面向代码审计/安全审计/Review 的第三方供给已出现：有**方法论技能包**（PyPI `dsh-engineering-skills`、skillhub `dsh-attacker`、dsh.so 上的 `dsh-security-pack`、`dsh-qa-skills`）、**工作流/扫描器插件**（`@mlf519/dsh-code-audit`、`@feng0531/dsh-code-review`、`STARDUSTLC666/dsh-code-security`、`@dsh-so/dsh-code-security`、`@aisecbox/dsh-audit`）和**插件安装前审计**（`@Shark00I/dsh-audit`）；但质量、维护与安全状态参差，普遍缺乏可独立核验的审计报告，存在同名/同前缀（`@deepseek-ai/`）与自审（市场运营方自己的插件）风险。
- 若组织要在 DSH 内落地"代码审计/安全审计"能力：官方目前只提供运行框架与推理/工具/审批能力；审计方法应优先选用**可读、可审、版本明确**的 SKILL.md/插件源码（可把 `dsh-engineering-skills` 的方法论作为审查框架），并配合插件安装前审计（如 dsh-audit 或自建扫描）与最小权限/沙盒策略；不要依赖任何第三方市场的"低风险/已验证"标签作为安全结论。

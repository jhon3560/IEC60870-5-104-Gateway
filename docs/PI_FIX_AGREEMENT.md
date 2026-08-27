# pi agent 编码任务 · MQTT 步骤4 补遗(视觉审查 P2 文案/表单平衡)

> 背景: MQTT 前端配置 UI(步骤4)已审计通过,视觉审查(flash-vision-exp + browser-use)发现 3 个 P2 文案/平衡问题。
> 无 P0/P1 布局缺陷,仅修 P2。不触碰后端、TSDB 存储模式与 InfluxDB name 字段。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、补遗项(3 个 P2,单提交 fix(ui): ...)

### 1. 客户端 ID 独占左列致右列空档(P2-1)

- GlobalStorage.vue MQTT 面板最后一行「客户端 ID(可选)」独占左列,右列整行空白,表单收尾不平衡;
- 修复: 客户端 ID 输入框跨两列(或与相邻字段配对),消除右列空档。

### 2. 密码占位文案误导(P2-2)

- 密码框为空(全新未保存状态)却显示「留空 = 保持不变」,误导用户以为已有密码;
- 修复: 仅在「已有已保存密码」时才显示该提示,否则显示「未设置」或留空。

### 3. 字段分组/术语不统一(P2-3)

- 连接参数(Broker 地址/端口)、鉴权(用户名/密码)、主题(Topic 前缀/客户端 ID)混排,未分组;
- 「Topic 前缀」英文词与中文语境不一致;
- 修复: 按「连接/鉴权/主题」分区(或用视觉分隔),「Topic 前缀」改「主题前缀」;
- 顺带 P3: 顶部「○ 未启用」角标与开关旁「已关闭发布」同义冗余,可去掉后者;
- 说明文字「EngineeredPoint JSON」加中文注释「工程化测点 JSON」。

---

## 二、完成标准

1. 前端 vue-tsc + npm test 全绿;
2. 中文提交 fix(ui): MQTT 面板文案/平衡整改,单提交;
3. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

- 提交: `fix(ui): MQTT 面板文案/平衡整改` (单提交合入 main)
- 变更文件: `master-frontend/src/views/scada/GlobalStorage.vue`

### 修复内容

1. **P2-1 客户端 ID 独占左列致右列空档**: 将 MQTT 面板字段按「连接 / 鉴权 / 主题」分组(每对跨两列),最后一行「主题前缀 + 客户端 ID(可选)」配对,消除右列空档。
2. **P2-2 密码占位误导「留空 = 保持不变」**: 新增 `mqttHasPwd` 会话内标记(后端 `get_mqtt_config` 恒脱敏回显 `password=''`,前端无法从 API 感知是否已有密码)。仅在保存过非空密码后占位显示「留空 = 保持不变」,否则显示「未设置」,不再误导用户以为已有密码。
3. **P2-3 字段分组/术语不统一**: 按「连接 / 鉴权 / 主题」分区(新增 `.group-title` / `.span2` 样式);「Topic 前缀」改「主题前缀」;说明文字补中文注释「工程化测点 EngineeredPoint JSON」;去掉开关旁「已关闭发布」的冗余文案(顶部「○ 未启用」角标按约定保留,只去掉后者)。

### 验证

- `cd master-frontend && npx vue-tsc -b` → 通过 (EXIT 0)
- `cd master-frontend && npm test` → 14 个测试文件 / 73 用例全绿
- 视觉验证(browser-use + CDP 截图 `/tmp/viz-mqtt.png`): 布局两列对齐(211 / 563),每对字段左右配对、无空档,密码占位显示「未设置」,分组标题与重命名生效。

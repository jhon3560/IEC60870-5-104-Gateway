# pi agent 修复约定(人工审计反馈)· R2(Web UI/UX 专项)

> 本文档是 dsh 对 Web 控制台的 UI/UX 专项审计结论与修复约定(R2)。
> pi 收到后逐条改进、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 状态改为 WAITING_REVIEW。
> 审计对照: docs/UI_UX_AUDIT_CHECKLIST.md + ABB COM600/WinCC 等成熟主站设计。
> 版本: 2026-08-20

---

## 一、P1 高优先(危险操作安全 + 输入校验)

### 1. 危险操作缺二次确认

问题: 以下操作直接点击即执行,无确认步骤,误触后果严重:
- 遥控发送(master-frontend/src/views/scada/DebugConsole.vue:94 doControl 按钮)——向现场设备下发控制命令;
- 停止子站(master-frontend/src/views/scada/Dashboard.vue:30 toggle(s,false)、DebugConsole.vue:33 doStopStation)——停止即中断采集。

修复要求:
- 遥控: 点击「发送」弹出确认框,明确展示 类型 / IOA / 值 / 选择-执行(select) / 限定词,确认后才 api.sendControl;
- 停止子站: 加二次确认(说明「停止后该子站采集中断」);
- 用现有 dialog 组件(参考 ConfigManager 清空测点的 confirm 写法)统一实现。

### 2. 遥控参数前端校验缺失

问题: DebugConsole.vue 遥控区(约 87-94 行)的 ctrlIoa / ctrlValue / ctrlQu 无范围校验,非法值会原样下发。

修复要求: 发送前校验 IOA 0..0xFFFFFF、QU 0..31(或按类型 0..255)、值类型匹配,非法即本地拦截并提示,不发送。

---

## 二、P2 中(反馈统一 + 上下文)

### 3. 操作结果/错误反馈不统一

问题: 各页操作反馈风格不一(有的 alert、有的 console、有的仅 loading 文案无结果)。

修复要求: 统一为「结果提示条/Toast」(成功绿 / 失败红),覆盖 遥控、总召/对时/累计量召唤、启动/停止、保存配置、导入导出等写操作;失败要显示后端返回的具体错误。

### 4. 遥控缺少「返校/结果」反馈

问题: 遥控发送后仅 loading 文案,未显示执行结果(成功/否定确认/超时)。

修复要求: 遥控后显示明确结果(如「已发送」「否定确认: 未知 IOA」「超时」),并保留最近一次结果在界面上。

### 5. 页头缺当前上下文/面包屑

问题: 各页只有大标题(运行总览/事件记录/趋势曲线/全局存储/高可用管理),进入后无法一眼看出当前操作的子站/单位上下文。

修复要求: 在页头或标题下方增加当前子站/单位上下文(如「风陵渡电厂 · RTU001」);至少实时数据、子站调试、配置管理三页做到。

---

## 三、P3 低(易用性)

### 6. Dashboard 站卡片无可下钻入口

问题: 站卡片只有「启动/停止」,无法一键进入该站实时数据/子站调试。

修复要求: 卡片点击(或加「查看」按钮)跳转到实时数据/子站调试并定位该站。

### 7. 趋势曲线在时序库未启用时引导不足

问题: 未启用 InfluxDB 时 TrendView 仅报「InfluxDB 未启用」文案,未引导。

修复要求: 空态改为带按钮的引导卡片,点击跳转到「全局存储」页启用。

### 8. 状态颜色语义复查

问题: 在线/降级/失败/停止/连接中 的颜色在 Dashboard / DebugConsole / StationMonitor 三处是否一致醒目,需复查。

修复要求: 确保 LINK_STATE_COLOR 语义一致,降级(黄)与失败(红)可区分,停止(灰)不误导。

---

## 四、完成标准

1. 逐项实现(P1 必须全部完成,P2/P3 尽量);
2. cd master-frontend && npx vue-tsc -b && npm test 全绿;
3. 按约定拆分提交(中文提交信息);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

- 项 1(危险操作确认): **已修**。遥控(DebugConsole doControl)发送前弹确认框,明确展示 类型/IOA/值/预选(SbO)/QU/经活跃链路;停止子站(DebugConsole doStopStation + Dashboard toggle + ConfigManager toggleStation)均加二次确认,说明「停止后采集中断」。
- 项 2(遥控校验): **已修**。新增 validateControl(): IOA 0..0xFFFFFF 整数、QU 0..31(bitstring 除外)、按类型校验值(single 0/1、double/step 0..3、float 有限数、bitstring 0..0xFFFFFFFF),非法本地拦截并提示,不发送。
- 项 3(反馈统一): **已修**。新增全局 Toast(useToast.ts,成功绿/失败红/信息蓝,3s 自动消失),覆盖 遥控/总召/对时/累计量/启停(DebugConsole、Dashboard)、保存配置/导入导出/清空/删除(ConfigManager)、存储保存与连接测试(GlobalStorage);失败显示后端具体错误。配套 3 个单元测试(useToast.spec.ts)。
- 项 4(遥控结果反馈): **已修**。遥控后明确显示「已发送 · 经活跃链路 X(返校结果见通信日志)」,失败显示具体错误并保留在界面;面板下加提示文案说明「遥控结果=发送结果,返校/否定确认看链路日志」——后端 send_control 为同步发送语义,无异步返校回调,故如实提示查看链路日志。
- 项 5(上下文/面包屑): **已修**。useScada 新增 stationPath(),实时数据/子站调试/配置管理三页页头显示当前子站组织路径(如 华北区域 / 风陵渡电厂)。
- 项 6-8(易用性): **已修/复查**。⑥ Dashboard 卡片加「调试」入口(goto-debug → 子站调试页并定位该站;原有「查看数据」→ 实时数据定位保持);⑦ TrendView 检测时序库未启用时图表区显示引导卡片(说明依赖 + 「前往全局存储启用」按钮跳转);⑧ 颜色语义复查通过:LINK_STATE_COLOR 在线绿/降级黄/连接中蓝/失败红/停止灰,三处使用一致,降级与失败可区分,无需改动。
- 回归: `npx vue-tsc -b` 通过(0 错误);`npm test` 8 文件 44 用例全绿(新增 3 个 toast 测试);`npm run build` 成功。
- commit: 679ad47(页头上下文) / 4e8ffbc(Toast+危险确认) / 58698d5(遥控安全) / 07bd9c7(下钻+趋势引导);后端无改动。
- 备注: 待审。


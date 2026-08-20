# pi agent 修复约定(人工审计反馈)· R7(视觉审计: 子站调试页自动选站)

> dsh 通过 headless Chromium 渲染后 DOM 文本 + 交互模拟,对 Web 控制台做了视觉级审计(总览/实时数据/趋势曲线/子站调试/事件记录/子站管理/全局存储/高可用 8 页)。
> 图表挑点搜索、实时数据搜索均已确认「既匹配 IOA(点号) 也匹配点名」,无需改动。
> R7 仅一处 UX 瑕疵需修复。pi 逐条修复、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-20

---

## 一、R7 反馈项

### 1. 子站调试页从侧栏进入不自动选中第一个子站(P2)

问题: master-frontend/src/views/scada/DebugConsole.vue —— 从侧栏菜单点「子站调试」进入时,右侧显示「请选择子站」,但左侧子站列表已有子站却不自动选中,用户需再点一次(操作繁琐)。
- 对照: StationMonitor.vue 的 onMounted 会在无 initialStation 且 stations 非空时自动选中第一个子站(stationId.value = stations.value[0].stationId)。
- DebugConsole.vue 目前无 onMounted 自动选站逻辑,仅处理了 props.initialStation(经 Dashboard「调试」按钮进入时能定位),侧栏直达时 stationId 为空。

修复要求:
- DebugConsole 增加 onMounted: 无 props.initialStation 且 stationId 为空、stations 非空时,自动选中第一个子站(与 StationMonitor 一致);
- 保持既有 initialStation 定位逻辑不变(Dashboard 下钻进入仍精确定位到指定子站);
- 自测: 侧栏点「子站调试」进入,右侧直接显示该站链路表,不再出现「请选择子站」空态;从总览「调试」按钮进入仍定位到对应子站。

---

## 二、完成标准

1. 修复上述 1 项;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿(可为「侧栏直达自动选站」补 1 个用例);
3. 按约定提交(中文提交信息,fix(ui): ...);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

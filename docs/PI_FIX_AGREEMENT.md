# pi agent 修复约定(人工审计反馈)· R6(实时数据搜索 + 事件导出)

> dsh 已复核 R5 两项(链路启停安全 / 日志反馈)均通过,进入 R6。
> R6 补齐 UI/UX 审计清单中明确列出但仍缺失的两处可改进项(均为 P3)。
> pi 逐条修复、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-20

---

## 一、R6 反馈项

### 1. 实时数据页缺测点搜索/筛选(P3)

问题: master-frontend/src/views/scada/StationMonitor.vue —— 子站测点可能上千,虽已有虚拟滚动 + 分类页签,但无按 点号/名称 的搜索框,运维按点号找点困难(清单维度 3「筛选/搜索」)。

修复要求:
- 页签右侧加搜索输入框,按 点号(pointId)或名称(name)过滤,大小写不敏感;
- 空结果时显示「无匹配测点」而非「暂无数据」;
- 复用 filtered 计算(当前按 category 过滤)叠加上关键字过滤。

### 2. 事件记录页缺导出(P3)

问题: master-frontend/src/views/scada/EventLog.vue —— SOE 事件记录无导出,无法离线归档/分析(清单维度 4「导出」)。

修复要求:
- 加「导出 CSV」按钮,导出当前已加载的 records(列: 时间/子站/点号/名称/旧值/新值/品质/链路);
- 前端生成 CSV 并触发下载(参考 ConfigManager.exportCsv 的 Blob + a.download 写法);
- 正确转义含逗号/引号/换行的字段,加 BOM 便于 Excel 打开中文。

---

## 二、完成标准

1. 逐项修复上述 2 项;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿(可补 1-2 个用例: 搜索过滤 / CSV 转义);
3. 按约定拆分提交(中文提交信息,feat(ui): 或 fix(ui):);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

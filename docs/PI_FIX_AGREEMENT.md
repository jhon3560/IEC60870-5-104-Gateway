# pi agent 修复约定(人工审计反馈)· R4(读操作反馈 + 一致性收尾)

> dsh 已复核 R3 两项(遥控文案不被覆盖 / 启动加载组织树)均通过,进入 R4。
> R4 聚焦: 读操作失败无反馈、空态误导、未捕获 Promise 拒绝、Toast 一致性收尾。
> pi 逐条修复、跑前端回归、按约定提交;完成后填末尾「pi 修复记录」。
> 版本: 2026-08-20

---

## 一、R4 反馈项

### 1. 读操作失败无用户反馈 / 空态误导(P2)

问题: 多个页面数据加载失败时仅 console.warn 或干脆无保护,用户分不清「加载失败」与「暂无数据」,且存在未捕获的 Promise 拒绝。
- master-frontend/src/views/scada/StationMonitor.vue:128-135 —— reload 失败仅 console.warn,随后页面显示「该分类暂无数据(等待总召/自发上送)」,把「加载失败」误报成「暂无数据」。
- master-frontend/src/views/scada/EventLog.vue:78-97 —— reload/loadMore 失败仅 console.warn,无 UI 反馈。
- master-frontend/src/views/scada/TrendView.vue:157-171 —— pickStation 失败仅 console.warn,测点列表静默为空。
- master-frontend/src/views/scada/ClusterView.vue:166 —— reload 无 try/catch,onMounted 里 void reload() 失败 = 未捕获 rejection,页面永远停在默认空报告。
- master-frontend/src/views/scada/GlobalStorage.vue:173、205-207 —— loadStats 无 try/catch,onMounted 里 getInfluxConfig/loadStats 失败 = 未捕获 rejection。

修复要求:
- 统一读操作错误处理: 失败给出可见反馈(showToast「加载失败: <错误>」或页面内错误条),并区分「加载失败」与「暂无数据」两种空态(StationMonitor 尤其)。
- ClusterView.reload、GlobalStorage 的 onMounted 加 try/catch,消除未捕获 rejection。
- 其余读操作(EventLog/TrendView)失败至少 showToast(err),不静默。

### 2. ClusterView.save 未统一 Toast(P3)

问题: master-frontend/src/views/scada/ClusterView.vue:180-188 —— 保存成功/失败用内联 msg,未走 R2 引入的全局 showToast,与其他页(ConfigManager/GlobalStorage)不一致。

修复要求: ClusterView.save 改用 showToast(成功 ok / 失败 err),可保留内联 msg 作持久状态提示。

---

## 二、完成标准

1. 逐项修复上述 2 项;
2. cd master-frontend && npx vue-tsc -b && npm test 全绿(可为「加载失败空态区分」补 1-2 个用例);
3. 按约定拆分提交(中文提交信息,fix(ui): ...);
4. 完成后填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

(待 pi 填写)

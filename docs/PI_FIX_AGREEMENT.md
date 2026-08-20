# pi agent 修复约定(人工审计反馈)· R1

> 本文档是人工对 pi agent 上一轮工作成果的审计反馈与修复约定(R1)。
> pi 收到后请逐条修复、补测试、跑回归,并按约定提交。
> 协作状态机见 docs/REVIEW_LOOP.md;修复完成请填末尾「pi 修复记录」并把状态置 WAITING_REVIEW。
> 版本: 2.0.1 开发期 · 日期: 2026-08-20

---

## 背景

pi 上一轮对我方(人工)的 YX/YC 同号段等改动做了补全,方向正确、质量高,但发现 4 处需要跟进的问题。以下按「必须修复 / 建议 / 决策确认」三档列出。

---

## 一、必须修复(2 项)

### 1. v7→v8 迁移非幂等(健壮性缺陷)

位置: crates/iec104master-app/src/scada_db.rs 第 338-346 行(v7→v8 迁移块)。

问题: 该迁移块里的 ALTER TABLE 是无条件执行的,没有先判断列是否存在。若迁移中途崩溃(ALTER 已成功但 PRAGMA user_version=8 未落盘),下次启动 ver 仍是 7,重跑 v7→v8 时会报 duplicate column name: category,导致数据库打不开。

修复要求:
1. 仿照本文件 v5→v6(links.accept_invalid_hostnames)的写法,先用 PRAGMA table_info(soe_archive) 探测 category 列是否已存在,不存在才 ALTER TABLE;无论是否 ALTER,最后都 PRAGMA user_version = 8。
2. 补一个迁移幂等性测试:对已含 category 列的库再次执行迁移不应报错(可复用 open_in_memory + 手动构造旧版本库路径,或至少断言 migrate() 可重复安全调用)。

### 2. SoeRecord.category 缺 #[serde(default)]

位置: crates/iec104master-app/src/scada_db.rs 第 92 行附近(SoeRecord 结构体)。

问题: 新增的 pub category: String 字段没有 #[serde(default)]。目前 SoeRecord 不落配置 JSON,无实际风险;但为向前兼容(旧序列化数据、将来可能落盘),应与结构体其它字段风格一致。

修复要求: 给 category 加 #[serde(default)]。

---

## 二、建议(2 项)

### 3. 未提交的工作树变更需拆分提交

当前 pi 的成果全部在 working tree(未 commit)。修复完上面的问题后,请按逻辑拆成提交:
1. fix(soe): SOE 记录补 category 字段(同号段 YX/YC 变位事件区分)—— scada_db + scada_influx + scada_runtime + 前端 EventLog/api.ts;
2. fix(runtime): 点表重载时清空未匹配 IOA 记录;
3. fix(link): 数据陈旧判定补 connected_at 基准(连接后零上送也应降级);
4. docs: 补充点表映射/问题总结等文档 + 索引。

每条提交信息用中文、说明动机与影响。

### 4. InfluxDB scada_soe 的 category 字段(存储边界确认)

当前把 category 作为 InfluxDB scada_soe 的新字段写入,向后兼容(旧行无此字段)。但时序库 schema 属于「存储模式」话题(正在被人工挂起讨论)。

约定: 暂保持现状(soe 的 category 进 InfluxDB 无碍);若后续决定时序库 schema 冻结,则 SOE 的 category 只保留在 SQLite 归档,不再写入 InfluxDB。届时由人工另行通知 pi。

---

## 三、决策确认(1 项)

### 5. 时序库存储模式(行存/列存)继续挂起

人工此前已明确「数据库存储模式再议」,pi 本轮未触碰该话题,正确。请 pi 在后续工作中不要擅自改动 InfluxDB/VictoriaMetrics 的 measurement/字段布局(行存/列存、name 字段去留等),待人工拍板后按新的书面约定执行。

---

## 完成标准(pi 修复后需满足)

1. cargo test --workspace 全绿(37 套件 0 失败);
2. cd master-frontend && npx vue-tsc -b && npm test 全绿;
3. 上述 3-4 个逻辑提交合入 main,提交信息符合约定;
4. 迁移幂等性测试覆盖到位。

---

## 附: 验收记录(由人工填写)

- [ ] 项 1(v7→v8 幂等)已修
- [ ] 项 2(serde default)已修
- [ ] 项 3(拆分提交)已完成
- [ ] 项 4/5(存储边界)已确认挂起
- [ ] 回归全绿

---

## pi 修复记录(pi 填写,填完把 REVIEW_LOOP.md 状态改为 WAITING_REVIEW)

- 项 1(v7→v8 幂等): **已修**。迁移块改为先 `PRAGMA table_info(soe_archive)` 探测 category 列,已存在则跳过 ALTER,无论是否 ALTER 都落 `user_version = 8`(仿 v5→v6 links.accept_invalid_hostnames 写法);新增测试 `scada_db::tests::migrate_v7_to_v8_is_idempotent`(模拟 ALTER 成功但 user_version 未落盘后重跑,断言不报错、版本升至 8、category 列可读写)。
- 项 2(serde default): **已修**。`SoeRecord.category` 已加 `#[serde(default)]`。
- 项 3(拆分提交): **已完成**,4 个逻辑提交(均在 main):
  - `b859ff3` fix(soe): SOE 记录补 category 字段(同号段 YX/YC 变位事件区分)—— scada_db + scada_influx + scada_runtime + 前端 api.ts/EventLog.vue
  - `ec45206` fix(runtime): 点表重载时清空未匹配 IOA 记录
  - `0b22459` fix(link): 数据陈旧判定补 connected_at 基准(连接后零上送也降级) + OPS.md 判定说明
  - `762da27` docs: 补充点表映射/问题总结等文档 + 索引
- 项 4/5(存储边界): **确认挂起**。InfluxDB scada_soe 的 category 字段保持现状(向后兼容);未触碰任何时序库 measurement/字段布局。
- 回归: `cargo test --workspace` 12 套件全部 ok、0 失败(含新增幂等性测试);前端 `npx vue-tsc -b` 通过、`npm test` 7 文件 41 用例全绿。
- 备注: 工作树已清空,4 个提交已合入 main;等待 R2 审计。

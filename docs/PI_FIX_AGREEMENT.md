# pi agent 编码任务 · 存储重构 步骤3(前端说明)+ 步骤4(完备文档)

> 背景: 步骤1(tag/field 修正)+ 步骤2(StorageBackend trait)已审计通过。
> 步骤3 前端补充显示说明,步骤4 输出完备文档。见 docs/STORAGE_REFACTOR_SPEC.md。
> 不破坏 104/102/Modbus/OPCUA/MQTT。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-28

---

## 一、步骤 3(前端说明,单提交 feat(ui): ...)

- GlobalStorage.vue 的「写入的数据」说明区更新,反映新行协议格式:
  - 说明 tag 现在含 protocol/link_id/name/unit,可 group by 溯源;
  - 说明 category 已由 measurement 隐含(不再作为独立 field);
  - 补充 VictoriaMetrics 集群模式写 /insert/0/influx/write 的说明。
- 无需改 API(后端契约未变)。

---

## 二、步骤 4(完备文档,单提交 docs(storage): ...)

更新/新增文档:
1. docs/STORAGE_REFACTOR_SPEC.md 补充「已实施」标记与最终行协议格式 spec;
2. 新增 docs/STORAGE_BACKEND_GUIDE.md:
   - 存储架构三层(行协议编码 → StorageBackend trait → 具体后端);
   - 行协议格式完整 spec(实时值 + SOE,所有 tag/field 语义表);
   - 后端扩展指南(如何加 TimescaleDB/PostgreSQL 等新后端: 实现 trait + make_backend 注册);
   - InfluxDB 1.x vs VictoriaMetrics 差异(写路径/集群/健康检查);
   - 查询示例(InfluxQL / PromQL 按 name/protocol/unit tag 查询)。
3. 更新 docs/ARCHITECTURE.md(若有)引用新存储分层。

---

## 三、完成标准

1. 前端 vue-tsc + npm test 全绿;
2. cargo test --workspace 全绿;
3. 两个中文提交(feat(ui)/docs(storage));
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

- 提交1(feat(ui)): `5dba809` — 前端「写入的数据」说明区反映新行协议格式。
- 提交2(docs(storage)): `134e1c4` — 存储重构完备文档。

### 步骤3 前端说明(GlobalStorage.vue)

- 实时值 tag 标注 `protocol`/`link_id`/`name`/`unit`(可 group by 溯源): 遥信/遥测/电度三行均更新;
- SOE 行 tag 补 `protocol`/`name`;
- 新增「分类隐含」行: category 由 measurement 隐含,不再作为独立 field;
- 新增「溯源分组」行: protocol/link_id/name/unit 为低基数 tag,可 group by;
- VictoriaMetrics 行补充集群模式写 `/insert/0/influx/write` 说明。
- 无需改 API(后端契约未变)。

### 步骤4 完备文档

- `STORAGE_REFACTOR_SPEC.md`: 补「已实施」状态标记 + 新增「已实施格式」章节(实时值/SOE 完整行协议、后端写端点表)。
- 新增 `STORAGE_BACKEND_GUIDE.md`: 三层架构(行协议编码 → StorageBackend trait → 具体后端)、行协议格式完整 spec(tag/field 语义表)、后端扩展指南(TimescaleDB/PostgreSQL 实现 trait + make_backend 注册)、InfluxDB 1.x vs VictoriaMetrics 差异(写路径/集群/健康检查)、InfluxQL/PromQL 查询示例。
- `ARCHITECTURE.md`: 模块地图 scada_influx 条目、数据流图(加 StorageBackend trait 到两后端)、§7.1 Schema v12(soe_archive 加 category/protocol)、§7.2 三层架构与 tag 列表。

### 验证

- `cd master-frontend && npx vue-tsc -b` → EXIT 0;`npm test` → 14 文件/73 用例全绿。
- `cargo test --workspace` → 389 passed / 0 failed(104/102/Modbus/OPCUA/MQTT 无回归)。

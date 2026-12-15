> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# 需求记录：支持现场两列点表格式直接导入

> 状态：**待开发**（已确认方向，未动代码）
> 提出场景：牟平陆上风场接入，现场交付 YX.xls / YC.xls（两列：点号、信号名称）
> 关联：[POINT_MAPPING_NOTES.md](POINT_MAPPING_NOTES.md) · [POINT_IMPORT_SPLIT_NOTE.md](POINT_IMPORT_SPLIT_NOTE.md)

---

## 1. 需求

现场交付的点表通常只有**两列**（点号、信号名称），如：

```
点号,信号名称
0,事故总信号
1,110kV1101开关
...
```

当前程序 `POST /api/stations/{sid}/points/csv` **只接受 8 列完整模板**
（`pointId,targetName,category,asduTypeId,unit,scale,offset,invert`），
两列格式会全部判为坏行（`rec.len() < 4` → bad）。

**期望**：直接导入两列（或三列：点号,名称,类别）格式，程序自动推断
分类/ASDU 类型/IOA，不需要人工转成 8 列模板。

## 2. 设计方向（已确定，待实现）

### 2.1 导入 API 增加查询参数

```
POST /api/stations/{sid}/points/csv?category=YX&ioaBase=1
POST /api/stations/{sid}/points/csv?category=YC&ioaBase=16385
```

| 参数 | 含义 | 默认 |
|------|------|------|
| `category` | 两列/三列格式时的默认类别（YX/YC/SOE/KWH） | YC |
| `ioaBase` | 点号 → IOA 偏移（YX 惯例 1、YC 惯例 16385） | 1 |

### 2.2 列数自适应解析

| 列数 | 格式 | 推断逻辑 |
|------|------|---------|
| 2 列 | 点号,名称 | category=查询参数；typeId=按类别惯例；IOA=`ioaBase + 点号` |
| 3 列 | 点号,名称,类别 | 类别取第三列；typeId/IOA 同两列 |
| 4+ 列 | 完整模板 | 原行为不变（完全按模板字段） |

### 2.3 类别 → 默认 ASDU 类型映射

| 类别 | typeId | 说明 |
|------|--------|------|
| YX | 1 | M_SP_NA_1 单点遥信 |
| SOE | 2 | M_SP_TB_1 单点SOE |
| KWH | 15 | M_IT_NA_1 电度 |
| YC(默认) | 13 | M_ME_NC_1 短浮点遥测 |

### 2.4 涉及文件（实现时改动点）

| 文件 | 改动 |
|------|------|
| `crates/iec104master-app/src/scada_service.rs` | `import_points_csv` 增加 `default_category`、`ioa_base` 参数；列数自适应分支；`type_id_for_category()` 辅助函数 |
| `crates/iec104master-app/src/bin/scada_gatewayd.rs` | 路由加 `Query<ImportCsvQuery>`，透传参数；新增 `ImportCsvQuery` 结构 |
| 测试 | 新增两列（YX/YC 推断 IOA）、三列（类别取第三列）用例 |

> 注：已按上述方案实现过一次并通过 `cargo build`（含 3 个新增测试），
> 因需先评审已回滚，实现细节可参考 `git reflog` 或按本方向重做。

## 3. 边界与注意事项

1. **IOA 偏移是现场相关**：YX 从 1、YC 从 16385 是**惯例不绝对**，
   调用方必须显式传 `ioaBase`，程序不做隐式猜测（避免静默错位）
2. **默认类别 YC**：两列不带 category 参数时按 YC 处理（与现有 `rec[2]` 为空默认 YC 一致）
3. **YX/YC 分开导入**：两列格式天然适合分开调用（YX 一次、YC 一次），
   见 [POINT_IMPORT_SPLIT_NOTE.md](POINT_IMPORT_SPLIT_NOTE.md)
4. **IOA 不得重叠**：若 YX/YC 段冲突，后导入被 `INSERT OR IGNORE` 静默跳过
   （见 PROGRAM_ISSUES_REVIEW.md P1——该问题修复前靠分段错开规避）
5. **表头行**：`pointId` / `点号` 开头的行应跳过（当前只认 `pointId`，实现时可扩展）

## 4. 前端配套（可选）

- 控制台「子站管理 → 导入点表」增加"简单格式"入口：
  选择类别（YX/YC）+ 填 IOA 基址，上传两列 CSV
- 或保持 API 级支持，前端模板下载仍用 8 列完整格式

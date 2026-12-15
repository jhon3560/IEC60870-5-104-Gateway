> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# 备忘：点表分开导入（YX / YC 各自一个 CSV）

> 场景：现场点表 YX、YC 分开交付（如 `牟平陆上风电 YX.xls`、`牟平陆上风电 YC.xls`），
> 导入 SCADA 时应**分开生成、分开导入**，而不是强行合并成一个 CSV。
> 关联文档：[POINT_MAPPING_NOTES.md](POINT_MAPPING_NOTES.md)（映射规律）
> · [PROGRAM_ISSUES_REVIEW.md](PROGRAM_ISSUES_REVIEW.md)（程序问题）

---

## 1. 为什么分开导入

- 现场交付习惯：**YX 遥信、YC 遥测各一份点表**，点号各自从 0 连续编号
- 两者映射到 104 IOA 后落在**不同段**（本现场：YX→1~389、YC→16385~16775），天然不冲突
- 分开导入后，同一子站内两段点并存，互不影响，也更便于后续单独维护某类点

## 2. 本现场映射（牟平陆上风场实测）

| 类别 | 点号范围 | IOA 公式 | IOA 段 | ASDU |
|------|---------|---------|--------|------|
| YX 遥信 | 0~388 | `IOA = 点号 + 1` | 1~389 | 1（单点遥信）|
| YC 遥测 | 0~390 | `IOA = 点号 + 16385` | 16385~16775 | 13（短浮点遥测）|

> 惯例：遥信从 1 起（0 保留）、遥测常用 0x4000 段基址（点号 0 → 16385）。
> **不绝对**——接入新子站务必先确认映射（见 POINT_MAPPING_NOTES.md §3）。

## 3. 分开导入的操作（程序已支持）

```bash
TOKEN=<SCADA_GATEWAY_TOKEN>

# 第一步：导入 YX（389 点）
curl -s -X POST "http://127.0.0.1:9090/api/stations/RTU001/points/csv" \
  -H "Authorization: Bearer $TOKEN" \
  --data-binary @yx_points.csv
# → [389,0]

# 第二步：导入 YC（391 点）
curl -s -X POST "http://127.0.0.1:9090/api/stations/RTU001/points/csv" \
  -H "Authorization: Bearer $TOKEN" \
  --data-binary @yc_points.csv
# → [391,0]

# 验证：测点总数 = 389 + 391 = 780
curl -s "http://127.0.0.1:9090/api/stations/RTU001/points" \
  -H "Authorization: Bearer $TOKEN" | python3 -c "import json,sys;print(len(json.load(sys.stdin)))"
```

CSV 样例：
```
# yx_points.csv
pointId,targetName,category,asduTypeId,unit,scale,offset,invert
1,"事故总信号",YX,1,,1.0,0.0,false
2,"110kV1101开关",YX,1,,1.0,0.0,false

# yc_points.csv
pointId,targetName,category,asduTypeId,unit,scale,offset,invert
16385,"升压站_110kV酒能线首端电流",YC,13,,1.0,0.0,false
16386,"升压站_110kV酒能线首端有功",YC,13,,1.0,0.0,false
```

## 4. 程序支持性（实测确认）

- `bulk_create_points` 为**追加 + 事务**：多次导入逐次累加，不覆盖已有点
- 每次导入后自动 `reconcile` 重建运行时，**无需重启服务**
- 仅当 `(station_id, point_id)` 重复时跳过（返回 skipped 计数）
- 因此**只要两段 IOA 不重叠**，YX/YC 分开导入任意顺序均可

## 5. 注意事项

1. **IOA 不得重叠**：若两段地址冲突（如都从 1 起），后导入的被 `INSERT OR IGNORE` 静默跳过，
   且当前程序 `UNIQUE(station_id, point_id)` 无法区分 YX/YC 同号（见 PROGRAM_ISSUES_REVIEW.md P1）
2. **重导需先清空**：无批量删除 API，重新导入前需停服清 SQLite（见 POINT_MAPPING_NOTES.md §5.3）
3. **历史数据串名**：验证看最新时间戳数据，别被旧点名干扰（见 POINT_MAPPING_NOTES.md §5.4）
4. 每批导入后检查返回的 `[added, skipped]`，skipped>0 说明有冲突，需排查

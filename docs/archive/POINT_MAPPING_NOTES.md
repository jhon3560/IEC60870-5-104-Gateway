> ⚠️ **历史归档（不再维护，不代表当前实现）** —— 活文档见 [../README.md](../README.md)

# SCADA 点表配置转换注意事项

> 本文档记录在牟平陆上风场接入实践中遇到的点表配置问题与解决方案，
> 适用于「把现场提供的 Excel 点表导入 SCADA 网关」的场景。
> 最后更新: 2026-08-20

---

## 1. 核心结论（先看这个）

**Excel 点表的「点号」≠ 子站实际 104 协议 IOA。**

- Excel 点号是**展示序号**（通常从 0 或 1 连续递增）
- 子站实际 IOA 是另一套**信息体地址**（十六进制 0x4000+ 或 0x0001+ 段）
- 直接 `IOA = 点号` 或凭感觉加偏移 **必然错位**，且错位后数据"看起来有值但全串位"
  （典型症状：台数出现小数、电流值显示成功率量级、点名字和数据对不上）

**正解**：必须找到**权威映射**（channel CSV / 子站配置导出），确认 `点号 → IOA` 的精确对应关系。

---

## 2. 标准映射规律（本现场实测）

牟平陆上风场（子站 193.100.100.80:2405，公共地址 1）：

| 类别 | Excel 点号范围 | 实际 IOA 公式 | IOA 范围 | ASDU 类型 |
|------|--------------|--------------|---------|----------|
| YX 遥信 | 0 ~ 388 (389点) | `IOA = 点号 + 1` | 1 ~ 389 | 1 (M_SP_NA_1 单点遥信) |
| YC 遥测 | 0 ~ 390 (391点) | `IOA = 点号 + 16385` | 16385 ~ 16775 | 13 (M_ME_NC_1 短浮点) |

> 从 conf.zip 的 `conf/channel/20.csv` 确认：`tag_id 1 → tag_addr 16385`，
> 差值恒为 **16384 (0x4000)**；YX 段 `tag_id 600 → tag_addr 1`。

**⚠️ 不要假设偏移固定**：每个现场的 104 转发装置（南瑞/积成等）点表基址不同，
必须现场确认。上面只是牟平这一家的实测值。

---

## 3. 如何找到权威映射（推荐顺序）

1. **首选：现场提供的转发配置导出**（如 `conf.zip` / `point_table.csv` / `channel/*.csv`）
   - 找 `channel/20.csv` 这类 `iec104_master` 通道文件，格式：
     ```
     #tag_id,tag_addr,tag_name,table_name,tag_key,field_key,...
     1,16385,AI0001,hisdb,...
     ```
   - `tag_addr` 列 = 真实 104 IOA，`tag_id` 列与 Excel 点号（+1）对应
2. **次选：抓包 + 总召**（无配置文件时）
   - 对子站发起**总召（GI）**，子站会上送全部点
   - 用 tcpdump 抓 `2405` 端口流量，解析 I 帧 ASDU 提取 `(IOA, 值)`
   - 用**值的量级/语义**反推 Excel 点名与 IOA 的对应（如 49.99≈有功功率、1.35≈电流）
   - 局限：YX 遥信平时常值不上送，只有变位才上报（COT=20），总召可能看不到全部
3. **最可靠：向子站厂家要 104 点表**（含 IOA 列），避免猜测

---

## 4. 抓包解析 IOA 的要点

- 服务器上抓包：`tcpdump -i any -nn 'tcp port 2405' -w /tmp/gi.pcap`
- **IEC104 APDU 结构**（注意不是 `68 len 68`）：
  ```
  68 [len] [控制域 4B] [type] [vsq] [COT 2B] [CA 2B] [IOA 3B 小端] [数据]
  ```
- type=13 短浮点遥测(数据 5B: float32 + QDS)、type=1/2 单点遥信/SOE(1B)
- **TCP 会分片**：必须按包提取 TCP 载荷后重组，或在抓包机上直接用
  解析 pcap 二进制的脚本（跳过 SLL2 20B + IP + TCP 头）
- 用 tcpdump 文本 `-XX` 输出时，注意应用数据起始偏移会随 TCP options 变化，
  建议直接用 python 读 pcap 二进制（`struct` 解析），别用文本行偏移

---

## 5. 导入 SCADA 的注意事项

### 5.1 CSV 格式（模板为准）
```
pointId,targetName,category,asduTypeId,unit,scale,offset,invert
155,"事故总信号",YX,1,,1.0,0.0,false
16385,"升压站_110kV酒能线首端电流",YC,13,,1.0,0.0,false
```
- 导入 API：`POST /api/stations/{stationId}/points/csv`（body 为 CSV 原文）
- 首行表头、`#` 注释行自动跳过；返回 `[新增数, 跳过数]`

### 5.2 唯一约束陷阱（重要）
- 数据库 `points` 表有 **`UNIQUE(station_id, point_id)`**
- **YX 和 YC 的 IOA 不能重叠**（即使类型不同）
- 若两段地址重叠，导入时后者会被 `INSERT OR IGNORE` 静默跳过
- 导入后务必确认 `测点数 = Excel 总行数`，否则有重叠丢点

### 5.3 重新导入前必须清空旧点表
- **没有批量删除 API**，需直接操作 SQLite：
  ```bash
  systemctl stop scada-gateway
  python3 -c "
  import sqlite3
  c = sqlite3.connect('/opt/scada-gateway/data/scada.db')
  c.execute('DELETE FROM points')
  c.execute(\"DELETE FROM sqlite_sequence WHERE name='points'\")
  c.commit()"
  systemctl start scada-gateway
  ```
- 清空后重新导入，否则旧点 + 新点混在一起（导入是追加不是替换）

### 5.4 历史数据会"串名"（易误判）
- InfluxDB `scada_yc` / `scada_yx` 中 `name` 是随点一起写入的字段
- **旧点表写入的历史记录保留旧点名**，新点表生效后新数据才用新名
- 验证时必须看**最新时间戳**的数据，不要被历史记录误导（曾经误判"仍错位"）
- 如需干净展示，可删掉旧数据：`DELETE FROM scada_yc`（InfluxDB 1.x 按 tag 删）

---

## 6. 验证清单（导入后必查）

| 检查项 | 方法 | 通过标准 |
|--------|------|---------|
| 测点数 | `GET /api/stations/{sid}/points` 计数 | = Excel 总点数 |
| 链路收数 | `GET /api/status` 看 rxPoints 增长 | 持续增长 |
| 入库 | InfluxDB `SHOW MEASUREMENTS` | 出现 scada_yc / scada_yx |
| 抽样点名 | 查 3-5 个点 `SELECT "name",value FROM scada_yc WHERE point_id='X'` | 点名与 Excel 一致 |
| 值合理性 | 台数/开关类应为整数，功率量级正确 | 无小数台数、无串位 |

**警惕信号**：
- 台数/档位出现小数 → 遥测点错位
- 电流显示成 0.x / 功率显示成 1、2 → 量级错（可能是 float 当整数解析或错位）
- 点名字对但值离谱 → 该点本身未变位（YX）或通道异常

---

## 7. 本次事故复盘（牟平接入）

1. 误用 `IOA = 16386 + 点号`（差 1）→ 全部 YC 点错位 1 位
2. 症状：台数 25.5、容量 1/2、电流值像功率
3. 排查：抓包总召 → 提取真实 IOA 段 → 发现 conf.zip 的 channel/20.csv 权威映射
4. 修复：YX = 点号+1（1~389）、YC = 点号+16385（16385~16775）→ 重新导入 → 数据正确

**教训**：点表转换前先找权威映射文件，验证公式后再批量导入；
导入后看最新时间戳数据，别让历史数据干扰判断。

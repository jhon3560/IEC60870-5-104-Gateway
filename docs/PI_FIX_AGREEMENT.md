# pi agent 编码任务 · Modbus 步骤 3(点表映射四区 + 数据类型/字节序 + schema v9→v10)

> 背景: 步骤1/2 已交付三种 transport(TCP/UDP/RTU)与 ModbusMaster 轮询读寄存器→YC。
> 步骤3 完善点表映射: 四区(线圈/离散输入/输入寄存器/保持寄存器)+ 数据类型 + 字节序 + schema 扩展。
> 关键: 变位 SOE 已在 scada_runtime::dispatch 里协议无关地做了(比较 EngineeredPoint.value 变化),
> Modbus 只要把 YX 类点值映射成 SinglePoint(MSpNa1)即自动触发 SOE,无需额外实现。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104 逻辑。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 3 任务(单提交 feat(modbus): 步骤3 ...)

### 1. points 表 schema 扩展(v9→v10 幂等迁移)

新增三列(均 TEXT NOT NULL DEFAULT '',兼容存量 104 点表):
- modbus_area —— 线圈区取值: coil / discrete / input_reg / holding_reg;空=非 Modbus
- modbus_data_type —— u16 / i16 / u32 / i32 / f32 / f32_bcd 等;空=非 Modbus
- modbus_byte_order —— big / little / word_swap;默认 big

迁移幂等: 探测三列是否存在,已存在跳过 ALTER(参考 v8→v9 写法)。

### 2. Point 结构 + CRUD 贯通

- scada_db::Point 加三字段;list_points/get/create/update 全链路贯通;
- scada_service::PointArgs 加三字段(serde default 空串),to_point 贯通;
- 前端点表类型(api/scada.ts PointConfig)加三字段(可选,默认空)。

### 3. ModbusMaster 点表映射(四区 + 数据类型 + 字节序)

轮询引擎按点表(而非固定范围)驱动:
- ModbusConfig 改为持有点表(Vec<Point> 或点表快照),轮询按点的 area 分组:
  - coil → read_coils
  - discrete → read_discrete_inputs
  - input_reg → read_input_registers
  - holding_reg → read_holding_registers
- 同 area 连续地址合并批量读(简单版: 按地址排序后相邻合并,间距<=某阈值);
- 值解码按 data_type + byte_order:
  - u16/i16: 单寄存器,byte_order 忽略(或 big);
  - u32/i32/f32: 双寄存器,byte_order 决定字顺序(big=高字在前, little=低字在前, word_swap=交换);
- 映射成 DataPoint:
  - coil/discrete → asdu_type=MSpNa1, value=SinglePoint(bool), category=YX;
  - input_reg/holding_reg 数值型 → asdu_type=MMeNc1, value=ShortFloat(f32), category=YC;
  - holding_reg 累计量(KWH) → asdu_type=MItNa1, value=IntegratedTotal, category=KWH;
- ioa = 寄存器地址(保持 step1 语义),ca = 从站号;

### 4. 单元测试

- 数据类型解码: u16/i16/u32/i32/f32 + big/little/word_swap 字节序,各断言正确值;
- 四区映射: coil/discrete→SinglePoint, input/holding→ShortFloat;
- 变位 SOE: YX 点值翻转两次,断言 dispatch 产生 SoeRecord(若接入 dispatch 路径)。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(含数据类型/字节序/四区映射测试);
2. cargo test --workspace 全绿(104 不回归);
3. 前端 vue-tsc(若动了 api/scada.ts)+ 中文提交信息 feat(modbus): 步骤3 ...,单提交;
4. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### Modbus 步骤3 编码结果(2026-08-27)

**1. points 表 schema 扩展(v9→v10 幂等迁移)**
- 新增 modbus_area / modbus_data_type / modbus_byte_order 三列(均 TEXT NOT NULL DEFAULT '',字节序默认 'big');逐列探测已存在则跳过 ALTER,幂等可重跑。

**2. Point 结构 + CRUD 贯通**
- scada_db::Point 加三字段,list_points/get/create/update/bulk_create_points/import_points_replace 全链路贯通;scada_service::PointArgs 加三字段(serde default),to_point 贯通;前端 api/scada.ts PointConfig/PointArgs 加三字段(可选)。

**3. ModbusMaster 点表映射(四区 + 数据类型 + 字节序)**
- ModbusConfig 改为持有点表 Vec<Point>,轮询按 area 分组(coil/discrete/input_reg/holding_reg),同区连续地址合并批量读;
- 值解码按 data_type + byte_order: u16/i16 单寄存器,u32/i32/f32 双寄存器(big=高字在前, little/word_swap=低字在前);
- 映射: coil/discrete→MSpNa1 SinglePoint(YX), input/holding→MMeNc1 ShortFloat(YC), KWH→MItNa1 IntegratedTotal;ioa=寄存器地址。

**4. 单元测试**
- 新增 v9→v10 迁移幂等测试、数据类型/字节序解码测试、四区映射端到端测试。

**测试**
- `cargo test -p iec104master-app`: **53 用例,0 失败**。
- `cargo test --workspace`: **37 套件,0 失败**(104 不回归)。
- 前端 `vue-tsc`: 通过。

**提交**
- `124d06f` feat(modbus): 步骤3 — 点表四区映射 + 数据类型/字节序 + schema v9→v10

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

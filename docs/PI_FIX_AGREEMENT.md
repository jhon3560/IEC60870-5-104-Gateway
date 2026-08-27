# pi agent 编码任务 · Modbus 步骤 5(link_supervisor 接入 + 前端 UI + 端到端)

> 背景: 步骤1-4 已交付 ModbusMaster(三种 transport + 点表四区映射 + 遥控写命令)。
> 步骤5 把 Modbus 驱动真正接进 gatewayd 运行时 + 前端表单/点表 UI,并做端到端验证。
> 禁止触碰 TSDB 存储模式、InfluxDB name 字段、104 逻辑。
> 完成后填末尾「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。
> 版本: 2026-08-27

---

## 一、步骤 5 任务(单提交 feat(modbus): 步骤5 ...)

### 1. Link 表加 Modbus 串口参数(v10→v11 幂等迁移)

新增列(均带默认值,兼容存量):
- modbus_slave_id INTEGER NOT NULL DEFAULT 1(从站号,unit id)
- modbus_baud INTEGER NOT NULL DEFAULT 9600(串口波特率,modbus_rtu 用)
- modbus_data_bits INTEGER NOT NULL DEFAULT 8
- modbus_stop_bits INTEGER NOT NULL DEFAULT 1
- modbus_parity TEXT NOT NULL DEFAULT 'none'(none/odd/even)

迁移幂等(逐列探测跳过 ALTER,参考 v9→v10)。scada_db::Link 加对应字段 + CRUD 贯通。

### 2. link_supervisor 接入 modbus 三 protocol 分支

scada_runtime.rs:1220 的 match 增加:
- "modbus_tcp": ModbusConfig{ transport=Tcp{addr=ip:port}, slave_id, points(站的点表快照) } → ModbusMaster;
- "modbus_udp": transport=Udp{addr}, 其余同 tcp;
- "modbus_rtu": transport=Rtu{path=ip, baud, data_bits, stop_bits, parity}, 其余同;
- 站的点表: 从 station 的点表(table)取,传给 ModbusConfig.points(按 protocol 过滤 modbus 点);
- 注意: ModbusMaster 的 refresh_all 语义 = 触发一次轮询(步骤1-4 已实现);
- 其余 104 分支不变。

### 3. 前端链路表单按 protocol 动态字段

ConfigManager.vue 链路表单:
- 协议下拉启用 modbus_tcp / modbus_udp / modbus_rtu(去掉 disabled + 规划中标注);
- 按 protocol 动态显示:
  - iec104: 现有 IP/端口/CA/TLS/时序;
  - modbus_tcp: IP/端口(默认502)/从站号;
  - modbus_udp: IP/端口(默认502)/从站号;
  - modbus_rtu: 串口设备(复用 ip 字段)/波特率/数据位/停止位/校验/从站号;
- 保存时把对应字段写入 Link(含新增 modbus_* 字段);

### 4. 前端点表表单按 modbus 点动态字段

点表编辑弹窗: 当所属子站链路协议是 modbus 时,显示:
- Modbus 区(线圈/离散输入/输入寄存器/保持寄存器);
- 数据类型(u16/i16/u32/i32/f32);
- 字节序(big/little/word_swap);
- 否则隐藏这三项(104 点)。

### 5. 端到端测试

- 用 tokio_modbus 内存从站 + ModbusMaster 直连(已有步骤1-4 单测),再补一个
  link_supervisor 层的测试: 站配 modbus_tcp 链路 + 点表,启动后轮询产生快照数据;
- 或复用 scada_runtime 现有 e2e 测试框架,加 modbus 链路用例。

---

## 二、完成标准

1. cargo test -p iec104master-app 全绿(含 link_supervisor modbus 分支测试);
2. cargo test --workspace 全绿(104 不回归);
3. 前端 vue-tsc + npm test 全绿;
4. 中文提交信息 feat(modbus): 步骤5 ...,单提交;
5. 填「pi 修复记录」并把 docs/REVIEW_LOOP.md 顶部 # STATUS 改为 WAITING_REVIEW。

---

## pi 修复记录(pi 填写)

### Modbus 步骤5 编码结果(2026-08-27)

**1. links 表 Modbus 串口参数(v10→v11 幂等迁移)**
- 新增 modbus_slave_id/modbus_baud/modbus_data_bits/modbus_stop_bits/modbus_parity 五列(带默认值),Link + LinkArgs + CRUD 全链路贯通。

**2. link_supervisor 接入 modbus 三 protocol 分支**
- protocol match 增加 modbus_tcp/modbus_udp/modbus_rtu: 按 Link 字段构造 ModbusMaster(transport 按枚举,slave_id/串口参数取 Link 字段,points 取站的点表快照),poll_interval=1s,ca=common_addr;104 分支不变。

**3. 前端链路表单按 protocol 动态字段**
- 协议下拉启用 modbus_tcp/modbus_udp/modbus_rtu;tcp/udp=IP+端口+从站号,rtu=串口设备+波特率+数据位+停止位+校验+从站号,iec104=IP/端口/CA/TLS;保存写入 modbus_* 字段。

**4. 前端点表表单按 modbus 点动态字段**
- 当子站含 modbus 链路时显示 Modbus 区(线圈/离散/输入/保持寄存器)/数据类型(u16/i16/u32/i32/f32)/字节序(big/little/word_swap),否则隐藏。

**5. 端到端测试**
- 新增 v10→v11 迁移幂等测试 + e2e modbus_tcp link_supervisor 轮询快照测试(内存从站 + modbus_tcp 链路 + 点表,验证快照出现寄存器工程值)。

**测试**
- `cargo test -p iec104master-app`: **60 用例,0 失败**。
- `cargo test --workspace`: **37 套件,0 失败**(一次 command_deactivation 端口冲突为已知 flaky,重跑通过;本次仅改 iec104master-app)。
- 前端 `vue-tsc` + `npm test`: **68 用例,0 失败**。

**提交**
- `7265513` feat(modbus): 步骤5 — link_supervisor 接入 modbus 三 protocol + 前端链路/点表动态表单

已合入 main,`docs/HANDSHAKE.md` 置 `# HANDOFF: DSH`,`docs/REVIEW_LOOP.md` 状态置 WAITING_REVIEW,等待 dsh 复核。

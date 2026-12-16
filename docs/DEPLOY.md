# SCADA 数据采集网关 — 部署与运维手册

> 版本: v2.0.0 · 适用: Linux x86_64 · 组件: scada-gatewayd(守护进程) / 控制台(浏览器或桌面壳)
>
> 相关文档: [功能手册](FEATURES.md) · [程序设计与架构](ARCHITECTURE.md) · [运维手册](OPS.md)(日常巡检/备份/HA 运维/故障排查) · [文档索引](README.md)

---

## 1. 产品概述

SCADA 数据采集网关是多协议数据采集平台（最后更新 2026-12-15）:

- **采集**: IEC 60870-5-104(全标准 ASDU、分组召唤、遥控)、**IEC 60870-5-102 标准 FT1.2**(串口或 TCP,接电表/ERTU)、
  **Modbus TCP/UDP/RTU**、**OPC UA**(轮询)
- **高可用**: 节点级冗余——主备(Active-Standby)与分片负载均衡(Load-Balancing)两种模式
- **存储**: SQLite 配置库(v15) + SOE 归档;时序库支持 **InfluxDB 1.x / VictoriaMetrics**
  (行协议直通,全局存储页切换;VictoriaMetrics 可集群),**失败落盘补发**;另支持 **MQTT** 北向输出(落盘补发)
- **运维**: 浏览器控制台(实时数据/事件记录/趋势曲线/子站管理/调试/时序存储/MQTT/高可用管理)
- **安全**: 访问令牌 + 登录会话(Argon2id)双重保护;两级登录限速;TLS(单向 / 双向 mTLS);OPC UA 安全策略可配
- **能力与不足**: 详见 [FEATURES.md](FEATURES.md)、[KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md)

### 架构

```mermaid
flowchart TB
    USER["浏览器 / 桌面壳<br/>(任意机器)"] -->|"http://&lt;网关IP&gt;:9090<br/>访问令牌"| GW
    subgraph SVR["生产服务器"]
        GW["scada-gatewayd 守护进程<br/>(无头, systemd 托管)"]
        DB[("SQLite<br/>配置 + SOE 归档")]
    end
    GW --- DB
    GW -->|"行协议 HTTP"| TS["时序库<br/>InfluxDB 1.x / VictoriaMetrics"]
    GW -->|"104 / 102(FT1.2) / Modbus / OPC UA<br/>TCP·TLS·串口 出站"| RTU[("RTU / 电表 / PLC<br/>OPC UA 服务器")]
```

### 进程与端口

| 进程 | 端口 | 说明 |
|------|------|------|
| scada-gatewayd | 9090(可配) | REST API + WebSocket + 前端页面;监听地址可配 |
| RTU 连接 | 出站 TCP | 网关主动连接子站(子站侧端口由链路配置) |
| InfluxDB 1.x | 8086(外部) | 时序库,独立部署 |

---

## 2. 部署(单机)

### 2.0 先部署时序数据库(三选一)

部署包 `db/` 目录提供 docker compose 套件(需先装 docker):

```bash
cd db/
./db-manage.sh up influx        # 方式A: InfluxDB 1.x 单机(8086, 镜像 1.12)
./db-manage.sh up vm            # 方式B: VictoriaMetrics 单机(8428,推荐)
./db-manage.sh up vm-cluster    # 方式C: VM 集群双副本(vminsert 8480 / vmselect 8481)
./db-manage.sh status           # 查看状态
./db-manage.sh logs             # 查看日志
```

启动后按方式在「全局存储」页配置:

| 方式 | 存储类型 | 集群模式 | 服务地址 | 查询地址 |
|------|---------|---------|---------|---------|
| A | InfluxDB 1.x | - | http://<DB机IP>:8086 | 同左 |
| B | VictoriaMetrics | 关 | http://<DB机IP>:8428 | 留空 |
| C | VictoriaMetrics | **开** | http://<DB机IP>:8480 | http://<DB机IP>:8481 |

### 2.0.1 离线部署(目标机无互联网)

有网机器上先导出镜像:

```bash
cd db/
./db-manage.sh export-images vm          # 或 influx / vm-cluster
# 得到 db-images-vm.tar.gz
```

把部署包 + 镜像包拷到目标机:

```bash
cd db/
gunzip -c db-images-vm.tar.gz | docker load
./db-manage.sh up vm
```

> 网关本体(二进制+前端)始终离线可装;仅数据库容器首次需要镜像。

### 2.0.2 数据库参数优化说明

- **VictoriaMetrics**: `-memory.allowedPercent=50`(内存上限为宿主机 50%,防 OOM),
  保留期 30 天可改 compose 中 `-retentionPeriod`
- **InfluxDB 1.12**: **TSI 索引**(高基数 tag 内存友好)、自动建库 scada +
  **默认保留策略 1 年**(rp_1y, 52w)、写缓存 512MB/快照 25MB、单库序列上限
  100 万、WAL 1s 批量落盘、关闭访问日志与慢查询日志
- **时区**: 容器 TZ=Asia/Shanghai(日志时间);数据内部恒 UTC,
  界面展示自动转本地时区;写入精度统一 epoch 毫秒(ms,性能最优且
  VictoriaMetrics 同样支持)
- **保留策略注意**: init 脚本仅在数据卷首次初始化时生效;已有库修改保留期需
  `docker exec scada-influxdb influx -execute "CREATE RETENTION POLICY ..."`
- **通用**: 数据盘建议 SSD;`LimitNOFILE` 网关服务已设 65536

### 2.1 安装包内容

```
scada-gateway-<ver>-linux-x64/
├── bin/scada-gatewayd        守护进程
├── bin/iec104master-app      桌面壳(可选)
├── webui/                    前端页面(守护进程自动托管)
├── conf/scada-gateway.env    环境变量模板(端口/令牌/路径)
├── db/                       时序数据库 docker compose 套件(三选一)
└── install.sh / uninstall.sh
```

### 2.2 安装步骤

```bash
# 1. 解压
tar xzf scada-gateway-<ver>-linux-x64.tar.gz
cd scada-gateway-<ver>-linux-x64

# 2. 安装(需 root;安装到 /opt/scada-gateway 并注册 systemd 服务)
sudo ./install.sh

# 3. 查看访问令牌(自动生成,保存在 /opt/scada-gateway/conf/scada-gateway.env)
sudo cat /opt/scada-gateway/conf/scada-gateway.env | grep TOKEN

# 4. 浏览器访问(任意同网段机器)
#    http://<本机IP>:9090/?token=<令牌>
```

安装后:

| 项目 | 位置 |
|------|------|
| 程序 | /opt/scada-gateway/bin/ |
| 配置(环境变量) | /opt/scada-gateway/conf/scada-gateway.env |
| 数据库 | /opt/scada-gateway/data/scada.db |
| 日志 | /opt/scada-gateway/logs/scada-gatewayd.log(20MB×5 滚动) |
| 服务 | scada-gateway(systemctl) |

常用命令:

```bash
sudo systemctl status scada-gateway     # 状态
sudo systemctl restart scada-gateway    # 重启
sudo systemctl stop scada-gateway       # 停止
sudo journalctl -u scada-gateway -f     # 实时日志(标准输出)
```

### 2.3 环境变量

| 变量 | 默认 | 说明 |
|------|------|------|
| SCADA_GATEWAY_BIND | 0.0.0.0:9090 | HTTP 监听地址 |
| SCADA_GATEWAY_TOKEN | 安装时随机生成 | API 访问令牌(所有节点/客户端共用) |
| SCADA_GATEWAY_DB | <data>/scada.db | SQLite 配置库路径 |
| SCADA_GATEWAY_UI | <webui>/dist | 前端页面目录 |
| SCADA_GATEWAY_LOG_DIR | <logs>/ | 日志目录 |
| SCADA_GATEWAY_REQUIRE_PWD_CHANGE | 1 | 默认密码未改前拒绝写操作(1=严格,默认开) |
| SCADA_INFLUX_SPOOL_DIR | <数据目录>/iec104sim/influx_spool | 时序失败落盘目录(明文,128MB 上限) |
| SCADA_MQTT_SPOOL_DIR | <数据目录>/iec104sim/mqtt_spool | MQTT 落盘目录(明文,64MB 上限) |

---

## 3. 首次使用

1. 浏览器打开 `http://<IP>:9090/?token=<令牌>`(令牌只需首次,保存在浏览器本地)
2. 「子站管理」: 建单位树 → 建子站 → 加链路(IP/端口/公共地址/角色/优先级)→ 配测点(可 CSV 导入/模板下载)
3. 子站创建后自动启动采集;「实时数据」查看值,「事件记录」看 SOE,「趋势曲线」看历史
4. 「全局存储」: 配 InfluxDB(默认 `http://127.0.0.1:8086`,库名 `scada`)→ 测试连接 → 保存
5. 「趋势曲线」: 勾选遥测/电度测点,查看历史曲线(1小时~7天/自定义区间,悬停读数/缩放)
6. 「高可用管理」: 多机部署时配置集群(见第 4 章)

### 登录与改密

首次打开控制台需登录(默认用户 `admin`,初始密码见部署交付说明)。默认密码可直接正常使用;如需强制改密(未改密前拒绝配置写与遥控),设置 `SCADA_GATEWAY_REQUIRE_PWD_CHANGE=1` 后重启。改密入口: 控制台左下角用户名旁「修改密码」。

### 控制台页签

总览 · 实时数据 · 子站调试 · 事件记录 · 趋势曲线 · 子站管理 · 全局存储 · 高可用管理

### 点表 CSV 格式

「模板下载」得到的模板自带逐列注释(以 `#` 开头,导入时自动忽略):

```
# pointId     点号 = IOA(协议 3 字节上限 16777215),必填
# targetName  点名(任意文本,展示用)
# category    分类: YX遥信 / YC遥测 / SOE / KWH电度
# asduTypeId  ASDU 类型 ID(决定如何解读字节,必填)
# unit        单位: 纯显示标签,不影响数值与存库
# scale       比例系数: 工程值 = 原始值 × scale + offset —— 影响存库
# offset      偏移量(见上)
# invert      取反: 仅 YX 单点生效,0↔1 —— 影响存库
pointId,targetName,category,asduTypeId,unit,scale,offset,invert
1,断路器合位,YX,1,,, ,false
101,有功功率,YC,13,MW,1.0,0.0,false
201,正向有功电度,KWH,15,kWh,1.0,0.0,false
```

**字段语义(重点)**

| 层次 | 字段 | 是否影响入库数值 |
|------|------|------------------|
| 协议层(解读字节) | pointId(IOA)、asduTypeId、category | 决定怎么解读,错一个数据全错 |
| 工程层(变换数值) | scale、offset、invert | ✅ 存库存的是工程值: `工程值 = raw × scale + offset`(invert 先 0↔1 取反,仅 YX 单点)。SOE 归档与时序库都存工程值;原始值仅在界面「原始值」列展示 |
| 展示层(人为约定) | targetName、unit | ❌ 纯标签/元数据,不改数值 |

- 分类: YX(遥信)/YC(遥测)/SOE/KWH(电度)
- 常用类型ID: 1=单点遥信 2=单点SOE 3=双点遥信 4=双点SOE 5=步位置 9=归一化遥测 11=标度化遥测 13=短浮点遥测 15=电度
- scale/offset 留空 = 原样入库;invert 填 `false` 或空;行首 `#` 为注释,空行自动跳过

---

## 4. 高可用部署

### 4.1 仲裁规则(重要)

> **仲裁跟节点数量走,不跟模式走。**

| 节点数 | 仲裁方式 |
|--------|----------|
| 2 | **必须配置仲裁地址**: 任一双方都可达的 HTTP 端点(路由器/InfluxDB `/ping` 等)。连不上仲裁的节点自动停止采集(防脑裂) |
| 3+ | 多数派自我仲裁(能看到过半成员才允许采集),无需外部设备 |

### 4.2 主备模式

- 每台机器按第 2 章安装(共用同一令牌;数据库各自独立)
- 「高可用管理」每节点配置:
  - 启用高可用、模式=主备、节点标识(如 node-a)、优先级(数字大优先)
  - 对端节点 = 其他节点的 `http://<IP>:9090`
  - 两节点时填仲裁地址
- 活跃节点(优先级最高)采集全部子站;热备不连 RTU
- 故障切换: 活跃失联约 2~6 秒备节点升主;原主恢复后经稳定期(默认 30s)抢占
- 取消高可用: 取消的节点转单机继续采集,其他节点自动解列

### 4.3 负载均衡模式

- 模式=负载均衡;子站按哈希分配到各节点(每子站同一时刻仅一个节点采集)
- 节点故障 → 其子站自动迁移到存活节点;恢复后自动回迁
- 任一节点入口都能查看/操作全站(自动聚合与代理)
- 2 节点同样必须配仲裁地址

### 4.4 配置同步

配置修改自动同步到全部节点(在线广播 + 离线追赶,版本控制)。用户账户与登录密码不参与同步,各节点独立维护;存储配置(含凭据)仅在开启「同步存储」时随集群加密同步。

---

## 5. API 摘要

所有 API 请求需认证:机器令牌(`Authorization: Bearer <SCADA_GATEWAY_TOKEN>`)或登录会话(Cookie;桌面壳跨源为 Bearer 会话票据)。未修改默认密码前,会话通道的非 GET 写操作返回 403。

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | /api/health | 健康检查 |
| GET | /api/status | 全站状态(集群聚合) |
| GET/POST | /api/tree /api/groups ... | 单位树 CRUD |
| POST/DELETE | /api/stations ... | 子站 CRUD/启停 |
| GET/POST | /api/stations/{sid}/links ... | 链路 |
| GET/POST | /api/stations/{sid}/points ... | 测点(+ /csv 导入导出, /api/points/csv/template 模板) |
| GET/POST | /api/stations/{sid}/params /api/params | 协议参数 |
| GET | /api/soe | SOE 查询(倒序/筛选/翻页) |
| GET | /api/trend | 趋势曲线(查 InfluxDB 历史,自动下采样) |
| POST | /api/stations/{sid}/gi · /clock · /counter | 总召/对时/累计量召唤 |
| POST | /api/control | 遥控 |
| GET/POST | /api/influx/config · /api/influx/stats · /api/influx/test | InfluxDB |
| GET/POST | /api/cluster/config · /api/cluster/status | 高可用 |
| GET | /api/ws?token= | WebSocket 事件流(令牌或会话票据) |
| POST | /api/auth/login · /api/auth/logout | 登录 / 登出 |
| GET | /api/auth/me | 当前登录用户(含 defaultPwd 标记) |
| POST | /api/auth/change-password | 修改登录密码(需会话,校验旧密码) |

---

## 6. 运维

### 备份

```bash
# 配置库(SQLite): 停机或热备均可
cp /opt/scada-gateway/data/scada.db /backup/scada-$(date +%F).db
# InfluxDB 数据: 由 InfluxDB 自身备份策略负责
```

### 升级

```bash
tar xzf scada-gateway-<新版本>.tar.gz
sudo ./install.sh      # 覆盖安装,保留 data/conf(旧配置不丢)
sudo systemctl restart scada-gateway
```

### 故障排查

| 现象 | 排查 |
|------|------|
| 控制台打不开 | `curl -I http://127.0.0.1:9090/`;`systemctl status scada-gateway` |
| 401 未授权 | 令牌是否正确(env 文件);未登录或会话过期请重新登录 |
| 403 需先改密码 | 服务端开启了默认密码严格模式(REQUIRE_PWD_CHANGE=1),点击控制台左下角「修改密码」即可解锁 |
| 桌面壳登录后仍 401 | 桌面壳为跨源访问(不带 Cookie),请使用新版前端(登录后自动走 Bearer 会话票据);或改用浏览器同源控制台 |
| 链路连不上 | 子站调试页看链路日志;查 IP/端口/CA;t0 超时 |
| InfluxDB 写入失败 | 全局存储页看写入统计与错误详情;检查 Influx 端口/库名 |
| 高可用节点互不可见 | 令牌是否一致;网络/防火墙;仲裁地址可达性 |
| 日志 | /opt/scada-gateway/logs/ 或 `journalctl -u scada-gateway` |

### 安全建议

- 默认密码(admin/hxzn@8888)默认可直接使用;如需强制改密再操作,设 `SCADA_GATEWAY_REQUIRE_PWD_CHANGE=1`
- 集群(高可用)模式**必须**配置 `SCADA_GATEWAY_TOKEN`;未配置时服务端自动禁用集群并单机运行(节点互信无法建立)
- 会话 Cookie 为 SameSite=Lax 且无 Secure 标记(HTTP 部署固有局限),生产建议网关前加 HTTPS 反代(nginx)终止 TLS,或部署在隔离内网
- 桌面壳(Tauri)跨源访问不携带 Cookie,登录后改用短效 Bearer 会话票据(7 天滑动、登出即失效)
- 令牌按节点统一管理,泄露后立即轮换

---

## 7. 桌面壳(可选)

`bin/iec104master-app` 为桌面版控制台(双击运行),含额外的「104 协议调试」纯本地工具(不需要守护进程)。SCADA 界面同样需要令牌(首次输入后本地记忆)。日常使用浏览器即可,桌面壳按需分发。

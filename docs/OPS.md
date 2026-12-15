# SCADA 数据采集网关 — 运维手册

> 版本 v2.0.0 · 部署前提：已完成 DEPLOY.md 的安装；本手册覆盖日常运维、巡检、备份、HA 运维、安全运维与故障排查。

## 1. 服务管理

### 1.1 服务单元

| 安装方式 | 服务名 | 安装目录 | 说明 |
|----------|--------|----------|------|
| 系统级（root） | `scada-gateway` | `/opt/scada-gateway` | `systemctl` 管理 |
| 用户级 | `scada-gateway`（user bus） | `~/.scada-gateway` | `systemctl --user` 管理，需 `loginctl enable-linger` |

```bash
# 系统级
systemctl status scada-gateway
systemctl restart scada-gateway
systemctl stop scada-gateway
journalctl -u scada-gateway -f            # 跟随日志

# 用户级(开发/测试环境)
systemctl --user status scada-gateway
journalctl --user -u scada-gateway -f
```

### 1.2 配置变更生效

环境变量（`/opt/scada-gateway/conf/scada-gateway.env`）：

| 变量 | 默认 | 说明 |
|------|------|------|
| `SCADA_GATEWAY_TOKEN` | 安装时随机生成 | 机器令牌；**集群所有节点必须一致**；改后 `systemctl restart` 生效 |
| `SCADA_GATEWAY_BIND` | `0.0.0.0:9090` | 监听地址；仅本机使用可改 `127.0.0.1:9090` |
| `SCADA_GATEWAY_DB` | `~/.local/share/com.iec104master.dev/scada.db` | 配置库路径（调试多实例用） |
| `SCADA_GATEWAY_LOG_DIR` | 数据目录下 logs/ | 文件日志目录 |

改环境变量后 `systemctl restart scada-gateway`。业务配置（子站/链路/测点/存储/集群）走控制台，**热生效，无需重启**。

## 2. 日常巡检（建议每日/交接班）

```bash
TOKEN=<令牌>
BASE=http://127.0.0.1:9090
AUTH="Authorization: Bearer $TOKEN"

# 1. 进程与端口
curl -s -H "$AUTH" $BASE/api/health

# 2. 全站状态(链路 online 数量、最近数据时间)
curl -s -H "$AUTH" $BASE/api/status

# 3. 集群状态(角色/所有权/对端健康)
curl -s -H "$AUTH" $BASE/api/cluster/status

# 4. 时序写入统计(errBatches/droppedLines 应为 0 或偶发)
curl -s -H "$AUTH" $BASE/api/influx/stats

# 5. 磁盘与日志
df -h /opt/scada-gateway
journalctl -u scada-gateway --since today | grep -iE "error|panic|fenced" 
```

检查要点：链路 state=online 且 `lastDataSecsAgo` 小于数据周期；集群角色符合预期（主备模式只有一个 active）；`droppedLines` 持续增长说明时序库不可达。

> **链路状态判定逻辑（2.0.1+）**
> - `online`：TCP 已连且未超时；`degraded`：连接正常但长时间无数据——基准取「最近收到数据时刻」，若连接后从未收到任何数据则按「连接时刻」起算，超时（max(3×t3, 15s)）即降级，提示子站无上送（总召未应答/IOA 布局不符/公共地址错误）；`failed`：连接断开或重连退避中。
> - 数据陈旧仅作健康指标；链路是否断开由 TCP 连接与 TESTFR 心跳状态机判定（心跳正常但无数据 ≠ 断开）。
> - **排障提示**：牟平现场曾因「主/备链路都配成 primary 且同优先级」导致状态异常，服务端会打 warn 日志；配置时建议主备角色区分、优先级唯一。

## 3. 日志

| 来源 | 位置 | 说明 |
|------|------|------|
| journald | `journalctl -u scada-gateway` | 启动、鉴权、集群事件（peer_lost/fenced/promoted 等） |
| 文件日志 | `<数据目录>/logs/scada-gatewayd.log` | 按日志框架滚动；`SCADA_GATEWAY_LOG_DIR` 可改 |
| 链路日志 | 控制台 → 协议调试 → 链路日志 | 每链路收发帧（仅调试时查看，量大） |
| 时序库 | `db/` 目录 `docker compose logs` | Influx/VM 容器日志 |

关键日志解读：

| 日志 | 含义 | 处置 |
|------|------|------|
| `fenced: 本节点被隔离(仲裁失败),停止采集` | 集群多数派不满足，本节点停采防脑裂 | 查对端节点/网络/见证者；正常降级行为 |
| `promoted_to_active` / `demoted_to_standby` | HA 切换 | 记录时间点，查触发原因 |
| `心跳请求失败 http://<peer>` | 对端节点不可达 | 查对端服务/令牌一致性/防火墙 |
| `droppedLines` 增加 | 时序库写入失败缓冲满 | 查时序库容器、凭据、网络 |
| `登录失败次数过多` | 限速触发 | 确认是误操作还是暴力尝试 |

## 4. 备份与恢复

### 4.1 配置库（SQLite）

```bash
# 热备(单文件,在线可拷,建议先执行 checkpoint)
sqlite3 /opt/scada-gateway/data/scada.db "PRAGMA wal_checkpoint(TRUNCATE);"
cp /opt/scada-gateway/data/scada.db /backup/scada-$(date +%F).db

# 或经 API 导出配置 JSON(不含存储凭据;开启 syncStorage 时含密文)
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:9090/api/cluster/config-dump > /backup/config-dump.json
```

恢复：停服 → 覆盖 scada.db → 起服。多节点集群**只恢复一份权威配置**，其余节点从它同步（自动追赶）。

### 4.2 SOE 归档与时序数据

- SOE 归档在 scada.db 内，随 4.1 一起备份；
- InfluxDB/VM 数据卷由容器管理：`docker compose exec influxdb influxd backup -portable /var/lib/influxdb-backup` 或直接备份数据卷；VM 用 `vmbackup`（见其官方文档）；
- 建议：配置库每日备份 + 每周全量、保留 4 周；时序库按容量规划（InfluxDB 默认保留 1 年，VM 30 天可调 `-retentionPeriod`）。

### 4.3 恢复演练（每季度一次）

在测试机：解压部署包 → 恢复 scada.db → 改 `.env` 令牌 → 启动 → 核对单位树/子站/测点与链路在线。

## 5. 高可用运维

### 5.1 加节点

1. 新机安装部署包（**令牌与集群内其他节点一致**）；
2. 控制台「高可用管理」打开集群，填本节点 ID/优先级、对端列表；
3. 启动后新节点自动从活跃节点拉取配置（离线追赶）；
4. 核对各节点 `/api/cluster/status`：角色、健康、所有权符合预期。

### 5.2 节点停机维护

- 主备模式：直接停活跃节点 → 备节点约 2~6 秒接管（failoverTimeoutS）；恢复后稳定期满自动回切。维护窗口前建议先在控制台确认备节点 healthy；
- 负载均衡：停节点 → 存活节点 6s 内接管其子站；恢复自动再平衡；
- **不要同时停两个节点**（3 节点只剩 1 个 → 自我隔离停采）；2 节点模式必须配置见证者。

### 5.3 演练清单（历史演练记录已归档到 `docs/archive/HA_PLAN.md`）

| 演练 | 预期 |
|------|------|
| 停活跃节点 | 备节点升 active，链路接管，数据不中断 |
| 恢复活跃节点 | 稳定期后抢占回 active，无双主 |
| 停仲裁源/网络分区 | 所有节点 fenced、链路停采（防脑裂） |
| 配置变更同步 | 改配置 → 对端秒级应用；对端重启后自动追赶 |
| 令牌不一致 | 对端 401 判死 → 修正令牌后恢复 |

### 5.4 注意

- 集群启用且令牌为空时，服务**自动禁用集群并单机运行**（启动日志 ERROR 提示）——配令牌后重启再启用；
- 切换瞬间 SOE 由环形缓冲兜底，不丢不重。

## 6. 时序库运维

```bash
cd /opt/scada-gateway/db/
./db-manage.sh status          # 容器状态
./db-manage.sh logs            # 日志
./db-manage.sh up vm           # 启动(三选一: influx / vm / vm-cluster)
cat .env                       # 数据库凭据(0600,首次 up 自动生成)
./db-manage.sh export-images vm   # 离线导出镜像(有网机)
./db-manage.sh import-images <包> # 离线导入(目标机)
```

- **凭据**：`.env` 中 `INFLUX_ADMIN_PASSWORD` / `VM_AUTH_PASSWORD` 填入控制台「全局存储」；认证强制开启，不可关闭；
- **保留策略**：InfluxDB 初始化脚本建库 scada + 1 年保留（rp_1y）；VM 默认 `-retentionPeriod=30d`（compose 可改）；
- **扩容**：VM 集群模式扩 vmstorage 实例（compose 增副本），写入/查询入口不变；
- 存储类型热切换：控制台改配置即生效（历史数据不迁移，新数据入新库）。

## 7. 安全运维

### 7.1 账号与密码

- 默认密码（admin / hxzn@8888）**默认可直接操作**；生产如需"未改密禁止写/遥控"，设 `SCADA_GATEWAY_REQUIRE_PWD_CHANGE=1` 后重启（机器令牌通道不受限）；
- 改密入口：控制台**左下角用户名旁「修改密码」**（全局弹窗）；改密后既有会话立即解锁、旧密码立即失效；
- 密码策略：≥6 位；哈希 Argon2id；建议 ≥12 位混合字符。

### 7.2 令牌轮换

1. 通知维护窗口（轮换期间集群互信中断，各节点会互相判死）；
2. 逐台改 `conf/scada-gateway.env` 的 `SCADA_GATEWAY_TOKEN` → `systemctl restart`；
3. 核对集群恢复 healthy；客户端（浏览器控制台/脚本）重新输入新令牌。

### 7.3 暴露面控制

- 默认监听 `0.0.0.0:9090`（HTTP 明文）；生产建议：
  - 仅内网部署，或用 nginx 反代加 HTTPS（会话 Cookie 无 Secure 标记是 HTTP 部署的固有局限）；
  - 或改 `SCADA_GATEWAY_BIND=127.0.0.1:9090` 只供本机/隧道访问；
- 控制台 403「默认密码尚未修改」属保护机制，勿误判；
- 令牌不要出现在 URL（服务端仅 WS 与集群接口接受 `?token=`，其余路径一律 401）。

## 8. 故障排查

| 现象 | 排查顺序 |
|------|----------|
| 控制台打不开 | `curl -I http://<IP>:9090/` → `systemctl status scada-gateway` → 防火墙/端口 |
| 全部 401 | 令牌是否写错/过期会话 → 重新登录；集群节点检查令牌一致性 |
| 登录被锁 | 两级限速：同一 (IP,用户名) 5 次/60s、同一 IP 30 次/60s；反向代理部署时所有请求同源 IP，需在反代层限速（见 KNOWN_LIMITATIONS） |
| 写操作 403 | 服务端开启严格模式(REQUIRE_PWD_CHANGE=1)且默认密码未改 → 点击控制台左下角「修改密码」 |
| 桌面壳登录后仍 401 | 桌面壳版本过旧（不支持会话票据）→ 升级或改用浏览器 |
| 链路 connecting/failed | 协议调试看链路日志；IP/端口/CA/布局（链路保存时已校验协议/地址/端口）；t0 超时；TLS 证书（默认严格校验主机名，设备序列号证书需勾选「接受主机名不匹配」）；双向 TLS 从站需 PEM 证书+私钥+CA（PKCS12 会明确报错） |
| 链路在线但无数据 | 总召是否成功（链路日志看 GI 应答）；IOA 布局是否与设备一致；日志里有没有「CA 与链路配置不符已丢弃」告警（多点共线时链路 common_addr 配错会全丢） |
| 数据进不了快照 / 子站显示无匹配 | 看「未匹配 IOA」计数：点表 `point_id` 与设备 IOA 不一致，或布局（CA/COT/IOA 宽度）不匹配 |
| 时序写入失败/丢弃 | 「全局存储」统计：`errBatches` 上升但 `droppedLines=0` 说明在落盘（`spoolPendingLines>0`）→ 后端恢复后自动补发；落盘目录默认 `<数据目录>/iec104sim/influx_spool`（可 `SCADA_INFLUX_SPOOL_DIR` 改），总量超 128MB 会丢最旧段（`spoolDroppedLines`） |
| MQTT 不出去 | 「MQTT 统计」看 `errConnections`/`spoolPending`：断连期间消息落盘（`<数据目录>/iec104sim/mqtt_spool`，可 `SCADA_MQTT_SPOOL_DIR` 改），重连自动补发；QoS 默认 1 |
| 接电表（102）不通 | 用 `iec102_ft12` 而不是旧 `iec102`；确认链路地址宽度（`iec102_link_addr_size` 0=自动）、记录地址（`iec102_record` 默认 1）、读命令类型（`iec102_read_type` 默认 104 最老周期）、串口参数（波特率/数据位/停止位/校验）；电表 DFC=1 时会退避 500ms 再继续 |
| OPC UA 连不上/写被拒 | `use_tls` 时要求 PKI 目录（`ca_file` 父目录下 `own/`、`trusted/`）且证书/私钥为 PEM；读写类型不匹配会被节点拒绝（写 setpoint 会按当前值类型转换）；nodeId 固定 `ns=2;i=<point_id>` |
| Modbus RTU 错帧/超时 | 同串口参数（波特率/数据位/停止位/校验）必须一致才共享总线；一台机内多链路共享串口由进程统一独占事务（跨进程共享不支持） |
| 全站停采 + 日志 fenced | 集群仲裁失败：查对端节点/网络/见证者/令牌 |
| Influx/VM 写入失败 | 全局存储页看统计错误详情；`db-manage.sh status`；凭据；网络；保留策略磁盘满 |
| WS 断线重连 | 网络抖动自动重连（指数退避，上限 15s）；登出会主动断开属正常 |
| CPU 持续高 | 查链路日志是否有高速垃圾流量（已防 O(n²)）；减少链路日志级别 |

## 9. 升级与回滚

```bash
# 升级: 解压新版部署包 → install.sh 覆盖安装(保留 data/conf) → 重启
tar xzf scada-gateway-<新版本>.tar.gz
sudo ./install.sh
sudo systemctl restart scada-gateway

# 回滚: 恢复上一版二进制 + 配置库备份
cp /opt/scada-gateway/bin/scada_gatewayd /opt/scada-gateway/bin/scada_gatewayd.new.bak   # 升级前留底
# 需要时: cp <上一版 scada_gatewayd> /opt/scada-gateway/bin/ && systemctl restart
```

- 升级前必做 §4 备份；多节点集群建议逐台滚动升级（先备后主）；
- DB schema 自动迁移（旧库自动补列），但**不支持降级**——回滚二进制时若新版本动过 schema，需一并恢复数据库备份。

## 10. 值班速查卡

```bash
# 一分钟体检
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:9090/api/health
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:9090/api/status   # 看 online/state
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:9090/api/cluster/status  # 看 role/peers
journalctl -u scada-gateway --since "1 hour ago" | grep -iE "error|fenced|promoted" | tail -20
```

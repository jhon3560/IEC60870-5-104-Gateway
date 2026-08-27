<template>
<div class="storage">
  <div class="head">
    <div>
      <h2>全局存储</h2>
      <div class="sub">时序数据统一出口 —— 所有子站写入同一数据库,以 station_id 标签区分</div>
    </div>
    <span class="sc-tag" :class="influxCfg.enabled ? 'ok' : 'mute'">
      {{ influxCfg.enabled ? '● 已启用' : '○ 未启用' }}
    </span>
  </div>

  <div class="sc-section conn-panel">
    <div class="sc-sec-head">InfluxDB 1.x 连接</div>
    <div class="note">
      数据库连接为全局配置:各子站的测点变位 / SOE / 周期快照统一写入该库,
      无需(也不应)在子站配置中选择数据库。
    </div>
    <div class="grid">
      <div class="enable-row">
        <label>启用</label>
        <label class="sc-switch">
          <input type="checkbox" v-model="influxCfg.enabled" />
          <span class="slider" />
        </label>
        <span class="enable-text" :class="influxCfg.enabled ? 'on' : ''">{{ influxCfg.enabled ? '已开启写入' : '已关闭写入' }}</span>
      </div>
      <div>
        <label>存储类型</label>
        <ScSelect v-model="influxCfg.storageType" class="w100" :options="[
          { value: 'influx', label: 'InfluxDB 1.x' },
          { value: 'victoria', label: 'VictoriaMetrics' },
        ]" />
      </div>
      <div>
        <label>服务地址</label>
        <input v-model="influxCfg.url" class="sc-inp w100" :placeholder="influxCfg.storageType === 'victoria' ? 'http://127.0.0.1:8428' : 'http://127.0.0.1:8086'" />
      </div>
      <div>
        <label title="开启后存储配置(含账号密码)随集群同步到其他节点,传输经 AES-256-GCM 加密(密钥由机器令牌派生);关闭则各节点使用各自本地数据库">同步存储配置到其他节点(加密传输)</label>
        <label class="sc-switch">
          <input type="checkbox" v-model="influxCfg.syncStorage" />
          <span class="slider" />
        </label>
      </div>
      <div v-if="influxCfg.storageType === 'victoria'">
        <label>集群模式(vmstorage×N + vminsert + vmselect)</label>
        <label class="sc-switch">
          <input type="checkbox" v-model="influxCfg.vmCluster" />
          <span class="slider" />
        </label>
      </div>
      <div v-if="influxCfg.storageType === 'victoria' && influxCfg.vmCluster">
        <label title="集群时写入走 vminsert、查询走 vmselect,地址不同">查询地址(vmselect)</label>
        <input v-model="influxCfg.queryUrl" class="sc-inp w100" placeholder="如 http://127.0.0.1:8481" />
      </div>
      <div>
        <label>数据库名</label>
        <input v-model="influxCfg.database" class="sc-inp w100" placeholder="scada" />
      </div>
      <div>
        <label>用户名(空 = 无鉴权)</label>
        <input v-model="influxCfg.username" class="sc-inp w100" />
      </div>
      <div>
        <label>密码</label>
        <input v-model="influxCfg.password" type="password" class="sc-inp w100" />
      </div>
      <div>
        <label title="每 N 秒将所有子站当前值快照写入时序库(趋势曲线用);0 = 仅写变位">快照间隔(秒)</label>
        <input v-model.number="influxCfg.snapshotIntervalS" class="sc-inp w100" type="number" min="0" />
      </div>
    </div>
    <div class="foot">
      <button class="sc-btn" @click="testInflux">测试连接</button>
      <button class="sc-btn primary" @click="saveInflux">保存配置</button>
      <span v-if="influxMsg" class="small" :style="{ color: influxMsgErr ? 'var(--sc-err)' : 'var(--sc-ok)' }">{{ influxMsg }}</span>
      <span class="sc-spacer" />
      <button class="sc-btn" @click="loadStats">刷新统计</button>
    </div>
  </div>

  <div class="sc-section" v-if="influxStats">
    <div class="sc-sec-head">写入统计</div>
    <div class="stats">
      <div class="stat">
        <div class="stat-num ok sc-mono">{{ influxStats.okLines }}</div>
        <div class="stat-label">已写行数</div>
      </div>
      <div class="stat">
        <div class="stat-num sc-mono">{{ influxStats.okBatches }}</div>
        <div class="stat-label">成功批次</div>
      </div>
      <div class="stat">
        <div class="stat-num" :class="influxStats.errBatches > 0 ? 'err' : ''">{{ influxStats.errBatches }}</div>
        <div class="stat-label">失败批次</div>
      </div>
      <div class="stat">
        <div class="stat-num" :class="influxStats.droppedLines > 0 ? 'warn' : ''">{{ influxStats.droppedLines }}</div>
        <div class="stat-label">丢弃行数(缓冲满)</div>
      </div>
      <div class="stat">
        <div class="stat-num dim2 sc-mono">{{ influxStats.lastOkAt ? fmtLocal(new Date(influxStats.lastOkAt * 1000).toISOString()) : '—' }}</div>
        <div class="stat-label">最后成功写入</div>
      </div>
    </div>
    <div v-if="influxStats.lastError" class="err-box">⚠ {{ influxStats.lastError }}</div>
  </div>

  <div class="sc-section conn-panel" style="margin-top: 18px">
    <div class="sc-sec-head">MQTT 北向输出</div>
    <div class="note">
      把各子站的测点变位(工程化测点 EngineeredPoint JSON)实时发布到 MQTT broker,
      主题格式 <span class="sc-mono">{{ mqttCfg.topicPrefix || 'scada' }}/&#123;station_id&#125;/&#123;point_id&#125;</span>。
    </div>
    <div class="grid">
      <div class="enable-row span2">
        <label>启用</label>
        <label class="sc-switch">
          <input type="checkbox" v-model="mqttCfg.enabled" />
          <span class="slider" />
        </label>
      </div>
      <div class="group-title">连接</div>
      <div>
        <label>Broker 地址</label>
        <input v-model="mqttCfg.host" class="sc-inp w100" placeholder="127.0.0.1" />
      </div>
      <div>
        <label>Broker 端口</label>
        <input v-model.number="mqttCfg.port" class="sc-inp w100" type="number" min="1" max="65535" />
      </div>
      <div class="group-title">鉴权</div>
      <div>
        <label>用户名(空 = 匿名)</label>
        <input v-model="mqttCfg.username" class="sc-inp w100" autocomplete="off" />
      </div>
      <div>
        <label>密码</label>
        <input v-model="mqttCfg.password" type="password" class="sc-inp w100" :placeholder="mqttHasPwd ? '留空 = 保持不变' : '未设置'" autocomplete="new-password" />
      </div>
      <div class="group-title">主题</div>
      <div>
        <label title="发布主题前缀,实际主题 {prefix}/{station_id}/{point_id}">主题前缀</label>
        <input v-model="mqttCfg.topicPrefix" class="sc-inp w100" placeholder="scada" />
      </div>
      <div>
        <label title="MQTT 客户端 ID,多网关连同一 broker 时需互不相同">客户端 ID(可选)</label>
        <input v-model="mqttCfg.clientId" class="sc-inp w100" placeholder="iec104sim-gateway" />
      </div>
    </div>
    <div class="foot">
      <button class="sc-btn" @click="testMqtt">测试连接</button>
      <button class="sc-btn primary" @click="saveMqtt">保存配置</button>
      <span v-if="mqttMsg" class="small" :style="{ color: mqttMsgErr ? 'var(--sc-err)' : 'var(--sc-ok)' }">{{ mqttMsg }}</span>
      <span class="sc-spacer" />
      <button class="sc-btn" @click="loadMqttStats">刷新统计</button>
    </div>
  </div>

  <div class="sc-section" v-if="mqttStats">
    <div class="sc-sec-head">MQTT 发布统计</div>
    <div class="stats">
      <div class="stat">
        <div class="stat-num ok sc-mono">{{ mqttStats.okPublishes }}</div>
        <div class="stat-label">已发布条数</div>
      </div>
      <div class="stat">
        <div class="stat-num" :class="mqttStats.errPublishes > 0 ? 'err' : ''">{{ mqttStats.errPublishes }}</div>
        <div class="stat-label">发布失败</div>
      </div>
      <div class="stat">
        <div class="stat-num" :class="mqttStats.errConnections > 0 ? 'warn' : ''">{{ mqttStats.errConnections }}</div>
        <div class="stat-label">连接/断连次数</div>
      </div>
      <div class="stat">
        <div class="stat-num" :class="mqttStats.dropped > 0 ? 'warn' : ''">{{ mqttStats.dropped }}</div>
        <div class="stat-label">丢弃条数(broker 不可用)</div>
      </div>
      <div class="stat">
        <div class="stat-num dim2 sc-mono">{{ mqttStats.lastOkAt ? fmtLocal(new Date(mqttStats.lastOkAt * 1000).toISOString()) : '—' }}</div>
        <div class="stat-label">最后成功发布</div>
      </div>
    </div>
    <div v-if="mqttStats.lastError" class="err-box">⚠ {{ mqttStats.lastError }}</div>
  </div>

  <div class="sc-section">
    <div class="sc-sec-head">写入的数据</div>
    <div class="desc">
      <div class="desc-row">
        <span class="sc-tag info">遥信 YX/SOE</span>
        <span class="sc-mono">scada_yx</span>
        <span class="dim">value 整型(N i) · tags: station_id, point_id, protocol, link_id, name, unit</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag info">遥测 YC</span>
        <span class="sc-mono">scada_yc</span>
        <span class="dim">value 浮点 · tags: station_id, point_id, protocol, link_id, name, unit</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag info">电度 KWH</span>
        <span class="sc-mono">scada_kwh</span>
        <span class="dim">value 整型(N i) · tags: station_id, point_id, protocol, link_id, name, unit</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag warn">SOE 事件</span>
        <span class="sc-mono">scada_soe</span>
        <span class="dim">tags: station_id, point_id, source_link, protocol, name</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag info">分类隐含</span>
        <span class="dim">category 不再作为独立 field,已由 measurement(scada_yx / scada_yc / scada_kwh)隐含</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag mute">VictoriaMetrics</span>
        <span class="dim">metric 名 = measurement_field(如 scada_yc_value),tags 原样映射为 labels;集群模式写 /insert/0/influx/write,单机写 /write</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag info">溯源分组</span>
        <span class="dim">protocol / link_id / name / unit 为低基数 tag,可直接 group by 溯源(见 docs/STORAGE_BACKEND_GUIDE.md)</span>
      </div>
      <div class="desc-row">
        <span class="sc-tag ok">周期快照</span>
        <span class="sc-mono">scada_yx / scada_yc / scada_kwh</span>
        <span class="dim">按快照间隔全量上送,用于趋势曲线</span>
      </div>
      <div class="query-example sc-mono">
        SELECT "value" FROM "scada_yc" WHERE "station_id"='RTU001' AND "point_id"='101'
      </div>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api, fmtLocal, type InfluxConfig, type InfluxStats, type MqttConfig, type MqttStats } from '../../api/scada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const influxCfg = ref<InfluxConfig>({
  storageType: 'influx',
  enabled: false,
  url: 'http://127.0.0.1:8086',
  queryUrl: null,
  vmCluster: false,
  syncStorage: false,
  database: 'scada',
  username: '',
  password: '',
  snapshotIntervalS: 60,
})
const influxStats = ref<InfluxStats | null>(null)
const influxMsg = ref('')
const influxMsgErr = ref(false)

// ---- MQTT 北向输出 ----
const mqttCfg = ref<MqttConfig>({
  enabled: false,
  host: '127.0.0.1',
  port: 1883,
  username: '',
  password: '',
  clientId: 'iec104sim-gateway',
  topicPrefix: 'scada',
  keepAliveS: 60,
})
const mqttStats = ref<MqttStats | null>(null)
const mqttMsg = ref('')
const mqttMsgErr = ref(false)
// 密码已保存标记: 后端 get_mqtt_config 恒脱敏回显 password='',
// 前端无法从 API 感知是否已有密码,故在本会话内跟踪;仅在确实保存过非空密码时
// 才显示「留空 = 保持不变」,否则显示「未设置」,避免误导用户以为已有密码。
const mqttHasPwd = ref(false)

async function loadMqttStats() {
  try {
    mqttStats.value = await api.getMqttStats()
  } catch (e: any) {
    const text = String(e)
    mqttMsg.value = `加载统计失败: ${text}`
    mqttMsgErr.value = true
    showToast(`加载统计失败: ${text}`, 'err')
  }
}

async function testMqtt() {
  mqttMsg.value = '测试中…'
  mqttMsgErr.value = false
  try {
    const v = await api.testMqtt(mqttCfg.value)
    mqttMsg.value = v
    showToast(v, 'ok')
  } catch (e: any) {
    mqttMsg.value = String(e)
    mqttMsgErr.value = true
    showToast(String(e), 'err')
  }
}

async function saveMqtt() {
  mqttMsg.value = ''
  try {
    await api.saveMqttConfig(mqttCfg.value)
    // 已成功保存: 若本次提交了非空密码,记为「已有密码」,用于密码占位提示。
    if (mqttCfg.value.password) mqttHasPwd.value = true
    mqttMsg.value = '已保存并生效'
    showToast(mqttMsg.value, 'ok')
    await loadMqttStats()
  } catch (e: any) {
    mqttMsg.value = String(e)
    mqttMsgErr.value = true
    showToast(String(e), 'err')
  }
}

// 配置密码修改
async function loadStats() {
  try {
    influxStats.value = await api.getInfluxStats()
  } catch (e: any) {
    // R4-1: 统计读取失败给出可见反馈,不静默。
    const text = String(e)
    influxMsg.value = `加载统计失败: ${text}`
    influxMsgErr.value = true
    showToast(`加载统计失败: ${text}`, 'err')
  }
}

async function testInflux() {
  influxMsg.value = '测试中…'
  influxMsgErr.value = false
  try {
    const v = await api.testInflux(influxCfg.value)
    influxMsg.value = `连接成功 (InfluxDB ${v})`
    showToast(influxMsg.value, 'ok')
  } catch (e: any) {
    influxMsg.value = String(e)
    influxMsgErr.value = true
    showToast(String(e), 'err')
  }
}

async function saveInflux() {
  influxMsg.value = ''
  try {
    await api.saveInfluxConfig(influxCfg.value)
    influxMsg.value = '已保存并生效'
    showToast(influxMsg.value, 'ok')
    await loadStats()
  } catch (e: any) {
    influxMsg.value = String(e)
    influxMsgErr.value = true
    showToast(String(e), 'err')
  }
}

onMounted(async () => {
  try {
    influxCfg.value = await api.getInfluxConfig()
    await loadStats()
  } catch (e: any) {
    // R4-1: onMounted 读配置失败曾产生未捕获 rejection;现在给出可见反馈。
    const text = String(e)
    influxMsg.value = `加载配置失败: ${text}`
    influxMsgErr.value = true
    showToast(`加载配置失败: ${text}`, 'err')
  }
  // MQTT 配置独立加载(失败不影响 Influx 面板)。
  try {
    mqttCfg.value = await api.getMqttConfig()
    await loadMqttStats()
  } catch (e: any) {
    const text = String(e)
    mqttMsg.value = `加载 MQTT 配置失败: ${text}`
    mqttMsgErr.value = true
    showToast(`加载 MQTT 配置失败: ${text}`, 'err')
  }
})
</script>

<style scoped>
.storage { padding: 22px 24px; max-width: 980px; }
.head { display: flex; align-items: flex-start; justify-content: space-between; margin-bottom: 18px; }
.head h2 { margin: 0; font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.sub { font-size: 12px; color: var(--sc-text-3); margin-top: 3px; }

.conn-panel { max-width: 760px; }
.note {
  font-size: 12px; color: var(--sc-text-2);
  background: var(--sc-bg-3); border: 1px solid var(--sc-line);
  border-radius: var(--sc-radius-sm); padding: 8px 12px; margin-bottom: 14px; line-height: 1.6;
}
.grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px 18px; }
.enable-row { display: flex; align-items: center; gap: 10px; }
.enable-row label { margin-bottom: 0; }
.enable-text { font-size: 12px; color: var(--sc-text-3); }
.enable-text.on { color: var(--sc-ok); }
.span2 { grid-column: span 2; }
.group-title {
  grid-column: span 2;
  font-size: 11px; font-weight: 600; color: var(--sc-text-3);
  letter-spacing: 0.3px; margin-bottom: -4px; text-transform: uppercase;
}
label { display: block; font-size: 12px; color: var(--sc-text-2); margin-bottom: 4px; }
.foot { display: flex; align-items: center; gap: 10px; margin-top: 16px; }
.sec-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.small { font-size: 12px; }

.stats { display: flex; gap: 14px; flex-wrap: wrap; }
.stat {
  flex: 1; min-width: 120px;
  background: var(--sc-bg-3); border: 1px solid var(--sc-line);
  border-radius: var(--sc-radius-sm); padding: 12px 14px;
}
.stat-num { font-size: 20px; font-weight: 700; color: var(--sc-text-1); }
.stat-num.ok { color: var(--sc-ok); }
.stat-num.err { color: var(--sc-err); }
.stat-num.warn { color: var(--sc-warn); }
.stat-num.dim2 { color: var(--sc-text-2); font-size: 13px; font-weight: 500; line-height: 2.2; }
.stat-label { font-size: 11px; color: var(--sc-text-3); margin-top: 2px; }
.err-box {
  margin-top: 10px; font-size: 12px; color: var(--sc-err);
  background: var(--sc-err-soft); border: 1px solid rgba(255, 107, 107, 0.35);
  border-radius: var(--sc-radius-sm); padding: 8px 12px;
}

.desc { display: flex; flex-direction: column; gap: 8px; }
.desc-row { display: flex; align-items: center; gap: 10px; font-size: 12px; }
.dim { color: var(--sc-text-3); }
.query-example {
  margin-top: 8px; font-size: 11px; color: var(--sc-text-2);
  background: var(--sc-bg-3); border: 1px solid var(--sc-line);
  border-radius: var(--sc-radius-sm); padding: 8px 12px;
}
</style>

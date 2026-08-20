<template>
<div class="debug">
  <div class="left sc-scroll">
    <div class="left-head">子站列表</div>
    <div
      v-for="s in stations"
      :key="s.stationId"
      class="st-item"
      :class="{ active: stationId === s.stationId }"
      @click="select(s.stationId)"
    >
      <span class="sc-dot sm glow" :style="{ background: dotColor(s), color: dotColor(s) }" />
      <div class="st-main">
        <div class="st-name">{{ s.name || s.stationId }}</div>
        <div class="st-id sc-mono">{{ s.stationId }}</div>
      </div>
      <span class="st-state" :style="{ color: dotColor(s) }">{{ s.activeLink ? '运行' : s.enabled ? '等待' : '停止' }}</span>
    </div>
    <div v-if="stations.length === 0" class="empty">暂无子站</div>
  </div>

  <div class="right sc-scroll" v-if="station">
    <div class="head">
      <div>
        <span class="title">{{ station.name || station.stationId }}</span>
        <span class="dim sc-mono st-id">{{ station.stationId }}</span>
        <span v-if="path" class="ctx-path" :title="path">{{ path }}</span>
      </div>
      <span class="sc-tag ok" v-if="station.activeLink">活跃链路 <b class="sc-mono">{{ station.activeLink }}</b></span>
      <span class="sc-spacer" />
      <button class="sc-btn" @click="doGi">总召</button>
      <button class="sc-btn" @click="doClock">对时</button>
      <button class="sc-btn" @click="doCounter">累计量召唤</button>
      <button class="sc-btn warn" @click="doStopStation" v-if="station.enabled">停止子站</button>
      <button class="sc-btn ok" @click="doStartStation" v-else>启动子站</button>
    </div>

    <div class="sec-title">链路</div>
    <div class="links-panel">
      <table class="sc-table">
        <thead>
          <tr>
            <th>状态</th><th>编码</th><th>名称</th><th>角色</th><th>优先级</th>
            <th>IP:端口</th><th>收到点数</th><th>重连</th><th>详情</th><th>操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="l in station.links" :key="l.linkId">
            <td>
              <span class="sc-dot sm glow" :style="{ background: LINK_STATE_COLOR[l.state] ?? 'var(--sc-mute)', color: LINK_STATE_COLOR[l.state] ?? 'var(--sc-mute)' }" :title="l.detail" />
            </td>
            <td class="sc-mono l-id">{{ l.linkId }}</td>
            <td>{{ l.name }}</td>
            <td><span class="sc-tag">{{ ROLE_LABEL[l.role] ?? l.role }}</span></td>
            <td class="sc-mono">{{ l.priority }}</td>
            <td class="sc-mono dim">{{ linkAddr(l) }}</td>
            <td class="sc-mono">{{ l.stats.rxPoints }}</td>
            <td class="sc-mono">{{ l.stats.reconnects }}</td>
            <td class="dim small detail-cell">{{ l.detail }}</td>
            <td class="ops">
              <button class="sc-btn mini" @click="toggleLogs(l.linkId)">{{ logLink === l.linkId ? '收起日志' : '日志' }}</button>
              <button class="sc-btn mini warn" v-if="l.enabled && station.enabled" @click="api.stopLink(linkRowId(l.linkId))">停</button>
              <button class="sc-btn mini ok" v-else-if="!l.enabled && station.enabled" @click="api.startLink(linkRowId(l.linkId))">启</button>
            </td>
          </tr>
          <tr v-if="station.links.length === 0"><td colspan="10" class="empty">未配置链路</td></tr>
        </tbody>
      </table>
    </div>

    <div v-if="logLink" class="log-panel">
      <div class="log-head">
        <span>通信日志 — <b class="sc-mono">{{ logLink }}</b></span>
        <span class="sc-spacer" />
        <button class="sc-btn mini ghost" @click="loadLogs">刷新</button>
        <button class="sc-btn mini ghost" @click="clearLog">清空</button>
      </div>
      <div class="log-body sc-scroll">
        <div v-for="(e, i) in logs" :key="i" class="log-line" :class="e.direction">
          <span class="sc-mono dim">{{ fmtLocal(e.timestamp, true) }}</span>
          <span class="tag">{{ e.direction === 'tx' ? 'TX' : 'RX' }}</span>
          <span class="detail">{{ e.detail }}</span>
        </div>
        <div v-if="logs.length === 0" class="empty">暂无日志</div>
      </div>
    </div>

    <div class="sec-title">遥控测试(经活跃链路)</div>
    <div class="ctrl-panel">
      <ScSelect v-model="ctrlKind" :options="ctrlKinds" />
      <input v-model.number="ctrlIoa" class="sc-inp ioa" type="number" placeholder="IOA" />
      <input v-model.number="ctrlValue" class="sc-inp" type="number" step="any" placeholder="值" />
      <label class="chk"><input type="checkbox" v-model="ctrlSelect" /> 预选(SbO)</label>
      <input v-model.number="ctrlQu" class="sc-inp qu" type="number" placeholder="QU" />
      <button class="sc-btn primary" @click="doControl">发送</button>
      <span v-if="ctrlMsg" class="ctrl-msg" :class="{ err: ctrlErr }">{{ ctrlMsg }}</span>
    </div>
  </div>
  <div class="right sc-empty" v-else>请选择子站</div>
</div>
</template>

<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { api, fmtLocal, LINK_STATE_COLOR, ROLE_LABEL, type LinkStatus, type StationStatus } from '../../api/scada'
import { useScada } from '../../composables/useScada'
import ScSelect from './ScSelect.vue'

const { statusMap, refresh } = useScada()
const stations = computed(() => Object.values(statusMap).sort((a, b) => a.stationId.localeCompare(b.stationId)))

const stationId = ref('')
const station = computed(() => statusMap[stationId.value])
const logLink = ref('')
const logs = ref<any[]>([])
let logTimer: number | undefined

const ctrlKind = ref('single')
const ctrlKinds = [
  { value: 'single', label: '单点命令 C_SC' },
  { value: 'double', label: '双点命令 C_DC' },
  { value: 'step', label: '步调节 C_RC' },
  { value: 'setpoint_float', label: '浮点设值 C_SE_NC' },
  { value: 'bitstring', label: '位串命令 C_BO' },
]
const ctrlIoa = ref<number>(1)
const ctrlValue = ref<number>(1)
const ctrlSelect = ref(false)
const ctrlQu = ref<number>(0)
const ctrlMsg = ref('')
const ctrlErr = ref(false)

function dotColor(s: StationStatus) {
  if (!s.enabled) return 'var(--sc-mute)'
  if (s.activeLink) {
    const l = s.links.find((x) => x.linkId === s.activeLink)
    return l?.state === 'degraded' ? 'var(--sc-warn)' : 'var(--sc-ok)'
  }
  return 'var(--sc-err)'
}

function select(id: string) {
  stationId.value = id
  logLink.value = ''
}

function linkAddr(l: LinkStatus) {
  const cfg = linkConfigs.value[l.linkId]
  return cfg ? `${cfg.ip}:${cfg.port}` : '—'
}

const linkConfigs = ref<Record<string, { ip: string; port: number; rowId: number }>>({})
watch(stationId, async (id) => {
  linkConfigs.value = {}
  if (!id) return
  try {
    const links = await api.getLinks(id)
    for (const l of links) linkConfigs.value[l.linkId] = { ip: l.ip, port: l.port, rowId: l.id }
  } catch (e) {
    console.warn(e)
  }
}, { immediate: true })

function linkRowId(linkId: string) {
  return linkConfigs.value[linkId]?.rowId ?? 0
}

async function toggleLogs(linkId: string) {
  if (logLink.value === linkId) {
    logLink.value = ''
    if (logTimer) window.clearInterval(logTimer)
    return
  }
  logLink.value = linkId
  await loadLogs()
  if (logTimer) window.clearInterval(logTimer)
  logTimer = window.setInterval(() => void loadLogs(), 2000)
}

async function loadLogs() {
  if (!logLink.value) return
  try {
    const list = await api.getLinkLogs(stationId.value, logLink.value)
    logs.value = list.slice(-200)
  } catch (e) {
    console.warn(e)
  }
}

function clearLog() {
  logs.value = []
}

async function run(msg: string, fn: () => Promise<unknown>) {
  ctrlMsg.value = msg
  ctrlErr.value = false
  try {
    await fn()
    ctrlMsg.value = '成功'
    showToast(msg.replace('中…', '完成'), 'ok')
  } catch (e: any) {
    const text = String(e)
    ctrlMsg.value = text
    ctrlErr.value = true
    showToast(text, 'err')
  }
}

function doGi() { void run('总召中…', () => api.sendGi(stationId.value)) }
function doClock() { void run('对时中…', () => api.sendClockSync(stationId.value)) }
function doCounter() { void run('累计量召唤中…', () => api.sendCounterRead(stationId.value)) }

async function doControl() {
  await run('发送中…', () =>
    api.sendControl({
      stationId: stationId.value,
      kind: ctrlKind.value,
      ioa: ctrlIoa.value,
      value: ctrlValue.value,
      select: ctrlSelect.value,
      qu: ctrlQu.value,
    }),
  )
}

async function doStartStation() {
  await run('正在启动子站…', () => api.setStationEnabled(stationId.value, true))
  void refresh()
}

async function doStopStation() {
  await run('正在停止子站…', () => api.setStationEnabled(stationId.value, false))
  void refresh()
}

onUnmounted(() => {
  if (logTimer) window.clearInterval(logTimer)
})
</script>

<style scoped>
.debug { display: flex; height: 100%; }
.left { width: 232px; border-right: 1px solid var(--sc-line); background: var(--sc-bg-1); overflow-y: auto; flex-shrink: 0; }
.left-head { padding: 13px 16px; font-size: 11px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.08em; color: var(--sc-text-3); border-bottom: 1px solid var(--sc-line); }
.st-item { display: flex; align-items: center; gap: 10px; padding: 9px 14px; cursor: pointer; border-left: 2px solid transparent; transition: background 0.12s; }
.st-item:hover { background: var(--sc-bg-2); }
.st-item.active { background: var(--sc-accent-soft); border-left-color: var(--sc-accent); }
.st-main { min-width: 0; flex: 1; }
.st-name { font-size: 13px; color: var(--sc-text-1); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.st-id { font-size: 10px; color: var(--sc-text-4); }
.st-state { font-size: 10px; font-weight: 600; }

.right { flex: 1; padding: 18px 22px; overflow: auto; min-width: 0; }
.head { display: flex; align-items: center; gap: 10px; margin-bottom: 16px; }
.title { font-size: 17px; font-weight: 700; color: var(--sc-text-1); margin-right: 8px; }
.st-id { font-size: 11px; margin-left: 8px; }
.ctx-path { font-size: 11px; color: var(--sc-text-4); margin-left: 10px; }
.dim { color: var(--sc-text-3); }
.small { font-size: 11px; }
.detail-cell { max-width: 200px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.ops { display: flex; gap: 4px; white-space: nowrap; }

.sec-title { font-size: 11px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.08em; color: var(--sc-text-3); margin: 18px 0 8px; }
.links-panel { border: 1px solid var(--sc-line); border-radius: var(--sc-radius); background: var(--sc-bg-2); overflow: hidden; }
.l-id { color: #7cc0ff; font-weight: 600; }
.empty { color: var(--sc-text-4); padding: 18px; text-align: center; }

.log-panel { margin-top: 16px; border: 1px solid var(--sc-line); border-radius: var(--sc-radius); overflow: hidden; background: var(--sc-bg-2); }
.log-head { display: flex; align-items: center; gap: 8px; padding: 9px 14px; font-size: 12px; color: var(--sc-text-2); border-bottom: 1px solid var(--sc-line); background: var(--sc-bg-1); }
.log-body { max-height: 280px; overflow-y: auto; padding: 6px 0; font-family: var(--sc-mono); font-size: 11px; }
.log-line { display: flex; gap: 12px; padding: 3px 14px; color: var(--sc-text-2); }
.log-line:hover { background: var(--sc-bg-4); }
.log-line.tx { color: #7cc0ff; }
.log-line.rx { color: var(--sc-ok); }
.tag { font-weight: 700; flex-shrink: 0; }
.detail { word-break: break-all; }

.ctrl-panel { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; border: 1px solid var(--sc-line); border-radius: var(--sc-radius); padding: 14px; background: var(--sc-bg-2); }
.ctrl-panel .ioa { width: 90px; }
.ctrl-panel .qu { width: 60px; }
.chk { font-size: 12px; color: var(--sc-text-2); display: flex; align-items: center; gap: 5px; }
.ctrl-msg { font-size: 12px; color: var(--sc-ok); }
.ctrl-msg.err { color: var(--sc-err); }
</style>

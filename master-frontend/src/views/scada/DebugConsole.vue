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
      <button class="sc-btn danger" @click="doStopStation" v-if="station.enabled">停止子站</button>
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
              <button class="sc-btn mini danger" v-if="l.enabled && station.enabled" :disabled="!linkConfigs[l.linkId]" @click="doStopLink(l)">停</button>
              <button class="sc-btn mini ok" v-else-if="!l.enabled && station.enabled" :disabled="!linkConfigs[l.linkId]" @click="doStartLink(l)">启</button>
            </td>
          </tr>
          <tr v-if="station.links.length === 0"><td colspan="10" class="empty">未配置链路</td></tr>
        </tbody>
      </table>
      <div v-if="linkCfgErr" class="link-cfg-err">⚠ 链路配置加载失败: {{ linkCfgErr }};链路启/停已禁用,请刷新后重试。</div>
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
      <input v-model.number="ctrlIoa" list="ctrl-points" class="sc-inp ioa" type="number" placeholder="IOA" />
      <datalist id="ctrl-points">
        <option v-for="(p, ioa) in ctrlPoints" :key="ioa" :value="String(ioa)">{{ p.targetName }} ({{ p.category }})</option>
      </datalist>
      <input v-model.number="ctrlValue" class="sc-inp" type="number" step="any" placeholder="值" />
      <label class="chk"><input type="checkbox" v-model="ctrlSelect" /> 预选(SbO)</label>
      <input v-model.number="ctrlQu" class="sc-inp qu" type="number" placeholder="QU" />
      <button class="sc-btn primary" :disabled="ctrlBusy || !station?.activeLink" @click="doControl">发送</button>
      <span v-if="ctrlBusy" class="ctrl-msg dim">发送中…</span>
      <span v-else-if="ctrlMsg" class="ctrl-msg" :class="{ err: ctrlErr }">{{ ctrlMsg }}</span>
      <span v-else-if="!station?.activeLink" class="ctrl-msg err">无活跃链路,遥控不可用</span>
    </div>
    <div v-if="ctrlIoaHint" class="ctrl-hint ctrl-ioa-hint dim" :class="{ warn: !ctrlIoaInTable }">{{ ctrlIoaHint }}</div>
    <div class="ctrl-hint dim">遥控结果=发送结果(经活跃链路下发);子站返校/否定确认请查看该链路通信日志。</div>
    <div v-if="ctrlBusy" class="ctrl-hint dim">上一条遥控仍在发送,发送按钮已锁定,防止同一 IOA 连发。</div>
  </div>
  <div class="right sc-empty" v-else>请选择子站</div>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { api, fmtLocal, LINK_STATE_COLOR, ROLE_LABEL, type LinkStatus, type StationStatus } from '../../api/scada'
import { useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const props = defineProps<{ initialStation?: string }>()
const { statusMap, refresh, stationPath } = useScada()
const stations = computed(() => Object.values(statusMap).sort((a, b) => a.stationId.localeCompare(b.stationId)))

const stationId = ref('')
const station = computed(() => statusMap[stationId.value])
/** 组织路径上下文(如 华北区域 / 风陵渡电厂),树未加载时为空串。 */
const path = computed(() => (station.value ? stationPath(station.value.stationId, '') : ''))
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
/** P1-24: 当前子站点表配置(IOA → 名称/分类/单位),遥控 IOA 回显与选择联动。 */
const ctrlPoints = ref<Record<number, { targetName: string; category: string; unit: string }>>({})
/** P1-24: IOA 回显文案(含未配置告警),防纯手输误遥控。 */
const ctrlIoaHint = ref('')
const ctrlIoaInTable = ref(false)
const ctrlValue = ref<number>(1)
const ctrlSelect = ref(false)
const ctrlQu = ref<number>(0)
const ctrlMsg = ref('')
const ctrlErr = ref(false)
/** P1-23: 遥控发送 in-flight 锁 —— await 期间锁定发送按钮,防同一 IOA 连发。 */
const ctrlBusy = ref(false)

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

// 外部定位(总览「调试」入口): 初次挂载与后续变化都切到该站。
watch(() => props.initialStation, (id) => {
  if (id && id !== stationId.value) {
    stationId.value = id
    logLink.value = ''
  }
})
if (props.initialStation) stationId.value = props.initialStation

// R7-1: 侧栏直达(无 initialStation)时自动选中第一个子站,与 StationMonitor 一致,
// 不再出现「请选择子站」空态;有 initialStation(Dashboard 下钻)仍精确定位。
onMounted(() => {
  if (!props.initialStation && !stationId.value && stations.value.length > 0) {
    stationId.value = stations.value[0].stationId
  }
})

function linkAddr(l: LinkStatus) {
  const cfg = linkConfigs.value[l.linkId]
  return cfg ? `${cfg.ip}:${cfg.port}` : '—'
}

const linkConfigs = ref<Record<string, { ip: string; port: number; rowId: number }>>({})
/// 链路配置加载失败原因(R5-1): 非空时显示错误条,并禁用链路启/停,避免
/// linkRowId 退化为 0 误请求 /api/links/0/stop。
const linkCfgErr = ref('')
watch(stationId, async (id) => {
  linkConfigs.value = {}
  linkCfgErr.value = ''
  ctrlPoints.value = {}
  refreshCtrlIoaHint()
  if (!id) return
  try {
    const links = await api.getLinks(id)
    for (const l of links) linkConfigs.value[l.linkId] = { ip: l.ip, port: l.port, rowId: l.id }
  } catch (e: any) {
    // R5-1: 链路配置读取失败给出可见反馈,不再静默留空。
    const text = e instanceof Error ? e.message : String(e)
    linkCfgErr.value = text
    showToast(`加载链路配置失败: ${text}`, 'err')
  }
  // P1-24: 加载点表配置供遥控 IOA 回显(失败不影响链路启停,仅回显为空)。
  try {
    const pts = await api.getPoints(id)
    const map: Record<number, { targetName: string; category: string; unit: string }> = {}
    for (const p of pts) map[p.pointId] = { targetName: p.targetName, category: p.category, unit: p.unit }
    ctrlPoints.value = map
  } catch {
    ctrlPoints.value = {}
  }
  refreshCtrlIoaHint()
}, { immediate: true })

/// P1-24: 按当前 IOA 生成回显文案(名称/分类/单位;未配置则告警)。
function refreshCtrlIoaHint() {
  const ioa = ctrlIoa.value
  if (!Number.isInteger(ioa) || ioa < 0) {
    ctrlIoaHint.value = ''
    ctrlIoaInTable.value = false
    return
  }
  const p = ctrlPoints.value[ioa]
  if (p) {
    ctrlIoaInTable.value = true
    ctrlIoaHint.value = `IOA ${ioa} = ${p.targetName}(${p.category}${p.unit ? `, ${p.unit}` : ''})`
  } else {
    ctrlIoaInTable.value = false
    ctrlIoaHint.value = `IOA ${ioa} 未在点表配置,谨慎下发`
  }
}

watch(ctrlIoa, () => refreshCtrlIoaHint())

function linkRowId(linkId: string) {
  return linkConfigs.value[linkId]?.rowId ?? 0
}

/// 停止链路(R5-1): 危险操作二次确认 + 结果反馈 + 错误处理,成功后刷新状态。
async function doStopLink(l: LinkStatus) {
  const rowId = linkRowId(l.linkId)
  if (!rowId) {
    showToast('链路配置未加载,请刷新后重试', 'err')
    return
  }
  const cfg = linkConfigs.value[l.linkId]
  const addr = cfg ? `${cfg.ip}:${cfg.port}` : '地址未知'
  if (!window.confirm(`确认停止链路 ${l.linkId}(${l.name || '未命名'})? ${addr}\n\n停止后该链路采集中断,需手动启动恢复。`)) return
  try {
    await api.stopLink(rowId)
    showToast(`链路 ${l.linkId} 已停止`, 'ok')
    void refresh()
  } catch (e: any) {
    const text = e instanceof Error ? e.message : String(e)
    showToast(`停止链路失败: ${text}`, 'err')
  }
}

/// 启动链路(R5-1): 非危险操作无需确认,其余同停止。
async function doStartLink(l: LinkStatus) {
  const rowId = linkRowId(l.linkId)
  if (!rowId) {
    showToast('链路配置未加载,请刷新后重试', 'err')
    return
  }
  try {
    await api.startLink(rowId)
    showToast(`链路 ${l.linkId} 已启动`, 'ok')
    void refresh()
  } catch (e: any) {
    const text = e instanceof Error ? e.message : String(e)
    showToast(`启动链路失败: ${text}`, 'err')
  }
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
  } catch (e: any) {
    // R5-2: 日志加载失败给出反馈,不静默。
    const text = e instanceof Error ? e.message : String(e)
    showToast(`加载日志失败: ${text}`, 'err')
  }
}

function clearLog() {
  logs.value = []
}

async function run(msg: string, fn: () => Promise<unknown>, successMsg?: string) {
  ctrlMsg.value = msg
  ctrlErr.value = false
  try {
    await fn()
    // 保留自定义成功文案(如遥控「已发送 · 经活跃链路 X」),缺省回退「成功」
    // (R3-1): 之前无条件覆盖导致 doControl 的链路上下文反馈丢失。
    ctrlMsg.value = successMsg ?? '成功'
    showToast(msg.replace('中…', '完成'), 'ok')
  } catch (e: any) {
    // 统一取干净文案: Error 对象用 message(去「Error: 」前缀),字符串原样。
    const text = e instanceof Error ? e.message : String(e)
    ctrlMsg.value = text
    ctrlErr.value = true
    showToast(text, 'err')
  }
}

function doGi() { void run('总召中…', () => api.sendGi(stationId.value)) }
function doClock() { void run('对时中…', () => api.sendClockSync(stationId.value)) }
function doCounter() { void run('累计量召唤中…', () => api.sendCounterRead(stationId.value)) }

/// 遥控参数校验(P1-2): IOA/QU/值类型在发送前拦截,非法不发送。
function validateControl(): string | null {
  const ioa = ctrlIoa.value
  if (!Number.isInteger(ioa) || ioa < 0 || ioa > 0xffffff) {
    return 'IOA 必须为 0..0xFFFFFF 的整数'
  }
  if (ctrlKind.value !== 'bitstring') {
    const qu = ctrlQu.value
    if (!Number.isInteger(qu) || qu < 0 || qu > 31) {
      return 'QU(限定词)必须为 0..31 的整数'
    }
  }
  const v = ctrlValue.value
  switch (ctrlKind.value) {
    case 'single':
      if (v !== 0 && v !== 1) return '单点命令值只能为 0/1'
      break
    case 'double':
      if (!Number.isInteger(v) || v < 0 || v > 3) return '双点命令值必须为 0..3 的整数'
      break
    case 'step':
      if (!Number.isInteger(v) || v < 0 || v > 3) return '步调节命令值必须为 0..3 的整数'
      break
    case 'setpoint_float':
      if (!Number.isFinite(v)) return '浮点设值必须为有限数值'
      break
    case 'bitstring':
      if (!Number.isInteger(v) || v < 0 || v > 0xffffffff) return '位串命令值必须为 0..0xFFFFFFFF 的整数'
      break
    default:
      return '未知命令类型'
  }
  return null
}

async function doControl() {
  if (ctrlBusy.value) {
    showToast('上一条遥控仍在发送,请稍候', 'err')
    return
  }
  if (!stationId.value) {
    showToast('请先选择子站', 'err')
    return
  }
  // P1-23: 无活跃链路时禁用发送并提示(按钮同时置灰)。
  if (!station.value?.activeLink) {
    const m = '无活跃链路,无法下发遥控'
    ctrlMsg.value = m
    ctrlErr.value = true
    showToast(m, 'err')
    return
  }
  const bad = validateControl()
  if (bad) {
    ctrlMsg.value = bad
    ctrlErr.value = true
    showToast(bad, 'err')
    return
  }
  const kindLabel = ctrlKinds.find((k) => k.value === ctrlKind.value)?.label ?? ctrlKind.value
  const detail = [
    `类型: ${kindLabel}`,
    `IOA: ${ctrlIoa.value}`,
    `值: ${ctrlValue.value}`,
    ctrlSelect.value ? '预选: 是(SbO)' : '预选: 否',
    `QU: ${ctrlQu.value}`,
    `经活跃链路: ${station.value?.activeLink ?? '—'}`,
  ].join('\n')
  if (!window.confirm(`确认向子站 ${stationId.value} 下发遥控?\n\n${detail}\n\n此操作将向现场设备发送控制命令。`)) return
  // P1-23: 加锁 —— confirm 与发送全程锁定发送按钮,防重复点击连发。
  ctrlBusy.value = true
  try {
    await run(
      '遥控发送中…',
      () => api.sendControl({
        stationId: stationId.value,
        kind: ctrlKind.value,
        ioa: ctrlIoa.value,
        value: ctrlValue.value,
        select: ctrlSelect.value,
        qu: ctrlQu.value,
      }),
      // 发送结果 + 上下文(P2-4): 显示经哪条链路下发;返校确认见链路日志。
      `已发送 · 经活跃链路 ${station.value?.activeLink ?? '—'}(返校结果见通信日志)`,
    )
  } finally {
    ctrlBusy.value = false
  }
}

async function doStartStation() {
  await run('正在启动子站…', () => api.setStationEnabled(stationId.value, true))
  void refresh()
}

async function doStopStation() {
  if (!stationId.value) return
  const name = station.value?.name || stationId.value
  if (!window.confirm(`确认停止子站 ${name}(${stationId.value})?\n\n停止后该子站采集中断,需手动启动恢复。`)) return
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
.link-cfg-err {
  padding: 8px 14px; font-size: 12px; color: var(--sc-err);
  background: var(--sc-err-soft); border-top: 1px solid rgba(255, 107, 107, 0.35);
}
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
.ctrl-hint { font-size: 11px; margin-top: 8px; }
.ctrl-ioa-hint.warn { color: var(--sc-warn); }
</style>

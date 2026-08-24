<template>
<div class="trend">
  <div class="head">
    <div>
      <h2>趋势曲线</h2>
      <div class="sub">多子站测点同屏对比 · 数据来自 InfluxDB / VictoriaMetrics(全局存储配置)</div>
    </div>
    <div class="head-right">
      <button class="sc-btn ghost" @click="loadSeries">刷新</button>
      <span v-if="msg" class="small" :style="{ color: msgErr ? 'var(--sc-err)' : 'var(--sc-ok)' }">{{ msg }}</span>
    </div>
  </div>

  <div class="bar">
    <div class="ranges">
      <button v-for="r in ranges" :key="r.key" class="range-btn" :class="{ active: rangeKey === r.key }" @click="pickRange(r.key)">
        {{ r.label }}
      </button>
      <label class="custom-range">
        <input v-model="fromStr" type="datetime-local" class="sc-inp" />
        ~
        <input v-model="toStr" type="datetime-local" class="sc-inp" />
        <button class="sc-btn mini" :disabled="!rangeDirty" @click="applyCustom">应用</button>
      </label>
    </div>
  </div>

  <div class="body">
    <!-- 左: 可选测点(按子站页签浏览) -->
    <div class="point-panel sc-scroll">
      <div class="p-head">测点选择</div>
      <div class="station-sel">
        <ScSelect v-model="stationKey" :options="stationOptions" placeholder="选择子站" />
      </div>
      <div class="p-filter">
        <input v-model="filter" class="sc-inp w100" placeholder="搜索测点名称/点号" />
      </div>
      <div v-if="points.length === 0 && !loading" class="sc-empty" :class="{ err: !!pickErr }">{{ pickErr ? '加载失败: ' + pickErr : '该子站无遥测/电度测点' }}</div>
      <div v-for="p in filteredPoints" :key="p.id" class="p-row">
        <span class="p-cat sc-tag" :class="p.category === 'YC' ? 'info' : p.category === 'KWH' ? 'warn' : 'ok'">{{ CATEGORY_LABEL[p.category] ?? p.category }}</span>
        <span class="p-name" :title="p.targetName || `测点${p.pointId}`">{{ p.targetName || `测点${p.pointId}` }}</span>
        <span class="p-id sc-mono">{{ p.pointId }}</span>
        <span v-if="isSelected(stationKey, p.pointId)" class="p-added">✓ 已选</span>
        <button v-else class="sc-btn mini ghost" @click="addPoint(p)">添加</button>
      </div>
    </div>

    <!-- 中: 已选测点(独立一栏,可逐个移除) -->
    <div class="sel-panel sc-scroll">
      <div class="p-head">
        <span>已选测点({{ selected.length }}/{{ MAX_SERIES }})</span>
        <button v-if="selected.length" class="sc-btn mini ghost" @click="clearAll">清空</button>
      </div>
      <div v-if="selected.length === 0" class="sc-empty">从左侧添加测点<br />支持多子站混合显示</div>
      <div v-for="(s, i) in selected" :key="s.stationId + '-' + s.pointId" class="p-row sel-row">
        <span class="s-st sc-mono" :title="s.stationName">{{ s.stationName }}</span>
        <span class="p-cat sc-tag" :class="s.category === 'YC' ? 'info' : s.category === 'KWH' ? 'warn' : 'ok'">{{ CATEGORY_LABEL[s.category] ?? s.category }}</span>
        <span class="p-name">{{ s.name || `测点${s.pointId}` }}</span>
        <span class="p-id sc-mono">{{ s.pointId }}</span>
        <button class="sc-btn mini ghost" title="移除" @click="removePoint(i)">×</button>
      </div>
    </div>

    <!-- 右: 图表 -->
    <div class="chart-panel">
      <div v-if="influxReady === false" class="guide-card">
        <div class="guide-icon">◈</div>
        <div class="guide-title">趋势曲线需要时序库</div>
        <div class="guide-text">
          历史曲线数据来自 InfluxDB / VictoriaMetrics(全局存储配置)。
          当前时序库<b>未启用</b>,无法查询历史数据。
        </div>
        <button class="sc-btn primary" @click="$emit('goto-storage')">前往全局存储启用 →</button>
      </div>
      <div ref="chartRef" class="chart" v-show="influxReady !== false && selected.length > 0" />
      <div v-if="seriesLoading" class="chart-loading">加载曲线中…</div>
      <div v-if="influxReady !== false && selected.length === 0" class="sc-empty">从左侧添加测点显示历史曲线</div>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import * as echarts from 'echarts'
import { api, CATEGORY_LABEL, type PointConfig, type TreeNode } from '../../api/scada'
import { useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const { statusMap, tree } = useScada()
const stations = computed(() => Object.values(statusMap))

/** 组织架构 → 子站全路径(如 华北区域 / 风陵渡电厂 / 1号机组),下拉与图例都用它,避免同名机组混淆。 */
function collectPaths(nodes: TreeNode[], prefix: string[], out: { stationId: string; path: string }[]) {
  for (const n of nodes) {
    const p = [...prefix, n.name]
    for (const st of n.stations) out.push({ stationId: st.stationId, path: p.join(' / ') })
    collectPaths(n.children, p, out)
  }
}
const pathList = computed(() => {
  const out: { stationId: string; path: string }[] = []
  collectPaths(tree.value, [], out)
  return out
})
const pathMap = computed(() => new Map(pathList.value.map((x) => [x.stationId, x.path])))
const stationOptions = computed(() => {
  const out = pathList.value.map((x) => ({ value: x.stationId, label: `${x.path} (${x.stationId})` }))
  const known = new Set(out.map((o) => o.value))
  // 兜底: 树里没有的站按名称列出
  for (const s of stations.value) {
    if (!known.has(s.stationId)) out.push({ value: s.stationId, label: `${s.name || s.stationId} (${s.stationId})` })
  }
  return out
})

interface SelPoint {
  stationId: string
  stationName: string
  pointId: number
  name: string
  unit: string
  category: string
}

const MAX_SERIES = 16

/** 时序库启用状态: null=检测中/未知, false=未启用(引导去全局存储), true=已启用。 */
const influxReady = ref<boolean | null>(null)

defineEmits<{ (e: 'goto-storage'): void }>()

const stationKey = ref('')
const points = ref<PointConfig[]>([])
const loading = ref(false)
/// 曲线查询加载态(R8-2): loadSeries 期间显示加载遮罩,避免网络慢时无反馈。
const seriesLoading = ref(false)
/// 测点列表加载失败原因(R4-1): 非空时空态显示「加载失败」而非误导性的「无测点」。
const pickErr = ref('')
const selected = ref<SelPoint[]>([])
const filter = ref('')
const msg = ref('')
const msgErr = ref(false)
const rangeKey = ref('1h')
const fromStr = ref('')
const toStr = ref('')
/// 最近一次已应用的时间范围(R8-2): 用于「应用」按钮禁用态,避免无效点击。
const appliedFrom = ref('')
const appliedTo = ref('')
const rangeDirty = computed(() => fromStr.value !== appliedFrom.value || toStr.value !== appliedTo.value)

const pointCache = new Map<string, PointConfig[]>()

const filteredPoints = computed(() => {
  const f = filter.value.trim().toLowerCase()
  if (!f) return points.value
  return points.value.filter(
    (p) => p.targetName.toLowerCase().includes(f) || String(p.pointId).includes(f),
  )
})

function isSelected(stationId: string, pointId: number) {
  return selected.value.some((s) => s.stationId === stationId && s.pointId === pointId)
}

async function pickStation(id: string) {
  if (!id) return
  filter.value = ''
  pickErr.value = ''
  if (pointCache.has(id)) {
    points.value = pointCache.get(id)!
    return
  }
  loading.value = true
  try {
    const pts = await api.getPoints(id)
    const list = pts.filter((p) => p.category === 'YC' || p.category === 'KWH' || p.category === 'YX')
    pointCache.set(id, list)
    if (stationKey.value === id) points.value = list
  } catch (e: any) {
    // R4-1: 测点列表加载失败给出可见反馈,不再静默留空。
    const text = String(e)
    pickErr.value = text
    points.value = []
    showToast(`加载测点失败: ${text}`, 'err')
  } finally {
    loading.value = false
  }
}

watch(stationKey, (id) => {
  if (id) void pickStation(id)
})

function addPoint(p: PointConfig) {
  if (isSelected(stationKey.value, p.pointId)) return
  if (selected.value.length >= MAX_SERIES) {
    msg.value = `最多同时显示 ${MAX_SERIES} 个测点`
    msgErr.value = true
    return
  }
  selected.value = [
    ...selected.value,
    {
      stationId: stationKey.value,
      stationName: pathMap.value.get(stationKey.value) || stationKey.value,
      pointId: p.pointId,
      name: p.targetName,
      unit: p.unit,
      category: p.category,
    },
  ]
  void loadSeries()
}

function removePoint(i: number) {
  selected.value = selected.value.filter((_, idx) => idx !== i)
  void loadSeries()
}

function clearAll() {
  selected.value = []
  if (chart) chart.setOption({ series: [] }, true)
}

function pickRange(key: string) {
  rangeKey.value = key
  const now = Date.now()
  const hours = { '1h': 1, '6h': 6, '24h': 24, '7d': 168 }[key] ?? 1
  const from = new Date(now - hours * 3600_000)
  const to = new Date(now)
  fromStr.value = toLocalInput(from)
  toStr.value = toLocalInput(to)
  appliedFrom.value = fromStr.value
  appliedTo.value = toStr.value
  void loadSeries()
}

function toLocalInput(d: Date) {
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`
}

function applyCustom() {
  rangeKey.value = ''
  appliedFrom.value = fromStr.value
  appliedTo.value = toStr.value
  void loadSeries()
}

function rangeMs() {
  if (fromStr.value && toStr.value) {
    return { from: new Date(fromStr.value).getTime(), to: new Date(toStr.value).getTime() }
  }
  const to = Date.now()
  return { from: to - 3600_000, to }
}

const ranges = [
  { key: '1h', label: '近1小时' },
  { key: '6h', label: '近6小时' },
  { key: '24h', label: '近24小时' },
  { key: '7d', label: '近7天' },
]

const PALETTE = ['#58a6ff', '#34d399', '#f5b640', '#ff6b6b', '#b48cff', '#5bc0ff', '#ff8fb3', '#9aa7c0', '#7cc0ff', '#2dd4bf', '#f59e0b', '#f87171', '#a78bfa', '#fda4af', '#94a3b8', '#e879f9']

async function loadSeries() {
  if (selected.value.length === 0) return
  msg.value = ''
  seriesLoading.value = true
  const { from, to } = rangeMs()
  if (to <= from) {
    seriesLoading.value = false
    msg.value = '时间范围无效'
    msgErr.value = true
    return
  }
  try {
    // 按子站分组并行查询,再按用户选择顺序合并(多子站同屏)。
    const byStation = new Map<string, number[]>()
    for (const s of selected.value) {
      if (!byStation.has(s.stationId)) byStation.set(s.stationId, [])
      byStation.get(s.stationId)!.push(s.pointId)
    }
    const results = await Promise.all(
      [...byStation.entries()].map(async ([sid, pids]) => {
        const series = await api.getTrend(sid, pids, from, to)
        return { sid, series }
      }),
    )
    const bySid = new Map(results.map((r) => [r.sid, r.series]))
    const flat: any[] = []
    for (const s of selected.value) {
      const found = (bySid.get(s.stationId) ?? []).find((x: any) => x.pointId === s.pointId)
      if (found) {
        flat.push({
          ...found,
          displayName: `${s.stationName}·${found.name}(${found.pointId})${found.unit ? ' ' + found.unit : ''}`,
        })
      }
    }
    renderChart(flat)
  } catch (e: any) {
    msg.value = String(e)
    msgErr.value = true
  } finally {
    seriesLoading.value = false
  }
}

let chart: echarts.ECharts | null = null
const chartRef = ref<HTMLDivElement | null>(null)

function renderChart(series: any[]) {
  if (!chartRef.value) return
  // 若实例绑定的 DOM 已被替换(防御)则重建,保证曲线总能画上。
  if (!chart || chart.getDom() !== chartRef.value) {
    if (chart) chart.dispose()
    chart = echarts.init(chartRef.value)
  }
  // 多 Y 轴: 按单位分组(遥信单独 0/1 轴),不同标度的测点各用自己的坐标;
  // 单位种类 > 6 时退回单一标度(避免满屏坐标轴)。
  const unitKey = (s: any) => (s.category === 'YX' ? 'YX(0/1)' : s.unit || '值')
  const distinct = [...new Set(series.map(unitKey))]
  const multi = distinct.length > 1 && distinct.length <= 6
  const axisOf = new Map<string, number>()
  if (multi) distinct.forEach((u, i) => axisOf.set(u, i))
  const yAxes = multi
    ? distinct.map((u, i) => ({
        type: 'value' as const,
        name: u,
        position: i % 2 === 0 ? ('left' as const) : ('right' as const),
        scale: true,
        min: u === 'YX(0/1)' ? 0 : undefined,
        max: u === 'YX(0/1)' ? 1 : undefined,
        axisLine: { show: false },
        axisLabel: { color: '#9aa7c0', fontSize: 11 },
        splitLine: { show: i === 0, lineStyle: { color: '#1d2434' } },
        nameTextStyle: { color: '#7cc0ff', fontSize: 10 },
      }))
    : [{
        type: 'value' as const,
        scale: true,
        axisLine: { show: false },
        axisLabel: { color: '#9aa7c0', fontSize: 11 },
        splitLine: { lineStyle: { color: '#1d2434' } },
      }]
  const option: any = {
    backgroundColor: 'transparent',
    color: PALETTE,
    tooltip: {
      trigger: 'axis',
      backgroundColor: '#181f31',
      borderColor: '#35436a',
      textStyle: { color: '#e9eef8', fontSize: 12 },
      valueFormatter: (v: number) => (v === null ? '-' : v),
    },
    legend: {
      top: 6,
      textStyle: { color: '#9aa7c0', fontSize: 11 },
      type: 'scroll',
    },
    grid: { left: multi ? 72 : 60, right: multi ? 72 : 20, top: 40, bottom: 60 },
    xAxis: {
      type: 'time',
      axisLine: { lineStyle: { color: '#35436a' } },
      axisLabel: { color: '#9aa7c0', fontSize: 11, hideOverlap: true },
      splitLine: { show: false },
    },
    yAxis: yAxes,
    dataZoom: [
      { type: 'inside', throttle: 50 },
      { type: 'slider', height: 18, bottom: 10, borderColor: '#35436a', backgroundColor: '#131826', fillerColor: 'rgba(88,166,255,0.15)' },
    ],
    series: series.map((s) => ({
      name: s.displayName,
      type: 'line',
      yAxisIndex: multi ? (axisOf.get(unitKey(s)) ?? 0) : 0,
      showSymbol: false,
      sampling: 'lttb',
      smooth: false,
      lineStyle: { width: 1.5 },
      data: s.points.map((p: any) => [p.timeMs, p.value]),
    })),
  }
  chart.setOption(option, true)
  chart.resize()
}

const onResize = () => chart?.resize()
onMounted(async () => {
  // 检测时序库是否启用: 未启用则图表区显示引导卡片(P3-7)。
  try {
    const cfg = await api.getInfluxConfig()
    influxReady.value = cfg.enabled
  } catch {
    influxReady.value = null
  }
  if (stationOptions.value.length > 0) stationKey.value = stationOptions.value[0].value
  pickRange('1h')
  window.addEventListener('resize', onResize)
})
onUnmounted(() => {
  window.removeEventListener('resize', onResize)
  chart?.dispose()
})
</script>

<style scoped>
.trend { display: flex; flex-direction: column; height: 100%; padding: 18px 22px; }
.head { display: flex; align-items: flex-start; justify-content: space-between; margin-bottom: 12px; }
.head h2 { margin: 0; font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.sub { font-size: 12px; color: var(--sc-text-3); margin-top: 3px; }
.head-right { display: flex; align-items: center; gap: 10px; }
.small { font-size: 12px; }
.bar { display: flex; align-items: center; gap: 14px; margin-bottom: 12px; flex-wrap: wrap; }
.ranges { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.range-btn {
  background: var(--sc-bg-2); border: 1px solid var(--sc-line); color: var(--sc-text-2);
  border-radius: var(--sc-radius-sm); padding: 4px 12px; font-size: 12px; cursor: pointer;
}
.range-btn.active { background: var(--sc-accent-soft); color: #7cc0ff; border-color: var(--sc-accent-line); }
.custom-range { display: flex; align-items: center; gap: 6px; margin-left: 8px; }
.body { flex: 1; display: flex; gap: 12px; min-height: 0; }
.point-panel, .sel-panel {
  width: 250px; flex-shrink: 0; overflow-y: auto;
  background: var(--sc-bg-2); border: 1px solid var(--sc-line); border-radius: var(--sc-radius);
  padding: 10px;
}
.p-head { display: flex; justify-content: space-between; align-items: center; font-size: 13px; font-weight: 600; color: var(--sc-text-1); margin-bottom: 8px; }
.err { color: var(--sc-err); }
.station-sel { margin-bottom: 8px; }
.p-filter { margin-bottom: 8px; }
.p-row {
  display: flex; align-items: center; gap: 6px; padding: 4px 6px; border-radius: 4px;
  font-size: 12px; color: var(--sc-text-2);
}
.p-row:hover { background: var(--sc-bg-4); }
.p-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.p-id { color: var(--sc-text-4); font-size: 10px; }
.p-added { color: #2ea043; font-size: 11px; flex-shrink: 0; }
.sel-row { border-bottom: 1px dashed var(--sc-line); }
.s-st {
  max-width: 72px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  color: #7cc0ff; font-size: 10px; flex-shrink: 0;
}
.chart-panel { flex: 1; min-width: 0; background: var(--sc-bg-2); border: 1px solid var(--sc-line); border-radius: var(--sc-radius); display: flex; align-items: stretch; justify-content: center; position: relative; }
.chart { flex: 1; min-height: 300px; }
.chart-loading {
  position: absolute; inset: 0; display: flex; align-items: center; justify-content: center;
  color: var(--sc-text-2); font-size: 13px; background: rgba(4, 7, 13, 0.5);
}
.guide-card {
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px;
  max-width: 420px; margin: auto; padding: 28px; text-align: center;
}
.guide-icon {
  width: 48px; height: 48px; border-radius: 12px; display: flex; align-items: center; justify-content: center;
  background: linear-gradient(135deg, rgba(88, 166, 255, 0.35), rgba(88, 166, 255, 0.08));
  border: 1px solid var(--sc-accent-line); color: #7cc0ff; font-size: 20px;
}
.guide-title { font-size: 15px; font-weight: 700; color: var(--sc-text-1); }
.guide-text { font-size: 12px; color: var(--sc-text-3); line-height: 1.7; }
.guide-text b { color: var(--sc-text-1); }
</style>

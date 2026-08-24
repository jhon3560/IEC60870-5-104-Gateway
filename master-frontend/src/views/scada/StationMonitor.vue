<template>
<div class="monitor">
  <div class="bar">
    <ScSelect v-model="stationId" class="station-sel" :options="stationOptions" />
    <span v-if="stationId && path" class="ctx-path" :title="path">{{ path }}</span>
    <div class="tabs">
      <button v-for="c in categories" :key="c.key" class="tab" :class="{ active: cat === c.key }" @click="cat = c.key">
        {{ c.label }} <span class="cnt">{{ countOf(c.key) }}</span>
      </button>
    </div>
    <input v-model="keyword" class="sc-inp search-inp" placeholder="搜索点号/名称" />
    <span class="sc-spacer" />
    <span class="dim">活跃链路 <b class="hl sc-mono">{{ detail?.activeLink ?? '—' }}</b></span>
    <button class="sc-btn ghost" @click="reload">刷新</button>
  </div>

  <div v-if="detail?.unmatchedIoas?.length" class="unmatched-banner" title="收到但未匹配点表的 IOA">
    未匹配点表的 IOA({{ detail.unmatchedIoas.length }}):
    <span class="mono">{{ detail.unmatchedIoas.slice(0, 20).join('、') }}{{ detail.unmatchedIoas.length > 20 ? '…' : '' }}</span>
  </div>

  <div v-if="!stationId" class="sc-empty">请先在左侧选择一个子站</div>
  <div v-else-if="filtered.length === 0" class="sc-empty" :class="{ err: loadErr }">
    {{ loadErr ? '加载失败: ' + loadErr : keyword.trim() ? '无匹配测点' : '该分类暂无数据(等待总召/自发上送)' }}
  </div>
  <div v-else class="table-wrap sc-scroll" ref="wrapRef" @scroll.passive="onScroll">
    <div class="table" :style="{ height: totalH + 'px' }">
      <table class="sc-table">
        <thead>
          <tr>
            <th class="c-ioa">点号</th>
            <th>名称</th>
            <th>类型</th>
            <th class="c-val">值</th>
            <th>单位</th>
            <th>品质</th>
            <th class="c-ts">时标</th>
          </tr>
        </thead>
        <tbody :style="{ transform: `translateY(${offsetY}px)` }">
          <tr v-for="p in visible" :key="pointKey(p)" :class="{ bad: p.qualityBad }">
            <td class="c-ioa sc-mono">{{ p.pointId }}</td>
            <td>{{ p.name || `测点${p.pointId}` }}</td>
            <td class="sc-mono dim">{{ typeName(p.asduTypeId) }}</td>
            <td class="c-val sc-mono" :class="{ chg: changed.has(pointKey(p)) }">{{ p.value }}</td>
            <td class="dim">{{ p.unit || '—' }}</td>
            <td>
              <span class="q" :class="{ qbad: p.qualityBad }">{{ p.quality }}</span>
            </td>
            <td class="dim sc-mono small c-ts">{{ fmtTs(p.timestamp) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { api, CATEGORY_LABEL, fmtLocal, type EngineeredPoint, type StationDetail } from '../../api/scada'
import { onEvent, useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const ROW_H = 30
const props = defineProps<{ initialStation?: string }>()
const { statusMap, stationPath } = useScada()
const stations = computed(() => Object.values(statusMap))
/** 组织路径上下文(如 华北区域 / 风陵渡电厂)。 */
const path = computed(() => (stationId.value ? stationPath(stationId.value, '') : ''))
const stationOptions = computed(() =>
  stations.value.map((s) => ({ value: s.stationId, label: `${s.name || s.stationId} (${s.stationId})` })),
)

const stationId = ref('')
const cat = ref('YX')
/// 测点搜索关键字(R6-1): 按 点号/名称 过滤,大小写不敏感;为空则不过滤。
const keyword = ref('')
/// 加载失败原因(R4-1): 非空时空态显示「加载失败」而非误导性的「暂无数据」。
const loadErr = ref('')
// 支持 YX/YC 同号: 键 = pointId + 分类,避免同 IOA 不同类互相覆盖。
const pointKey = (p: EngineeredPoint) => `${p.pointId}:${p.category}`
const points = ref<Map<string, EngineeredPoint>>(new Map())
const detail = ref<StationDetail | null>(null)
const changed = ref<Set<string>>(new Set())
let changeTimer: number | undefined

const categories = [
  { key: 'YX', label: CATEGORY_LABEL.YX },
  { key: 'YC', label: CATEGORY_LABEL.YC },
  { key: 'SOE', label: CATEGORY_LABEL.SOE },
  { key: 'KWH', label: CATEGORY_LABEL.KWH },
]

// 虚拟滚动
const wrapRef = ref<HTMLElement | null>(null)
const scrollTop = ref(0)
const viewH = ref(600)
const filtered = computed(() => {
  const kw = keyword.value.trim().toLowerCase()
  const list = [...points.value.values()].filter((p) => {
    if (p.category !== cat.value) return false
    if (!kw) return true
    // R6-1: 点号或名称命中即保留,大小写不敏感。
    return String(p.pointId).toLowerCase().includes(kw) || (p.name ?? '').toLowerCase().includes(kw)
  })
  return list.sort((a, b) => a.pointId - b.pointId)
})
const totalH = computed(() => filtered.value.length * ROW_H)
const startIdx = computed(() => Math.max(0, Math.floor(scrollTop.value / ROW_H) - 5))
const endIdx = computed(() => Math.min(filtered.value.length, Math.ceil((scrollTop.value + viewH.value) / ROW_H) + 5))
const visible = computed(() => filtered.value.slice(startIdx.value, endIdx.value))
const offsetY = computed(() => startIdx.value * ROW_H)

function onScroll() {
  scrollTop.value = wrapRef.value?.scrollTop ?? 0
  viewH.value = wrapRef.value?.clientHeight ?? 600
}

function countOf(key: string) {
  let n = 0
  for (const p of points.value.values()) if (p.category === key) n++
  return n
}

function typeName(id: number) {
  const names: Record<number, string> = {
    1: 'M_SP_NA', 2: 'M_SP_TA', 3: 'M_DP_NA', 4: 'M_DP_TA', 5: 'M_ST_NA', 7: 'M_BO_NA',
    8: 'M_BO_TA', 9: 'M_ME_NA', 10: 'M_ME_TA', 11: 'M_ME_NB', 13: 'M_ME_NC', 15: 'M_IT_NA',
    21: 'M_ME_ND', 30: 'M_SP_TB', 31: 'M_DP_TB', 32: 'M_ST_TB', 33: 'M_BO_TB',
    34: 'M_ME_TD', 35: 'M_ME_TE', 36: 'M_ME_TF', 37: 'M_IT_TB',
    38: 'M_EP_TD', 39: 'M_EP_TE', 40: 'M_EP_TF', 70: 'M_EI_NA',
  }
  return names[id] ?? `T${id}`
}

function fmtTs(ts: string | null) {
  return fmtLocal(ts, true)
}

async function reload() {
  if (!stationId.value) return
  loadErr.value = ''
  try {
    const d = await api.getStationDetail(stationId.value)
    detail.value = d
    points.value = new Map(d.points.map((p) => [pointKey(p), p]))
  } catch (e: any) {
    // R4-1: 读操作失败给出可见反馈,并区分「加载失败」与「暂无数据」空态。
    const text = String(e)
    loadErr.value = text
    showToast(`加载失败: ${text}`, 'err')
  }
}

const offEvent = onEvent((ev) => {
  if (ev.kind === 'data' && ev.stationId === stationId.value) {
    lastDataAt = Date.now()
    const m = new Map(points.value)
    const ids = new Set(changed.value)
    for (const p of ev.points) {
      m.set(pointKey(p), p)
      ids.add(pointKey(p))
    }
    points.value = m
    changed.value = ids
    if (changeTimer) window.clearTimeout(changeTimer)
    changeTimer = window.setTimeout(() => (changed.value = new Set()), 1200)
  }
})

// ---- WS 迟到兜底(P2 回归修复): 测点表格依赖 WS data 事件增量更新;若 WS 断流/被挡,
// 界面冻结而侧栏(5s REST 轮询)仍在动。定时器检测: 子站在采集(有活跃链路)却超过
// 15s 未收到任何 data 事件 → 判定 WS 异常,自动走 REST getStationDetail 兜底刷新。 ----
let lastDataAt = Date.now()
let staleTimer: number | undefined

function armStaleTimer() {
  if (staleTimer) window.clearInterval(staleTimer)
  staleTimer = window.setInterval(() => {
    if (!stationId.value) return
    // 仅在子站确实在采集时兜底,离线子站不发起无谓轮询。
    if (detail.value?.activeLink && Date.now() - lastDataAt > 15_000) {
      void reload()
    }
  }, 5000)
}

watch(stationId, () => {
  points.value = new Map()
  detail.value = null
  lastDataAt = Date.now()
  void reload()
})

onMounted(() => {
  if (props.initialStation) stationId.value = props.initialStation
  else if (!stationId.value && stations.value.length > 0) stationId.value = stations.value[0].stationId
  armStaleTimer()
})

watch(() => props.initialStation, (id) => {
  if (id && id !== stationId.value) stationId.value = id
})

onUnmounted(() => {
  offEvent()
  if (staleTimer) window.clearInterval(staleTimer)
  if (changeTimer) window.clearTimeout(changeTimer)
})
</script>

<style scoped>
.monitor { display: flex; flex-direction: column; height: 100%; }
.unmatched-banner {
  margin: 0 20px; padding: 6px 10px; font-size: 12px;
  background: var(--sc-err-soft); border: 1px solid rgba(255, 107, 107, 0.35);
  border-radius: var(--sc-radius-sm); color: var(--sc-err);
}
.unmatched-banner .mono { font-family: var(--sc-font-mono, monospace); }
.bar {
  display: flex; align-items: center; gap: 12px;
  padding: 12px 20px;
  border-bottom: 1px solid var(--sc-line);
  background: linear-gradient(180deg, var(--sc-bg-1), var(--sc-bg-0));
  flex-shrink: 0;
}
.station-sel { min-width: 240px; }
.ctx-path { font-size: 11px; color: var(--sc-text-4); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 320px; }
.tabs { display: flex; gap: 2px; background: var(--sc-bg-2); border: 1px solid var(--sc-line); border-radius: var(--sc-radius-sm); padding: 2px; }
.tab {
  background: none; border: none; color: var(--sc-text-3);
  padding: 4px 12px; border-radius: 4px; cursor: pointer; font-size: 12px; font-family: var(--sc-font);
  transition: background 0.12s, color 0.12s;
}
.tab:hover { color: var(--sc-text-1); }
.tab.active { background: var(--sc-accent-soft); color: #7cc0ff; font-weight: 600; }
.cnt { color: var(--sc-text-4); font-size: 11px; margin-left: 2px; }
.search-inp { width: 170px; }
.dim { color: var(--sc-text-3); }
.hl { color: var(--sc-ok); }

.table-wrap { flex: 1; overflow: auto; padding: 10px 24px 20px; }
.table { position: relative; }
tbody tr { height: 30px; }
tbody tr:hover td { background: var(--sc-bg-4) !important; }
tbody tr.bad td { color: var(--sc-err); }
.small { font-size: 11px; }
.err { color: var(--sc-err); }
.c-ioa { width: 70px; color: #9cc4ff; }
.c-val { font-weight: 600; color: #7cc0ff !important; font-size: 13px; text-align: right; padding-right: 6px; }
.c-ts { min-width: 158px; white-space: nowrap; }
tr.bad .c-val { color: var(--sc-err) !important; }
.chg { background: var(--sc-accent-soft) !important; }
.q { font-size: 11px; padding: 1px 8px; border-radius: 999px; background: rgba(52, 211, 153, 0.14); color: var(--sc-ok); border: 1px solid rgba(52, 211, 153, 0.28); }
.q.qbad { background: rgba(255, 107, 107, 0.14); color: var(--sc-err); border-color: rgba(255, 107, 107, 0.28); }
</style>

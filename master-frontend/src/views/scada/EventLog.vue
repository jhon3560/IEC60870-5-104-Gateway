<template>
<div class="soe">
  <div class="bar">
    <div>
      <h2>事件记录 (SOE)</h2>
      <div class="sub">带时标的遥信变位,按时间倒序</div>
    </div>
    <ScSelect v-model="stationFilter" class="sel-w" :options="filterOptions" />
    <span class="sc-spacer" />
    <span class="dim">共 {{ records.length }} 条(本页)</span>
    <button class="sc-btn ghost" @click="reload">刷新</button>
    <button class="sc-btn ghost" :disabled="records.length === 0" @click="exportCsv">导出 CSV</button>
    <button class="sc-btn" :disabled="!hasMore" @click="loadMore">加载更多</button>
  </div>

  <div v-if="records.length === 0" class="sc-empty" :class="{ err: loadErr }">{{ loadErr ? '加载失败: ' + loadErr : '暂无事件。遥信变位(带时标)会自动记录于此。' }}</div>
  <div v-else class="table-wrap sc-scroll">
    <table class="sc-table">
      <thead>
        <tr>
          <th>时间</th>
          <th>子站</th>
          <th class="c-ioa">点号</th>
          <th>名称</th>
          <th>变化</th>
          <th>品质</th>
          <th>链路</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="r in records" :key="r.id + '-' + r.ts + '-' + r.pointId" :class="{ new: r._new }">
          <td class="sc-mono">{{ fmtTs(r.ts) }}</td>
          <td>{{ stationName(r.stationId) }}</td>
          <td class="c-ioa sc-mono">{{ r.pointId }}<template v-if="r.category"> <span class="cat">{{ r.category }}</span></template></td>
          <td>{{ r.targetName || `测点${r.pointId}` }}</td>
          <td class="sc-mono">
            <span class="old">{{ r.oldValue }}</span>
            <span class="arrow">→</span>
            <span class="nv">{{ r.newValue }}</span>
          </td>
          <td>
            <span class="q" :class="{ qbad: r.quality !== 'OK' }">{{ r.quality }}</span>
          </td>
          <td class="dim sc-mono">{{ r.sourceLink }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { api, fmtLocal, type SoeRecord } from '../../api/scada'
import { onEvent, useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const PAGE = 200
const { statusMap } = useScada()
const stations = computed(() => Object.values(statusMap))
const filterOptions = computed(() => [
  { value: '', label: '全部子站' },
  ...stations.value.map((s) => ({ value: s.stationId, label: `${s.name || s.stationId} (${s.stationId})` })),
])

const stationFilter = ref('')
/// UI 记录 = SOE 记录 + 前端「新到达」高亮标记(WS 推入的记录 id=0,不能用 id 判新)。
type SoeRecordUi = SoeRecord & { _new?: boolean }
const records = ref<SoeRecordUi[]>([])
const hasMore = ref(false)
/// 加载失败原因(R4-1): 非空时空态显示「加载失败」而非误导性的「暂无事件」。
const loadErr = ref('')

function fmtTs(ts: string) {
  return fmtLocal(ts, true)
}

function stationName(id: string) {
  return statusMap[id]?.name || id
}

/// CSV 字段转义(R6-2): 含逗号/引号/换行的字段加引号包裹,内部引号翻倍。
/// P1-20: 以公式注入前缀(= + - @ TAB CR)开头的单元格前置单引号,防 Excel 按公式执行。
function csvEscape(v: unknown): string {
  const s = v === null || v === undefined ? '' : String(v)
  const dangerous = /^[=+\-@\t\r]/.test(s)
  if (/[",\n\r]/.test(s)) return `"${dangerous ? "'" : ''}${s.replace(/"/g, '""')}"`
  if (dangerous) return `'${s}`
  return s
}

/// 导出当前已加载记录为 CSV(R6-2): 前端 Blob + a.download,加 BOM 便于 Excel 中文。
function exportCsv() {
  if (records.value.length === 0) return
  const header = ['时间', '子站', '点号', '名称', '旧值', '新值', '品质', '链路']
  const rows = records.value.map((r) => [
    r.ts,
    stationName(r.stationId),
    r.pointId,
    r.targetName || `测点${r.pointId}`,
    r.oldValue,
    r.newValue,
    r.quality,
    r.sourceLink,
  ])
  const csv = '\uFEFF' + [header, ...rows].map((row) => row.map(csvEscape).join(',')).join('\r\n')
  const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = `soe-${new Date().toISOString().slice(0, 10)}.csv`
  a.click()
  URL.revokeObjectURL(url)
  showToast(`已导出 ${records.value.length} 条事件`, 'ok')
}

async function reload() {
  loadErr.value = ''
  try {
    const list = await api.querySoe(stationFilter.value || null, null, PAGE)
    records.value = list
    hasMore.value = list.length === PAGE
  } catch (e: any) {
    // R4-1: 读操作失败给出可见反馈,不静默。
    const text = String(e)
    loadErr.value = text
    showToast(`加载失败: ${text}`, 'err')
  }
}

async function loadMore() {
  const last = records.value[records.value.length - 1]
  if (!last) return
  try {
    const more = await api.querySoe(stationFilter.value || null, last.id, PAGE)
    records.value.push(...more)
    hasMore.value = more.length === PAGE
  } catch (e: any) {
    // R4-1: 分页加载失败至少 toast,不静默。
    showToast(`加载更多失败: ${String(e)}`, 'err')
  }
}

const offEvent = onEvent((ev) => {
  if (ev.kind !== 'soe') return
  if (stationFilter.value && ev.stationId !== stationFilter.value) return
  // WS 实时推入的记录 id 恒为 0,用前端「新到达」标记做高亮(R8-1: 之前 id>latestSeen 永不成立)。
  const rec: SoeRecordUi = { ...ev.record, _new: true }
  records.value = [rec, ...records.value].slice(0, 500)
  window.setTimeout(() => {
    rec._new = false
    records.value = [...records.value]
  }, 3000)
})

watch(stationFilter, () => {
  void reload()
})

onMounted(() => void reload())
onUnmounted(() => offEvent())
</script>

<style scoped>
.soe { padding: 22px 24px; }
.bar { display: flex; align-items: center; gap: 12px; margin-bottom: 16px; }
.bar h2 { margin: 0; font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.sub { font-size: 12px; color: var(--sc-text-3); margin-top: 3px; }
.sel-w { min-width: 220px; }
.dim { color: var(--sc-text-3); }
.err { color: var(--sc-err); }
.table-wrap { overflow: auto; border: 1px solid var(--sc-line); border-radius: var(--sc-radius); background: var(--sc-bg-2); }
tbody tr.new td { background: rgba(52, 211, 153, 0.10); }
tbody tr.new td:first-child { border-left: 2px solid var(--sc-ok); }
.c-ioa { width: 70px; }
.c-ioa .cat { font-size: 10px; color: var(--sc-text-3); border: 1px solid var(--sc-line); border-radius: 4px; padding: 0 4px; margin-left: 4px; }
.old { color: var(--sc-text-3); }
.arrow { color: var(--sc-text-2); margin: 0 6px; }
.nv { color: #7cc0ff; font-weight: 600; }
.q { font-size: 11px; padding: 1px 8px; border-radius: 999px; background: var(--sc-ok-soft); color: var(--sc-ok); border: 1px solid rgba(52, 211, 153, 0.35); }
.q.qbad { background: var(--sc-err-soft); color: var(--sc-err); border-color: rgba(255, 107, 107, 0.35); }
</style>

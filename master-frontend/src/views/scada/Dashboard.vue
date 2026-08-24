<template>
<div class="dash">
  <div class="dash-head">
    <div>
      <h2>运行总览</h2>
      <div class="dash-sub">全部子站采集状态与链路健康一览</div>
    </div>
    <div class="head-stats">
      <span class="stat-chip ok">● 在线 {{ onlineCount }}</span>
      <span class="stat-chip dim2">总计 {{ stations.length }}</span>
      <button class="sc-btn ghost" @click="refresh()">刷新</button>
    </div>
  </div>

  <div v-if="stations.length === 0" class="sc-empty">
    暂无子站。请到「配置管理」创建单位、子站与链路。
    <div style="margin-top: 12px">
      <button class="sc-btn primary" @click="$emit('goto-config')">前往子站管理 →</button>
    </div>
  </div>

  <div class="cards">
    <div v-for="s in stations" :key="s.stationId" class="card">
      <div class="card-head">
        <span class="sc-dot glow" :style="{ background: stationColor(s), color: stationColor(s) }" />
        <div class="st-info">
          <div class="st-name">{{ s.name || s.stationId }}</div>
          <div class="st-id sc-mono">{{ s.stationId }}<template v-if="s.ownerNode"> · {{ s.ownerNode }}</template></div>
        </div>
        <span class="st-state" :style="{ color: stationColor(s) }">{{ stateText(s) }}</span>
        <span class="sc-spacer" />
        <button v-if="!s.enabled" class="sc-btn mini ok" @click="toggle(s, true)">启动</button>
        <button v-else class="sc-btn mini warn" @click="toggle(s, false)">停止</button>
      </div>

      <div class="card-body">
        <div class="kv">
          <span class="k">活跃链路</span>
          <span class="v" :class="{ ok: s.activeLink }">{{ s.activeLink ?? '—' }}</span>
        </div>
        <div class="kv">
          <span class="k">测点</span>
          <span class="v sc-mono">{{ s.pointCount }}<template v-if="s.configuredPointCount != null"> / {{ s.configuredPointCount }} 配置</template></span>
        </div>
        <div class="kv">
          <span class="k">链路异常</span>
          <span class="v sc-mono" :class="badLinkCount(s) > 0 ? 'bad' : 'ok'">{{ badLinkCount(s) }}<span v-if="badLinkCount(s) > 0"> ⚠</span></span>
        </div>
        <div class="links">
          <div v-for="l in s.links" :key="l.linkId" class="link-row">
            <span class="sc-dot sm" :style="{ background: LINK_STATE_COLOR[l.state] ?? 'var(--sc-mute)' }" />
            <span class="l-id sc-mono">{{ l.linkId }}</span>
            <span class="sc-tag">{{ ROLE_LABEL[l.role] ?? l.role }}</span>
            <span class="l-state" :style="{ color: LINK_STATE_COLOR[l.state] ?? 'var(--sc-mute)' }">{{ LINK_STATE_LABEL[l.state] ?? l.state }}</span>
            <span class="l-pri">P{{ l.priority }}</span>
          </div>
          <div v-if="s.links.length === 0" class="link-row dim">未配置链路</div>
        </div>
      </div>

      <div class="card-foot">
        <span class="foot-state">{{ s.activeLink ? '数据采集中' : s.enabled ? '等待链路接入…' : '已停止' }}</span>
        <div class="foot-ops">
          <button class="sc-btn mini ghost" @click="$emit('goto-debug', s.stationId)">调试</button>
          <button class="sc-btn mini primary" @click="$emit('goto-monitor', s.stationId)">查看数据 →</button>
        </div>
      </div>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import { api, LINK_STATE_COLOR, LINK_STATE_LABEL, ROLE_LABEL } from '../../api/scada'

defineEmits<{ (e: 'goto-monitor', stationId: string): void; (e: 'goto-debug', stationId: string): void; (e: 'goto-config'): void }>()

const { statusMap, refresh } = useScada()
const stations = computed(() => Object.values(statusMap).sort((a, b) => a.stationId.localeCompare(b.stationId)))
const onlineCount = computed(() => stations.value.filter((s) => s.activeLink != null).length)

function stationColor(s: (typeof stations.value)[number]) {
  if (!s.enabled) return 'var(--sc-mute)'
  if (s.activeLink) {
    const l = s.links.find((x) => x.linkId === s.activeLink)
    if (l?.state === 'degraded') return 'var(--sc-warn)'
    return 'var(--sc-ok)'
  }
  return 'var(--sc-err)'
}

function stateText(s: (typeof stations.value)[number]) {
  if (!s.enabled) return '已停止'
  if (s.activeLink) return s.links.find((x) => x.linkId === s.activeLink)?.state === 'degraded' ? '降级' : '运行中'
  return '无活跃链路'
}

/** 异常链路数(降级/失败),作为卡片告警摘要——真实可计算数据。 */
function badLinkCount(s: (typeof stations.value)[number]) {
  return s.links.filter((l) => l.state === 'degraded' || l.state === 'failed').length
}

async function toggle(s: (typeof stations.value)[number], start: boolean) {
  const name = s.name || s.stationId
  if (!start) {
    // 危险操作二次确认(P1-1): 停止即中断采集。
    if (!window.confirm(`确认停止子站 ${name}(${s.stationId})?\n\n停止后该子站采集中断,需手动启动恢复。`)) return
  }
  try {
    await api.setStationEnabled(s.stationId, start)
    showToast(`子站 ${name} 已${start ? '启动' : '停止'}`, 'ok')
    void refresh()
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}
</script>

<style scoped>
.dash { padding: 22px 24px; }
.dash-head { display: flex; align-items: flex-start; justify-content: space-between; margin-bottom: 20px; }
.dash-head h2 { margin: 0; font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.dash-sub { font-size: 12px; color: var(--sc-text-3); margin-top: 3px; }
.head-stats { display: flex; gap: 8px; align-items: center; }
.stat-chip { padding: 4px 12px; border-radius: 999px; font-size: 12px; background: var(--sc-bg-2); border: 1px solid var(--sc-line); }
.stat-chip.ok { color: var(--sc-ok); border-color: rgba(52, 211, 153, 0.35); background: var(--sc-ok-soft); }
.stat-chip.dim2 { color: var(--sc-text-2); }

.cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(330px, 1fr)); gap: 14px; }
.card {
  background: linear-gradient(180deg, var(--sc-bg-3), var(--sc-bg-2));
  border: 1px solid var(--sc-border);
  border-radius: var(--sc-radius);
  overflow: hidden;
  transition: border-color 0.15s, transform 0.12s;
}
.card:hover { border-color: var(--sc-border-strong); transform: translateY(-2px); box-shadow: var(--sc-shadow); }

.card-head { display: flex; align-items: center; gap: 10px; padding: 12px 14px; border-bottom: 1px solid var(--sc-line); }
.st-info { min-width: 0; }
.st-name { font-weight: 600; font-size: 13px; color: var(--sc-text-1); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.st-id { font-size: 10px; color: var(--sc-text-4); letter-spacing: 0.04em; }
.st-state { font-size: 11px; font-weight: 600; margin-left: 4px; }

.card-body { padding: 10px 14px; }
.kv { display: flex; justify-content: space-between; align-items: center; padding: 3px 0; font-size: 12px; }
.kv .k { color: var(--sc-text-3); }
.kv .v { color: var(--sc-text-1); }
.kv .v.ok { color: var(--sc-ok); font-weight: 600; }

.links { margin-top: 8px; border-top: 1px dashed var(--sc-line); padding-top: 8px; display: flex; flex-direction: column; gap: 2px; }
.link-row { display: flex; align-items: center; gap: 8px; font-size: 12px; padding: 3px 0; }
.link-row.dim { color: var(--sc-text-4); }
.l-id { color: var(--sc-text-1); font-weight: 600; font-size: 11px; }
.l-state { font-size: 11px; }
.l-pri { margin-left: auto; color: var(--sc-text-4); font-size: 10px; }

.card-foot {
  display: flex; justify-content: space-between; align-items: center;
  padding: 9px 14px; background: rgba(0, 0, 0, 0.18); font-size: 11px;
  border-top: 1px solid var(--sc-line);
}
.foot-state { color: var(--sc-text-2); }
.kv .v.bad { color: var(--sc-err); font-weight: 600; }
.kv .v.ok { color: var(--sc-ok); font-weight: 600; }
.foot-ops { display: flex; gap: 6px; }
.dim { color: var(--sc-text-3); }
</style>

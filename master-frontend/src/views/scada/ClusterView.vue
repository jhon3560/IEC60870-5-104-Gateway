<template>
<div class="cluster">
  <div class="head">
    <div>
      <h2>高可用管理</h2>
      <div class="sub">节点级冗余: 主备 / 负载均衡 · 仲裁规则随节点数量</div>
    </div>
    <div class="head-right">
      <button class="sc-btn ghost" @click="reload">刷新</button>
      <button class="sc-btn primary" @click="save">保存配置</button>
      <span v-if="msg" class="small" :style="{ color: msgErr ? 'var(--sc-err)' : 'var(--sc-ok)' }">{{ msg }}</span>
    </div>
  </div>

  <div class="sc-section">
    <div class="sc-sec-head">高可用配置</div>
    <div class="grid">
      <div>
        <label>启用高可用</label>
        <label class="sc-switch">
          <input type="checkbox" v-model="cfg.enabled" />
          <span class="slider" />
        </label>
      </div>
      <div>
        <label>模式</label>
        <ScSelect v-model="cfg.mode" class="w100" :options="[
          { value: 'active_standby', label: '主备 (Active-Standby)' },
          { value: 'load_balance', label: '负载均衡 (Load-Balancing)' },
        ]" />
      </div>
      <div>
        <label>节点标识</label>
        <input v-model="cfg.nodeId" class="sc-inp w100" placeholder="node-1" />
      </div>
      <div>
        <label title="主备选主: 数字越大越优先">优先级</label>
        <input v-model.number="cfg.priority" class="sc-inp w100" type="number" />
      </div>
      <div class="full">
        <label title="每行一个对端地址,如 http://10.0.0.2:9090">对端节点(每行一个)</label>
        <textarea v-model="peersText" class="sc-inp w100" rows="3" placeholder="http://10.0.0.2:9090&#10;http://10.0.0.3:9090" />
      </div>
      <div>
        <label title="仅两节点集群必填: 任一双方都可达的 HTTP 端点(路由器/InfluxDB),连不上即自我隔离防脑裂">仲裁地址(两节点必填)</label>
        <input v-model="cfg.witnessUrl" class="sc-inp w100" placeholder="http://192.168.1.1 或 http://influx:8086/ping" />
      </div>
      <div>
        <label>心跳间隔(秒)</label>
        <input v-model.number="cfg.heartbeatIntervalS" class="sc-inp w100" type="number" min="1" />
      </div>
      <div>
        <label>失联判定超时(秒)</label>
        <input v-model.number="cfg.failoverTimeoutS" class="sc-inp w100" type="number" min="3" />
      </div>
      <div>
        <label>主备抢占稳定期(秒)</label>
        <input v-model.number="cfg.preemptDelayS" class="sc-inp w100" type="number" min="0" />
      </div>
    </div>
    <div class="note" v-if="cfg.enabled">
      <template v-if="peersList.length === 1 && !cfg.witnessUrl">⚠ 两节点集群必须配置仲裁地址,否则网络分区时无法防脑裂(保存会被拒绝)。</template>
      <template v-else-if="peersList.length === 1">两节点部署: 本节点与对端均须能访问仲裁地址,连不上的节点自动停止采集。</template>
      <template v-else-if="peersList.length >= 2">多节点部署: 多数派自我仲裁,无需外部设备。</template>
      <div style="margin-top: 6px">取消高可用后: 本节点继续单机采集(默认节点),其他节点自动解列停止采集;本节点宕机后其余节点自动恢复选举。</div>
    </div>
  </div>

  <div class="sc-section">
    <div class="sc-sec-head">成员状态</div>
    <div class="cards">
      <div class="node-card" :class="{ self: true, eligible: report.eligible }">
        <div class="node-head">
          <span class="sc-dot glow" :style="{ background: dotColor(report.eligible, report.role), color: dotColor(report.eligible, report.role) }" />
          <span class="node-id sc-mono">{{ report.nodeId || '(未命名)' }}</span>
          <span class="sc-tag" :class="roleClass(report.role)">{{ roleLabel(report.role) }}</span>
          <span class="sc-spacer" />
          <span class="pri">P{{ report.priority }}</span>
        </div>
        <div class="node-body">
          <div class="kv"><span class="k">合格(仲裁通过)</span><span class="v">{{ report.eligible ? '✓' : '✗ 已隔离' }}</span></div>
          <div class="kv"><span class="k">管辖子站</span><span class="v sc-mono">{{ report.ownedStations.length }} 个</span></div>
          <div class="owned sc-mono">{{ report.ownedStations.join(' ') || '—' }}</div>
          <div class="kv"><span class="k">配置版本</span><span class="v sc-mono">{{ report.configRev }}</span></div>
        </div>
      </div>
      <div v-for="p in report.peers" :key="p.url" class="node-card" :class="{ eligible: p.eligible && p.healthy }">
        <div class="node-head">
          <span class="sc-dot glow" :style="{ background: dotColor(p.healthy, p.role), color: dotColor(p.healthy, p.role) }" />
          <span class="node-id sc-mono">{{ p.nodeId }}</span>
          <span v-if="p.left" class="sc-tag err">已退出</span>
          <span v-else class="sc-tag" :class="roleClass(p.role)">{{ roleLabel(p.role) }}</span>
          <span class="sc-spacer" />
          <span class="pri">P{{ p.priority }}</span>
        </div>
        <div class="node-body">
          <div class="kv"><span class="k">健康</span><span class="v" :style="{ color: p.healthy ? 'var(--sc-ok)' : 'var(--sc-err)' }">{{ p.healthy ? '在线' : '失联' }}</span></div>
          <div class="kv"><span class="k">管辖子站</span><span class="v sc-mono">{{ p.ownedStations.length }} 个</span></div>
          <div class="owned dim sc-mono">{{ p.ownedStations.join(' ') || '—' }}</div>
          <div class="url dim sc-mono">{{ p.url }}</div>
        </div>
      </div>
      <div v-if="report.peers.length === 0" class="dim">未配置对端节点 — 在上方「对端节点」处添加(每行一个地址)。</div>
    </div>
  </div>

  <div class="sc-section" v-if="report.events.length > 0">
    <div class="sc-sec-head">高可用事件</div>
    <div class="events">
      <div v-for="(e, i) in [...extraEvents, ...report.events].reverse()" :key="i" class="evt">
        <span class="evt-ts sc-mono">{{ e.ts.slice(11, 19) }}</span>
        <span class="evt-kind sc-mono" :class="e.kind">{{ kindLabel(e.kind) }}</span>
        <span class="evt-detail">{{ e.detail }}</span>
      </div>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type ClusterConfig, type ClusterReport, type ClusterEvent } from '../../api/scada'
import { onEvent } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import ScSelect from './ScSelect.vue'

const report = ref<ClusterReport>({
  enabled: false, mode: 'active_standby', nodeId: '', priority: 0,
  eligible: true, role: 'standalone', ownedStations: [], peers: [], events: [], configRev: 0,
})
const cfg = ref<ClusterConfig>({
  enabled: false, mode: 'active_standby', nodeId: 'node-1', priority: 100,
  peers: [], witnessUrl: null, heartbeatIntervalS: 2, failoverTimeoutS: 10, preemptDelayS: 30,
})
const peersText = ref('')
const msg = ref('')
const msgErr = ref(false)

const peersList = computed(() =>
  peersText.value.split('\n').map((x) => x.trim()).filter(Boolean),
)

function dotColor(ok: boolean, role: string) {
  if (!ok) return 'var(--sc-err)'
  if (role === 'active') return 'var(--sc-ok)'
  if (role === 'member') return 'var(--sc-info)'
  return 'var(--sc-mute)'
}

function roleLabel(role: string) {
  return { active: '活跃', standby: '热备', member: '成员', standalone: '单机' }[role] ?? role
}

/** 角色 → 颜色语义: 活跃绿 / 热备蓝 / 成员蓝 / 单机黄(醒目区分主备单机)。 */
function roleClass(role: string) {
  return { active: 'ok', standby: 'info', member: 'info', standalone: 'warn' }[role] ?? 'mute'
}

function kindLabel(kind: string) {
  return {
    promoted_to_active: '升主',
    demoted_to_standby: '退备',
    fenced: '隔离',
    unfenced: '恢复',
    peer_lost: '对端失联',
    peer_recovered: '对端恢复',
    config_synced: '配置同步',
    cluster_dissolved: '解列',
  }[kind] ?? kind
}

async function reload() {
  try {
    report.value = await api.getClusterStatus()
    cfg.value = await api.getClusterConfig()
    peersText.value = cfg.value.peers.join('\n')
  } catch (e: any) {
    // R4-1: onMounted 里 void reload() 失败曾产生未捕获 rejection,页面停在默认空报告;
    // 现在给出可见反馈并保留旧数据。
    const text = String(e)
    msg.value = `加载失败: ${text}`
    msgErr.value = true
    showToast(`加载失败: ${text}`, 'err')
  }
}

const extraEvents = ref<ClusterEvent[]>([])
onEvent((ev) => {
  if (ev.kind === 'cluster_event') {
    extraEvents.value.push(ev.ev)
    if (extraEvents.value.length > 50) extraEvents.value.shift()
  }
})

async function save() {
  msg.value = ''
  try {
    await api.saveClusterConfig({ ...cfg.value, peers: peersList.value })
    msg.value = '已保存并生效'
    // R4-2: 与其它页面统一走全局 Toast(成功 ok / 失败 err),内联 msg 保留作持久提示。
    showToast('已保存并生效', 'ok')
    await reload()
  } catch (e: any) {
    const text = String(e)
    msg.value = text
    msgErr.value = true
    showToast(text, 'err')
  }
}

onMounted(() => void reload())
</script>

<style scoped>
.cluster { padding: 22px 24px; max-width: 1000px; }
.head { display: flex; align-items: flex-start; justify-content: space-between; margin-bottom: 18px; }
.head h2 { margin: 0; font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.sub { font-size: 12px; color: var(--sc-text-3); margin-top: 3px; }
.head-right { display: flex; align-items: center; gap: 10px; }
.small { font-size: 12px; }
.grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px 18px; }
.full { grid-column: 1 / -1; }
label { display: block; font-size: 12px; color: var(--sc-text-2); margin: 6px 0 4px; }
.note { margin-top: 12px; font-size: 12px; color: var(--sc-text-2); background: var(--sc-bg-3); border: 1px solid var(--sc-line); border-radius: var(--sc-radius-sm); padding: 8px 12px; line-height: 1.6; }
.cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 12px; }
.node-card { background: var(--sc-bg-3); border: 1px solid var(--sc-border); border-radius: var(--sc-radius); overflow: hidden; }
.node-card.eligible { border-color: rgba(52, 211, 153, 0.4); }
.node-card.self { border-color: var(--sc-accent-line); }
.node-head { display: flex; align-items: center; gap: 8px; padding: 10px 12px; border-bottom: 1px solid var(--sc-line); }
.node-id { font-weight: 700; font-size: 13px; color: var(--sc-text-1); }
.pri { font-size: 11px; color: var(--sc-text-3); }
.node-body { padding: 10px 12px; font-size: 12px; }
.kv { display: flex; justify-content: space-between; padding: 2px 0; }
.kv .k { color: var(--sc-text-3); }
.kv .v { color: var(--sc-text-1); }
.owned { margin-top: 6px; color: var(--sc-text-2); font-size: 11px; word-break: break-all; }
.owned.dim { color: var(--sc-text-4); }
.url { margin-top: 6px; font-size: 10px; }
.dim { color: var(--sc-text-3); }
.events { display: flex; flex-direction: column; gap: 4px; }
.evt { display: flex; gap: 10px; font-size: 12px; color: var(--sc-text-2); }
.evt-ts { color: var(--sc-text-3); }
.evt-kind { color: var(--sc-info); min-width: 130px; }
.evt-kind.fenced, .evt-kind.peer_lost { color: var(--sc-err); }
.evt-kind.promoted_to_active, .evt-kind.unfenced { color: var(--sc-ok); }
.evt-kind.config_synced { color: var(--sc-warn); }
</style>

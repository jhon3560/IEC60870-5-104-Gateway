<template>
<div class="config">
  <div class="left">
    <div class="left-head">
      <span>组织架构</span>
      <button class="btn mini" @click="addRootGroup">+ 单位</button>
    </div>
    <div class="tree">
      <GroupTreeItem
        v-for="g in tree"
        :key="g.id"
        :node="g"
        :depth="0"
        :selected-station="selectedStationId"
        @select-station="selectStation"
        @add-group="addGroupUnder"
        @rename-group="renameGroup"
        @del-group="delGroup"
        @add-station="addStationUnder"
      />
      <div v-if="tree.length === 0" class="empty">尚未创建单位</div>
    </div>
  </div>

  <div class="right">
    <!-- 子站详情 -->
    <template v-if="selectedStationId">
      <div class="head">
        <span class="title">{{ currentStation?.name || '' }}</span>
        <span class="dim mono">{{ selectedStationId }}</span>
        <span v-if="selPath" class="ctx-path" :title="selPath">{{ selPath }}</span>
        <span class="spacer" />
        <button class="btn ok" v-if="!currentStation?.enabled" @click="toggleStation(true)">启动</button>
        <button class="btn warn" v-else @click="toggleStation(false)">停止</button>
        <button class="btn danger" @click="deleteStation">删除子站</button>
      </div>

      <div class="section">
        <div class="sec-head">
          <span>链路</span>
          <button class="btn mini" @click="openLinkEdit()">+ 链路</button>
        </div>
        <table class="tbl">
          <thead><tr>
            <th>编码</th><th>名称</th><th>IP:端口</th><th>CA</th><th>角色</th><th>优先级</th><th>状态</th><th>TLS</th><th>操作</th>
          </tr></thead>
          <tbody>
            <tr v-for="l in links" :key="l.id">
              <td class="mono">{{ l.linkId }}</td>
              <td>{{ l.name }}</td>
              <td class="mono">{{ l.ip }}:{{ l.port }}</td>
              <td class="mono">{{ l.commonAddr }}</td>
              <td>{{ ROLE_LABEL[l.role] ?? l.role }}</td>
              <td class="mono">{{ l.priority }}</td>
              <td>
                <span class="dot" :style="{ background: LINK_STATE_COLOR[linkState(l.linkId)] ?? '#6e7681' }" />
                {{ LINK_STATE_LABEL[linkState(l.linkId)] ?? '—' }}
              </td>
              <td>{{ l.useTls ? '是' : '否' }}</td>
              <td>
                <button class="btn mini" @click="openLinkEdit(l)">编辑</button>
                <button class="btn mini danger" @click="deleteLink(l)">删除</button>
              </td>
            </tr>
            <tr v-if="links.length === 0"><td colspan="9" class="empty">未配置链路 — 一条链路即一个 TCP 连接(主/备/旁路)</td></tr>
          </tbody>
        </table>
      </div>

      <div class="section">
        <div class="sec-head">
          <span>测点表 ({{ points.length }})</span>
          <button class="btn mini" @click="openPointEdit()">+ 测点</button>
          <button class="btn mini" @click="showBulk = !showBulk">批量导入</button>
          <button class="btn mini" @click="exportCsv">导出CSV</button>
          <button class="btn mini" @click="csvFileInput?.click()">导入CSV</button>
          <button class="btn mini" @click="downloadTemplate">模板下载</button>
          <button class="btn mini danger" @click="clearPoints">清空测点</button>
          <input ref="csvFileInput" type="file" accept=".csv,text/csv" style="display: none" @change="importCsv" />
        </div>
        <div v-if="showBulk" class="bulk-box">
          <div class="dim small">
            CSV 列: <code class="mono">pointId,targetName,category,asduTypeId,unit,scale,offset,invert</code>
            (分类 YX/YC/SOE/KWH;类型ID 常用 1=单点遥信、13=短浮点遥测、15=电度;
            比例/偏移/单位可留空;名称含逗号需加英文双引号)。可用「模板下载」获取样例。
          </div>
          <textarea v-model="bulkText" rows="6" class="ta" placeholder="1,断路器合位,YX,1&#10;100,有功功率,YC,13,1.0,0.0" />
          <div>
            <button class="btn" @click="doBulkImport">导入</button>
            <label class="chk" style="margin-left: 10px"><input type="checkbox" v-model="replaceMode" /> 覆盖导入(先清空再导)</label>
            <span v-if="bulkMsg" class="dim small" style="margin-left: 8px">{{ bulkMsg }}</span>
          </div>
        </div>
        <div ref="ptsScrollEl" class="pts-scroll" @scroll="onPtsScroll">
          <table class="tbl pts-head">
            <thead><tr>
              <th>点号</th><th>名称</th><th>分类</th><th>类型</th><th>单位</th><th>比例</th><th>偏移</th><th>取反</th><th>操作</th>
            </tr></thead>
          </table>
          <!-- P1-26: 万级点表虚拟滚动 —— 固定行高 + 可视区切片 + translateY(spacer 方案,同 DataTable)。 -->
          <div v-if="points.length > 0" :style="{ height: ptsTotalHeight + 'px', position: 'relative' }">
            <table class="tbl pts-body" :style="{ transform: `translateY(${ptsOffsetY}px)` }">
              <tbody>
                <tr v-for="p in visiblePoints" :key="p.id">
                  <td class="mono">{{ p.pointId }}</td>
                  <td>{{ p.targetName }}</td>
                  <td>{{ CATEGORY_LABEL[p.category] ?? p.category }}</td>
                  <td class="mono">{{ p.asduTypeId }}</td>
                  <td>{{ p.unit || '—' }}</td>
                  <td class="mono">{{ p.scale ?? '—' }}</td>
                  <td class="mono">{{ p.offset ?? '—' }}</td>
                  <td>{{ p.invert ? '是' : '' }}</td>
                  <td>
                    <button class="btn mini" @click="openPointEdit(p)">编辑</button>
                    <button class="btn mini danger" @click="deletePoint(p)">删除</button>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
          <div v-else class="empty pts-empty">未配置测点</div>
        </div>
      </div>

      <div class="section">
        <div class="sec-head"><span>IEC104 协议参数</span></div>
        <div class="params-grid" v-if="params">
          <div v-for="f in paramFields" :key="f.key" class="p-item">
            <label class="p-label" :title="f.doc">{{ f.label }}</label>
            <input v-model.number="(params as any)[f.key]" class="inp" type="number" :min="f.min" :max="f.max" />
            <span class="p-doc dim small">{{ f.doc }}</span>
          </div>
        </div>
        <div style="margin-top: 10px">
          <button class="btn ok" @click="saveParams">保存参数</button>
          <span v-if="paramsMsg" class="dim small" style="margin-left: 8px">{{ paramsMsg }}</span>
        </div>
      </div>

    </template>
    <div v-else class="sc-empty">
      选择左侧子站进行配置,或点击左侧「+ 单位」新建。
      <div style="margin-top: 8px" class="dim">时序存储请在「全局存储」页签配置。</div>
    </div>
  </div>

  <!-- 弹窗: 单位/子站/链路/测点 -->
  <div v-if="dialog" class="modal-mask" @click.self="dialog = null">
    <div class="modal">
      <div class="m-head">{{ dialog.title }}</div>
      <div class="m-body">
        <template v-if="dialog.kind === 'group'">
          <label>单位名称</label>
          <input v-model="dialog.name" class="inp w100" />
        </template>
        <template v-else-if="dialog.kind === 'station'">
          <label>子站编码(唯一,如 RTU001)</label>
          <input v-model="dialog.stationId" class="inp w100" :disabled="!!dialog.id" />
          <label>名称</label>
          <input v-model="dialog.name" class="inp w100" />
        </template>
        <template v-else-if="dialog.kind === 'link'">
          <div class="f2">
            <div><label>链路编码</label><input v-model="dialog.linkId" class="inp w100" :disabled="!!dialog.id" /></div>
            <div><label>名称</label><input v-model="dialog.name" class="inp w100" /></div>
            <div><label>{{ dialog.protocol === 'modbus_rtu' ? '串口设备' : 'IP' }}</label><input v-model="dialog.ip" class="inp w100" :placeholder="dialog.protocol === 'modbus_rtu' ? '/dev/ttyUSB0' : '127.0.0.1'" /></div>
            <div v-if="dialog.protocol !== 'modbus_rtu'"><label>端口</label><input v-model.number="dialog.port" class="inp w100" type="number" /></div>
            <div v-if="dialog.protocol === 'iec104' || dialog.protocol === 'iec102'"><label>公共地址 CA</label><input v-model.number="dialog.commonAddr" class="inp w100" type="number" /></div>
            <div v-if="dialog.protocol.startsWith('modbus')"><label>从站号(Unit ID)</label><input v-model.number="dialog.modbusSlaveId" class="inp w100" type="number" /></div>
            <div>
              <label>角色</label>
              <ScSelect v-model="dialog.role" class="w100" :options="[{ value: 'primary', label: '主' }, { value: 'backup', label: '备' }, { value: 'bypass', label: '旁路' }]" />
            </div>
            <div>
              <label>协议</label>
              <ScSelect v-model="dialog.protocol" class="w100" :options="[
                { value: 'iec104', label: 'IEC 104' },
                { value: 'iec102', label: 'IEC 102' },
                { value: 'modbus_tcp', label: 'Modbus TCP' },
                { value: 'modbus_udp', label: 'Modbus UDP' },
                { value: 'modbus_rtu', label: 'Modbus RTU' },
                { value: 'opcua', label: 'OPC UA' },
              ]" />
            </div>
            <div v-if="dialog.protocol === 'opcua'" class="dim small" style="margin-bottom: 6px">端点: opc.tcp://{{ dialog.ip }}:{{ dialog.port }}(安全策略 None,匿名认证;nodeId 用数值与点号对应)</div>
            <div v-if="dialog.protocol === 'modbus_rtu'"><label>波特率</label><input v-model.number="dialog.modbusBaud" class="inp w100" type="number" /></div>
            <div v-if="dialog.protocol === 'modbus_rtu'"><label>数据位</label><ScSelect v-model="dialog.modbusDataBits" class="w100" :options="[{ value: 8, label: '8' }, { value: 7, label: '7' }]" /></div>
            <div v-if="dialog.protocol === 'modbus_rtu'"><label>停止位</label><ScSelect v-model="dialog.modbusStopBits" class="w100" :options="[{ value: 1, label: '1' }, { value: 2, label: '2' }]" /></div>
            <div v-if="dialog.protocol === 'modbus_rtu'"><label>校验</label><ScSelect v-model="dialog.modbusParity" class="w100" :options="[{ value: 'none', label: '无' }, { value: 'odd', label: '奇校验' }, { value: 'even', label: '偶校验' }]" /></div>
            <div><label>优先级(大者优先)</label><input v-model.number="dialog.priority" class="inp w100" type="number" /></div>
            <div><label>启用</label><ScSelect v-model="dialog.enabled" class="w100" :options="[{ value: true, label: '是' }, { value: false, label: '否' }]" /></div>
          </div>
          <template v-if="dialog.protocol === 'iec104' || dialog.protocol === 'iec102'">
            <label class="chk"><input type="checkbox" v-model="dialog.useTls" /> 启用 TLS</label>
            <template v-if="dialog.useTls">
              <label>CA 证书 (PEM)</label><input v-model="dialog.caFile" class="inp w100" />
              <label>客户端证书 (PEM, mTLS)</label><input v-model="dialog.certFile" class="inp w100" />
              <label>客户端私钥 (PEM)</label><input v-model="dialog.keyFile" class="inp w100" />
              <label class="chk"><input type="checkbox" v-model="dialog.acceptInvalidCerts" /> 接受无效证书(自签/过期)</label>
              <label class="chk"><input type="checkbox" v-model="dialog.acceptInvalidHostnames" /> 接受主机名不匹配(现场证书 CN/SAN 为设备序列号时)</label>
            </template>
          </template>
        </template>
        <template v-else-if="dialog.kind === 'point'">
          <div class="f2">
            <div><label>点号 IOA</label><input v-model.number="dialog.pointId" class="inp w100" type="number" /></div>
            <div><label>名称</label><input v-model="dialog.targetName" class="inp w100" /></div>
            <div>
              <label>分类</label>
              <ScSelect v-model="dialog.category" class="w100" :options="[{ value: 'YX', label: '遥信 YX' }, { value: 'YC', label: '遥测 YC' }, { value: 'SOE', label: 'SOE' }, { value: 'KWH', label: '电度 KWH' }]" />
            </div>
            <div><label>ASDU 类型 ID</label><input v-model.number="dialog.asduTypeId" class="inp w100" type="number" /></div>
            <div v-if="isModbusStation">
              <label>Modbus 区</label>
              <ScSelect v-model="dialog.modbusArea" class="w100" :options="[
                { value: 'coil', label: '线圈' },
                { value: 'discrete', label: '离散输入' },
                { value: 'input_reg', label: '输入寄存器' },
                { value: 'holding_reg', label: '保持寄存器' },
              ]" />
            </div>
            <div v-if="isModbusStation">
              <label>数据类型</label>
              <ScSelect v-model="dialog.modbusDataType" class="w100" :options="[
                { value: 'u16', label: 'u16' }, { value: 'i16', label: 'i16' },
                { value: 'u32', label: 'u32' }, { value: 'i32', label: 'i32' },
                { value: 'f32', label: 'f32' },
              ]" />
            </div>
            <div v-if="isModbusStation">
              <label>字节序</label>
              <ScSelect v-model="dialog.modbusByteOrder" class="w100" :options="[
                { value: 'big', label: 'big(高字在前)' },
                { value: 'little', label: 'little(低字在前)' },
                { value: 'word_swap', label: 'word_swap(字交换)' },
              ]" />
            </div>
            <div><label title="纯显示标签,不影响数值与存库">单位</label><input v-model="dialog.unit" class="inp w100" /></div>
            <div><label title="工程值 = 原始值 × 比例 + 偏移。存库(SOE/时序)存的是工程值,留空=原样入库">比例 Scale</label><input v-model="dialog.scale" class="inp w100" type="number" step="any" /></div>
            <div><label title="工程值 = 原始值 × 比例 + 偏移。存库(SOE/时序)存的是工程值,留空=原样入库">偏移 Offset</label><input v-model="dialog.offset" class="inp w100" type="number" step="any" /></div>
            <div><label title="仅 YX 单点生效: 0↔1 取反。设备位语义与现场相反时选「是」,结果同样入库">取反(遥信)</label><ScSelect v-model="dialog.invert" class="w100" :options="[{ value: true, label: '是' }, { value: false, label: '否' }]" /></div>
          </div>
        </template>
      </div>
      <div class="m-foot">
        <button class="btn" @click="dialog = null">取消</button>
        <button class="btn ok" @click="submitDialog">确定</button>
        <span v-if="dialog.err" class="dim small err">{{ dialog.err }}</span>
      </div>
    </div>
  </div>
</div>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref } from 'vue'
import { api, CATEGORY_LABEL, LINK_STATE_COLOR, LINK_STATE_LABEL, ROLE_LABEL, type LinkConfig, type PointConfig, type StationParams, type TreeNode } from '../../api/scada'
import { useScada } from '../../composables/useScada'
import { showToast } from '../../composables/useToast'
import GroupTreeItem from './GroupTreeItem.vue'
import ScSelect from './ScSelect.vue'

const { statusMap, refresh, tree, stationPath } = useScada()

/** 组织路径上下文(如 华北区域 / 风陵渡电厂)。 */
const selPath = computed(() => (selectedStationId.value ? stationPath(selectedStationId.value, '') : ''))

const selectedStationId = ref('')
const links = ref<LinkConfig[]>([])
/** 当前子站是否含 Modbus 链路(控制点表弹窗显示 Modbus 字段)。 */
const isModbusStation = computed(() => links.value.some((l) => l.protocol?.startsWith('modbus')))
const points = ref<PointConfig[]>([])
const params = ref<StationParams | null>(null)
const showBulk = ref(false)
const bulkText = ref('')
const bulkMsg = ref('')
const replaceMode = ref(false)
const paramsMsg = ref('')
const linkStates = reactive<Record<string, string>>({})

// P1-26: 万级点表虚拟滚动(与 DataTable 同款 spacer 方案): 固定行高 + 可视区切片。
const PTS_ROW_HEIGHT = 30
const PTS_OVERSCAN = 10
const ptsScrollEl = ref<HTMLDivElement | null>(null)
const ptsScrollTop = ref(0)
const ptsScrollHeight = ref(400)
const ptsTotalHeight = computed(() => points.value.length * PTS_ROW_HEIGHT)
const ptsVisibleStart = computed(() => Math.max(0, Math.floor(ptsScrollTop.value / PTS_ROW_HEIGHT) - PTS_OVERSCAN))
const ptsVisibleEnd = computed(() => {
  const count = Math.ceil(ptsScrollHeight.value / PTS_ROW_HEIGHT) + PTS_OVERSCAN * 2
  return Math.min(points.value.length, ptsVisibleStart.value + count)
})
const visiblePoints = computed(() => points.value.slice(ptsVisibleStart.value, ptsVisibleEnd.value))
const ptsOffsetY = computed(() => ptsVisibleStart.value * PTS_ROW_HEIGHT)
function onPtsScroll(e: Event) {
  const el = e.target as HTMLElement
  ptsScrollTop.value = el.scrollTop
  ptsScrollHeight.value = el.clientHeight
}

const currentStation = computed(() => {
  for (const g of tree.value) {
    const found = findStation(g, selectedStationId.value)
    if (found) return found
  }
  return null
})

function findStation(g: TreeNode, id: string): any {
  const direct = g.stations.find((s) => s.stationId === id)
  if (direct) return direct
  for (const c of g.children) {
    const r = findStation(c, id)
    if (r) return r
  }
  return null
}

async function reloadTree() {
  tree.value = await api.getTree()
}

function linkState(linkId: string) {
  const st = statusMap[selectedStationId.value]
  return st?.links.find((l) => l.linkId === linkId)?.state ?? ''
}

// 弹窗
interface Dialog {
  kind: 'group' | 'station' | 'link' | 'point'
  title: string
  id?: number
  parentId?: number | null
  err?: string
  [k: string]: any
}
const dialog = ref<Dialog | null>(null)

async function selectStation(id: string) {
  selectedStationId.value = id
  showBulk.value = false
  bulkMsg.value = ''
  paramsMsg.value = ''
  try {
    links.value = await api.getLinks(id)
    points.value = await api.getPoints(id)
    params.value = await api.getParams(id)
  } catch (e) {
    console.warn(e)
  }
  // P1-26: 切站重置虚拟滚动位置,防残留 scrollTop 让新站表格空白。
  ptsScrollTop.value = 0
  nextTick(() => { if (ptsScrollEl.value) ptsScrollEl.value.scrollTop = 0 })
}

async function addRootGroup() {
  dialog.value = { kind: 'group', title: '新建单位', name: '' }
}
function addGroupUnder(g: TreeNode) {
  dialog.value = { kind: 'group', title: `在「${g.name}」下新建单位`, name: '', parentId: g.id }
}
async function renameGroup(g: TreeNode) {
  const name = prompt('单位名称', g.name)
  if (!name) return
  await api.renameGroup(g.id, name)
  await reloadTree()
}
async function delGroup(g: TreeNode) {
  if (!confirm(`删除单位「${g.name}」?其子站将一并删除。`)) return
  await api.deleteGroup(g.id)
  await reloadTree()
}
function addStationUnder(g: TreeNode) {
  dialog.value = { kind: 'station', title: `在「${g.name}」下新建子站`, stationId: '', name: '', parentId: g.id }
}

async function toggleStation(start: boolean) {
  const st = currentStation.value
  if (!st) return
  if (!start && !window.confirm(`确认停止子站 ${st.name || st.stationId}?\n\n停止后该子站采集中断。`)) return
  try {
    if (start) await api.startStation(st.id)
    else await api.stopStation(st.id)
    showToast(`子站 ${st.name || st.stationId} 已${start ? '启动' : '停止'}`, 'ok')
    await reloadTree()
    void refresh()
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}
async function deleteStation() {
  const st = currentStation.value
  if (!st) return
  if (!confirm(`删除子站「${st.name || st.stationId}」及其链路/测点/参数?`)) return
  try {
    await api.deleteStation(st.id)
    showToast(`子站 ${st.name || st.stationId} 已删除`, 'ok')
    selectedStationId.value = ''
    await reloadTree()
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}

// 链路编辑
function openLinkEdit(l?: LinkConfig) {
  dialog.value = l
    ? {
        kind: 'link', title: `编辑链路 ${l.linkId}`, id: l.id,
        linkId: l.linkId, name: l.name, ip: l.ip, port: l.port, commonAddr: l.commonAddr,
        role: l.role, priority: l.priority, enabled: l.enabled,
        useTls: l.useTls, caFile: l.caFile, certFile: l.certFile, keyFile: l.keyFile,
        acceptInvalidCerts: l.acceptInvalidCerts, acceptInvalidHostnames: l.acceptInvalidHostnames, tlsVersion: l.tlsVersion,
        protocol: l.protocol || 'iec104',
        modbusSlaveId: l.modbusSlaveId ?? 1, modbusBaud: l.modbusBaud ?? 9600,
        modbusDataBits: l.modbusDataBits ?? 8, modbusStopBits: l.modbusStopBits ?? 1,
        modbusParity: l.modbusParity || 'none',
      }
    : {
        kind: 'link', title: '新建链路',
        linkId: '', name: '', ip: '127.0.0.1', port: 2404, commonAddr: 1,
        role: 'primary', priority: 100, enabled: true,
        useTls: false, caFile: '', certFile: '', keyFile: '', acceptInvalidCerts: false, acceptInvalidHostnames: false, tlsVersion: 'auto',
        protocol: 'iec104',
        modbusSlaveId: 1, modbusBaud: 9600, modbusDataBits: 8, modbusStopBits: 1, modbusParity: 'none',
      }
}
async function deleteLink(l: LinkConfig) {
  if (!confirm(`删除链路 ${l.linkId}?`)) return
  try {
    await api.deleteLink(l.id)
    showToast(`链路 ${l.linkId} 已删除`, 'ok')
    await selectStation(selectedStationId.value)
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}

// 测点编辑
function openPointEdit(p?: PointConfig) {
  dialog.value = p
    ? {
        kind: 'point', title: `编辑测点 ${p.pointId}`, id: p.id,
        pointId: p.pointId, targetName: p.targetName, category: p.category,
        asduTypeId: p.asduTypeId, unit: p.unit, scale: p.scale, offset: p.offset, invert: p.invert,
        modbusArea: p.modbusArea || 'holding_reg', modbusDataType: p.modbusDataType || 'u16',
        modbusByteOrder: p.modbusByteOrder || 'big',
      }
    : {
        kind: 'point', title: '新建测点',
        pointId: 0, targetName: '', category: 'YC', asduTypeId: 13, unit: '',
        scale: null, offset: null, invert: false,
        modbusArea: 'holding_reg', modbusDataType: 'u16', modbusByteOrder: 'big',
      }
}
async function deletePoint(p: PointConfig) {
  if (!confirm(`删除测点 ${p.pointId}?`)) return
  try {
    await api.deletePoint(p.id)
    showToast(`测点 ${p.pointId} 已删除`, 'ok')
    await selectStation(selectedStationId.value)
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}

async function doBulkImport() {
  const lines = bulkText.value.split('\n').map((x) => x.trim()).filter(Boolean)
  const args = []
  for (const line of lines) {
    const [pid, name, cat = 'YC', type = '0', scale, offset] = line.split(',').map((x) => x.trim())
    const p = Number(pid)
    if (!Number.isFinite(p)) continue
    args.push({
      stationId: selectedStationId.value,
      pointId: p,
      targetName: name || `测点${p}`,
      category: ['YX', 'YC', 'SOE', 'KWH'].includes(cat) ? cat : 'YC',
      asduTypeId: Number(type) || 0,
      unit: '',
      scale: scale ? Number(scale) : null,
      offset: offset ? Number(offset) : null,
      invert: false,
      rangeLo: null,
      rangeHi: null,
    })
  }
  if (args.length === 0) {
    bulkMsg.value = '无可导入行'
    return
  }
  // P1-25: 覆盖导入二次确认 —— 显示将删除的现有测点数,取消则不执行,
  // 防「勾上 replaceMode 即先清后导」的误操作。
  if (replaceMode.value && !window.confirm(
    `覆盖导入将先清空当前子站全部测点(现有 ${points.value.length} 个)再导入 ${args.length} 条。\n\n此操作不可撤销,确定继续?`,
  )) {
    return
  }
  try {
    // 统一走 CSV 导入接口: 覆盖模式 = 服务端单事务先清后导,避免「先删后导」半途失败。
    const csv = [
      'pointId,targetName,category,asduTypeId,unit,scale,offset,invert',
      ...args.map((a) =>
        `${a.pointId},${a.targetName},${a.category},${a.asduTypeId},${a.unit},${a.scale ?? ''},${a.offset ?? ''},${a.invert}`,
      ),
    ].join('\n')
    const [added, skipped] = await api.importPointsCsv(selectedStationId.value, csv, replaceMode.value)
    bulkMsg.value = `${replaceMode.value ? '覆盖' : ''}导入完成: 新增 ${added} 条,跳过(重复/坏行) ${skipped} 条`
    showToast(bulkMsg.value, 'ok')
    bulkText.value = ''
    await selectStation(selectedStationId.value)
  } catch (e: any) {
    bulkMsg.value = String(e)
    showToast(String(e), 'err')
  }
}

const csvFileInput = ref<HTMLInputElement | null>(null)

/// P1-25: 统计 CSV 有效数据行(与后端一致: 跳过空行/# 注释/表头),供覆盖导入确认。
function countCsvRows(text: string): number {
  let n = 0
  for (const line of text.split('\n')) {
    const t = line.trim()
    if (!t || t.startsWith('#')) continue
    if (t === 'pointId' || t.startsWith('pointId,')) continue
    n += 1
  }
  return n
}

async function clearPoints() {
  if (!selectedStationId.value) return
  if (!window.confirm(`确认清空子站 ${selectedStationId.value} 的全部测点?此操作不可撤销。`)) return
  try {
    const n = await api.deletePoints(selectedStationId.value)
    bulkMsg.value = `已清空 ${n} 个测点`
    showToast(bulkMsg.value, 'ok')
    await selectStation(selectedStationId.value)
  } catch (e: any) {
    bulkMsg.value = String(e)
    showToast(String(e), 'err')
  }
}

async function exportCsv() {
  try {
    const csv = await api.exportPointsCsv(selectedStationId.value)
    const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `points-${selectedStationId.value}.csv`
    a.click()
    URL.revokeObjectURL(url)
    showToast('已导出点表 CSV', 'ok')
  } catch (e: any) {
    showToast(String(e), 'err')
  }
}

async function downloadTemplate() {
  const csv = await api.getPointsCsvTemplate()
  const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = 'points-template.csv'
  a.click()
  URL.revokeObjectURL(url)
}

async function importCsv(ev: Event) {
  const file = (ev.target as HTMLInputElement).files?.[0]
  if (!file) return
  const text = await file.text()
  // P1-25: 覆盖导入二次确认 + 0 行拒绝覆盖(CSV 有误 0 条时绝不能先清空点表)。
  if (replaceMode.value) {
    const valid = countCsvRows(text)
    if (valid === 0) {
      bulkMsg.value = 'CSV 无有效数据行,已取消覆盖导入'
      showToast(bulkMsg.value, 'err')
      return
    }
    if (!window.confirm(
      `覆盖导入将先清空当前子站全部测点(现有 ${points.value.length} 个)再导入 ${valid} 条。\n\n此操作不可撤销,确定继续?`,
    )) {
      return
    }
  }
  try {
    const [added, skipped] = await api.importPointsCsv(selectedStationId.value, text, replaceMode.value)
    bulkMsg.value = `CSV${replaceMode.value ? '覆盖' : ''}导入完成: 新增 ${added} 条,跳过(重复/坏行) ${skipped} 条`
    showToast(bulkMsg.value, 'ok')
    await selectStation(selectedStationId.value)
  } catch (e: any) {
    bulkMsg.value = String(e)
    showToast(String(e), 'err')
  } finally {
    if (csvFileInput.value) csvFileInput.value.value = ''
  }
}

async function saveParams() {
  if (!params.value) return
  try {
    await api.saveParams(params.value)
    paramsMsg.value = '已保存,链路将自动重连生效'
    showToast(paramsMsg.value, 'ok')
  } catch (e: any) {
    paramsMsg.value = String(e)
    showToast(String(e), 'err')
  }
}

const paramFields = [
  { key: 'asduAddrLen', label: 'ASDU 地址长度', doc: '公共地址(ASDU 地址)字节数: 1 或 2。默认 2,与绝大多数 RTU 一致;部分老设备用 1 字节。', min: 1, max: 2 },
  { key: 'cotLen', label: '传送原因长度', doc: '传送原因字节数: 1 或 2。2 字节时原因后附 1 字节源发地址(OA)。默认 2。', min: 1, max: 2 },
  { key: 'ioaLen', label: 'IOA 长度', doc: '信息体地址字节数: 1/2/3。默认 3(可寻址 1600 万点);测点少的老设备常用 2。', min: 1, max: 3 },
  { key: 't0', label: 't0 (s)', doc: '连接建立超时: TCP 连接与重连间隔。默认 30 秒。', min: 1, max: 600 },
  { key: 't1', label: 't1 (s)', doc: '发送或测试帧确认超时。超时未收到确认即断开链路。默认 15 秒。', min: 1, max: 255 },
  { key: 't2', label: 't2 (s)', doc: '收到 I 帧后发送 S 帧确认的超时。须满足 t2 < t1。默认 10 秒。', min: 1, max: 255 },
  { key: 't3', label: 't3 (s)', doc: '链路空闲超过 t3 发送测试帧(TESTFR ACT)。须满足 t1 < t3。默认 20 秒。', min: 1, max: 255 },
  { key: 'k', label: 'k', doc: '最大未确认发送帧数(发送窗口)。默认 12。', min: 1, max: 32767 },
  { key: 'w', label: 'w', doc: '收到 w 帧后强制回 S 帧确认。建议 w ≤ ⌊2k/3⌋。默认 8。', min: 1, max: 32767 },
  { key: 'giIoa', label: '总召 IOA', doc: '1 = 标准总召帧(携带 IOA=0,i.e. 默认);0 = 省略 IOA(仅个别非标方言,标准从站会拒绝)。', min: 0, max: 1 },
  { key: 'startdtCompat', label: 'STARTDT 兼容', doc: '0 = 标准:发 STARTDT 后等待 CON(最长 t1);1 = 兼容不响应 STARTDT 的非标 RTU(跳过等待,仍发 STARTDT)。默认 0。', min: 0, max: 1 },
  { key: 'giInterval', label: '总召周期 (s)', doc: '对活跃链路周期发送总召。0 = 不周期总召。', min: 0, max: 86400 },
  { key: 'counterInterval', label: '电度召唤周期 (s)', doc: '对活跃链路周期召唤电度。0 = 不周期召唤。', min: 0, max: 86400 },
  { key: 'clockSyncInterval', label: '对时周期 (s)', doc: '对活跃链路周期发送时钟同步。0 = 不周期对时。', min: 0, max: 86400 },
]

async function submitDialog() {
  const d = dialog.value
  if (!d) return
  d.err = ''
  try {
    if (d.kind === 'group') {
      await api.createGroup(d.name || '未命名', d.parentId ?? null)
    } else if (d.kind === 'station') {
      await api.createStation(d.parentId!, d.stationId.trim(), d.name)
    } else if (d.kind === 'link') {
      const args = {
        stationId: selectedStationId.value,
        linkId: d.linkId.trim(), name: d.name, ip: d.ip, port: d.port,
        commonAddr: d.commonAddr, role: d.role, priority: d.priority, enabled: d.enabled,
        useTls: d.useTls, caFile: d.caFile, certFile: d.certFile, keyFile: d.keyFile,
        acceptInvalidCerts: d.acceptInvalidCerts, acceptInvalidHostnames: d.acceptInvalidHostnames, tlsVersion: d.tlsVersion,
        protocol: d.protocol || 'iec104',
        modbusSlaveId: d.modbusSlaveId ?? 1, modbusBaud: d.modbusBaud ?? 9600,
        modbusDataBits: d.modbusDataBits ?? 8, modbusStopBits: d.modbusStopBits ?? 1,
        modbusParity: d.modbusParity || 'none',
      }
      if (d.id) await api.updateLink(args, d.id)
      else await api.createLink(args)
      await selectStation(selectedStationId.value)
    } else if (d.kind === 'point') {
      const args = {
        stationId: selectedStationId.value,
        pointId: d.pointId, targetName: d.targetName, category: d.category,
        asduTypeId: d.asduTypeId, unit: d.unit, scale: d.scale, offset: d.offset, invert: d.invert,
        rangeLo: null, rangeHi: null,
        modbusArea: d.modbusArea || '', modbusDataType: d.modbusDataType || '',
        modbusByteOrder: d.modbusByteOrder || 'big',
      }
      if (d.id) await api.updatePoint(args, d.id)
      else await api.createPoint(args)
      await selectStation(selectedStationId.value)
    }
    dialog.value = null
    await reloadTree()
    void refresh()
    showToast(`${d.title}成功`, 'ok')
  } catch (e: any) {
    d.err = String(e)
    showToast(String(e), 'err')
  }
}

onMounted(async () => {
  await reloadTree()
  // 收集链路状态快照
  for (const st of Object.values(statusMap)) {
    for (const l of st.links) linkStates[l.linkId] = l.state
  }
})
</script>

<style scoped>
.config { display: flex; height: 100%; }
.left { width: 264px; border-right: 1px solid var(--sc-line); background: var(--sc-bg-1); overflow-y: auto; flex-shrink: 0; display: flex; flex-direction: column; }
.left-head { display: flex; justify-content: space-between; align-items: center; padding: 12px 14px; font-size: 12px; font-weight: 600; color: var(--sc-text-2); border-bottom: 1px solid var(--sc-line); }
.tree { padding: 6px 8px 16px; }
.right { flex: 1; padding: 18px 22px; overflow: auto; min-width: 0; }
.head { display: flex; align-items: center; gap: 10px; margin-bottom: 14px; }
.title { font-size: 17px; font-weight: 700; color: var(--sc-text-1); }
.ctx-path { font-size: 11px; color: var(--sc-text-4); margin-left: 6px; }
.section { background: var(--sc-bg-2); border: 1px solid var(--sc-line); border-radius: var(--sc-radius); padding: 14px; margin-bottom: 14px; }
.sec-head { display: flex; align-items: center; gap: 10px; font-size: 13px; font-weight: 600; color: var(--sc-text-1); margin-bottom: 10px; }
.sec-head::before { content: ''; width: 3px; height: 14px; border-radius: 2px; background: linear-gradient(180deg, var(--sc-accent), var(--sc-accent-soft)); }
.tbl { width: 100%; border-collapse: collapse; }
.tbl th { text-align: left; font-size: 11px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.05em; color: var(--sc-text-3); padding: 6px 8px; border-bottom: 1px solid var(--sc-border); }
.tbl td { font-size: 12px; color: var(--sc-text-1); padding: 6px 8px; border-bottom: 1px solid var(--sc-line); }
.tbl tbody tr:hover td { background: var(--sc-bg-4); }
/* P1-26: 万级点表虚拟滚动容器 —— 表头吸顶,表体按行高撑高 + translateY。 */
.pts-scroll { max-height: 56vh; overflow: auto; border: 1px solid var(--sc-line); border-radius: var(--sc-radius-sm); }
.pts-head th { position: sticky; top: 0; background: var(--sc-bg-2); z-index: 1; }
.pts-empty { padding: 24px; text-align: center; color: var(--sc-text-4); }
.dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; margin-right: 6px; }
.params-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(250px, 1fr)); gap: 12px; }
.p-item { display: flex; flex-direction: column; gap: 3px; background: var(--sc-bg-3); border: 1px solid var(--sc-line); border-radius: var(--sc-radius-sm); padding: 10px 12px; }
.p-label { font-size: 12px; color: var(--sc-text-2); cursor: help; font-weight: 600; }
.p-doc { line-height: 1.5; }
.bulk-box { border: 1px dashed var(--sc-border); border-radius: var(--sc-radius-sm); padding: 12px; margin-bottom: 12px; }
.ta { width: 100%; background: var(--sc-bg-0); color: var(--sc-text-1); border: 1px solid var(--sc-border); border-radius: var(--sc-radius-sm); font-family: var(--sc-mono); font-size: 12px; padding: 8px; margin: 8px 0; line-height: 1.5; }
label { display: block; font-size: 12px; color: var(--sc-text-2); margin: 10px 0 4px; }
.chk { display: flex; align-items: center; gap: 6px; margin-top: 10px; }
.f2 { display: grid; grid-template-columns: 1fr 1fr; gap: 0 16px; }
.inp, .sel { background: var(--sc-bg-2); color: var(--sc-text-1); border: 1px solid var(--sc-border); border-radius: var(--sc-radius-sm); padding: 6px 9px; font-size: 12px; font-family: var(--sc-font); }
.sel option { background: var(--sc-bg-2); color: var(--sc-text-1); }
.inp:focus, .sel:focus { outline: none; border-color: var(--sc-accent-line); box-shadow: 0 0 0 2px var(--sc-accent-soft); }
.w100 { width: 100%; box-sizing: border-box; }
.btn { background: var(--sc-bg-3); border: 1px solid var(--sc-border); color: var(--sc-text-1); border-radius: var(--sc-radius-sm); padding: 5px 14px; font-size: 12px; font-family: var(--sc-font); cursor: pointer; transition: background 0.15s; }
.btn:hover { background: var(--sc-bg-4); }
.btn.mini { padding: 1px 9px; font-size: 11px; }
.btn.ok { background: var(--sc-ok-soft); border-color: rgba(52, 211, 153, 0.4); color: var(--sc-ok); }
.btn.warn { background: var(--sc-warn-soft); border-color: rgba(245, 182, 64, 0.4); color: var(--sc-warn); }
.btn.danger { background: var(--sc-err-soft); border-color: rgba(255, 107, 107, 0.4); color: var(--sc-err); }
.dim { color: var(--sc-text-3); }
.small { font-size: 11px; }
.mono { font-family: var(--sc-mono); }
.empty { padding: 40px; text-align: center; color: var(--sc-text-4); }
.modal-mask { position: fixed; inset: 0; background: rgba(4, 7, 13, 0.7); backdrop-filter: blur(2px); display: flex; align-items: center; justify-content: center; z-index: 100; }
.modal { width: 540px; max-height: 82vh; overflow: auto; background: var(--sc-bg-2); border: 1px solid var(--sc-border-strong); border-radius: var(--sc-radius); box-shadow: var(--sc-shadow); }
.m-head { padding: 14px 18px; font-size: 14px; font-weight: 700; color: var(--sc-text-1); border-bottom: 1px solid var(--sc-line); }
.m-body { padding: 12px 18px; }
.m-foot { display: flex; gap: 10px; align-items: center; padding: 14px 18px; border-top: 1px solid var(--sc-line); }
.err { color: var(--sc-err); }
</style>
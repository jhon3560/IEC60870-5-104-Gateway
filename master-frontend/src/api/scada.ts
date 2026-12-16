// SCADA API —— 通过网关守护进程(scada-gatewayd)的 REST + WebSocket。
// 前端不再依赖 Tauri IPC: 主站运行与展示界面完全分离。

const DAEMON_URL_KEY = 'scada-daemon-url'
const DAEMON_TOKEN_KEY = 'scada-daemon-token'
const SESSION_TOKEN_KEY = 'scada-session-token'

// 登录鉴权: 浏览器同源走 Cookie 会话;桌面壳(Tauri)跨源不携带 SameSite=Lax
// Cookie,登录后改用 Bearer 会话票据(sessionToken)。401 时上层弹登录界面。

/** API 错误: status 0=网络不可达, 401=未授权, 其余为业务/HTTP 错误。 */
export class ApiError extends Error {
  status: number
  constructor(msg: string, status: number) {
    super(msg)
    this.status = status
  }
}

export function daemonBaseUrl(): string {
  return localStorage.getItem(DAEMON_URL_KEY) || 'http://127.0.0.1:9090'
}

export function daemonToken(): string {
  return localStorage.getItem(DAEMON_TOKEN_KEY) || ''
}

/** 登录会话票据(桌面壳跨源通道;短效,登出即失效)。 */
export function sessionToken(): string {
  return localStorage.getItem(SESSION_TOKEN_KEY) || ''
}

export function setSessionToken(t: string) {
  if (t) localStorage.setItem(SESSION_TOKEN_KEY, t)
  else localStorage.removeItem(SESSION_TOKEN_KEY)
}

export function setDaemon(url: string, token: string) {
  localStorage.setItem(DAEMON_URL_KEY, url)
  localStorage.setItem(DAEMON_TOKEN_KEY, token)
  // P1-22: 地址/令牌变更后取消挂起的旧重连,重计数归零。
  if (wsRetryTimer) { clearTimeout(wsRetryTimer); wsRetryTimer = undefined }
  wsRetry = 0
  wsEverOpened = false
  if (ws) { ws.close(); ws = null }
}

async function fetchWithToken<T>(method: string, path: string, body: unknown, tok: string): Promise<T> {
  const url = `${daemonBaseUrl()}${path}`
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  if (tok) headers['Authorization'] = `Bearer ${tok}`
  let res: Response
  try {
    res = await fetch(url, {
      method,
      headers,
      credentials: 'include', // 浏览器同源走 Cookie;桌面壳靠 Bearer 会话票据
      body: body !== undefined ? JSON.stringify(body) : undefined,
    })
  } catch (e) {
    throw new ApiError(`无法连接网关守护进程 (${daemonBaseUrl()})`, 0)
  }
  if (!res.ok) {
    let msg = `HTTP ${res.status}`
    try {
      const j = await res.json()
      if (j?.error) msg = j.error
    } catch { /* ignore */ }
    throw new ApiError(msg, res.status)
  }
  return (await res.json()) as T
}

/** 凭据候选: 会话票据优先(登录态);本机残留的过期机器令牌不会压过有效会话。
 *  401 时自动降级尝试下一候选;无任何令牌时走 Cookie 通道(浏览器同源登录)。
 *  注意: 候选为空时绝不能直接抛错——登录请求本身也是匿名发出的! */
export async function httpRaw<T>(method: string, path: string, body?: unknown): Promise<T> {
  const candidates = Array.from(new Set([sessionToken(), daemonToken()].filter(Boolean)))
  if (candidates.length === 0) {
    return await fetchWithToken<T>(method, path, body, '')
  }
  let last401: ApiError | null = null
  for (const tok of candidates) {
    try {
      return await fetchWithToken<T>(method, path, body, tok)
    } catch (e) {
      if (e instanceof ApiError && e.status === 401 && candidates.length > 1) {
        last401 = e
        continue
      }
      throw e
    }
  }
  throw last401 ?? new ApiError('未认证', 401)
}

const http = httpRaw

function qs(params: Record<string, string | number | null | undefined>): string {
  const parts = Object.entries(params)
    .filter(([, v]) => v !== null && v !== undefined && v !== '')
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`)
  return parts.length > 0 ? `?${parts.join('&')}` : ''
}

// ---------- WebSocket 事件流 ----------
let ws: WebSocket | null = null
let wsRetry = 0
/** P1-22: 保存重连定时器句柄,disconnectEvents/setDaemon 可取消(登出不再风暴)。 */
let wsRetryTimer: ReturnType<typeof setTimeout> | undefined
/** P1-22: 本次连接周期是否成功 open 过(未 open 即关闭 = 握手失败,如 401)。 */
let wsEverOpened = false
const wsListeners = new Set<(ev: ScadaEvent) => void>()

function ensureWs() {
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return
  const tok = sessionToken() || daemonToken()
  const tokQs = tok ? `?token=${encodeURIComponent(tok)}` : ''
  const url = `${daemonBaseUrl().replace(/^http/, 'ws')}/api/ws${tokQs}`
  wsEverOpened = false
  try {
    ws = new WebSocket(url)
  } catch {
    ws = null
    scheduleWsRetry()
    return
  }
  ws.onopen = () => { wsRetry = 0; wsEverOpened = true }
  ws.onmessage = (e) => {
    try {
      const ev = JSON.parse(e.data) as ScadaEvent
      for (const l of wsListeners) l(ev)
    } catch { /* ignore */ }
  }
  ws.onclose = (e) => {
    ws = null
    // P1-22: 1008 = 服务端策略拒绝(会话失效等);从未 open 过即关闭 = 握手失败
    // (如 401 鉴权拒绝),且当前无任何令牌 → 重连必然再次失败,停止退避,避免
    // 无限重连风暴。登出路径由 disconnectEvents 直接清理定时器兜底。
    const noToken = !sessionToken() && !daemonToken()
    if (e.code === 1008 || (e.code === 1006 && !wsEverOpened && noToken)) {
      wsRetry = 0
      return
    }
    scheduleWsRetry()
  }
  ws.onerror = () => { /* onclose 跟随 */ }
}

function scheduleWsRetry() {
  wsRetry += 1
  const base = Math.min(1000 * 2 ** (wsRetry - 1), 15000)
  // ±30% 抖动: 多标签页/多客户端同时掉线时错峰重连,避免同时轰击网关。
  const delay = Math.round(base * (0.7 + Math.random() * 0.6))
  wsRetryTimer = setTimeout(ensureWs, delay)
}

/** 认证/地址变更后强制重连 WS。 */
export function reconnectEvents() {
  if (wsRetryTimer) { clearTimeout(wsRetryTimer); wsRetryTimer = undefined }
  wsRetry = 0
  wsEverOpened = false
  if (ws) { ws.close(); ws = null }
  ensureWs()
}

/** 登出: 断开 WS 并清空订阅,同时取消挂起的重连定时器(P1-22)。 */
export function disconnectEvents() {
  if (wsRetryTimer) { clearTimeout(wsRetryTimer); wsRetryTimer = undefined }
  wsRetry = 0
  wsEverOpened = false
  if (ws) { ws.close(); ws = null }
  wsListeners.clear()
}

/** 订阅运行时事件(WS 推送)。返回反注册函数。 */
export function onScadaEvent(handler: (ev: ScadaEvent) => void): () => void {
  wsListeners.add(handler)
  ensureWs()
  return () => wsListeners.delete(handler)
}

export interface TreeStation {
  id: number
  stationId: string
  name: string
  enabled: boolean
}

export interface TreeNode {
  id: number
  name: string
  children: TreeNode[]
  stations: TreeStation[]
}

export interface LinkConfig {
  id: number
  stationId: string
  linkId: string
  name: string
  ip: string
  port: number
  commonAddr: number
  role: string
  priority: number
  enabled: boolean
  useTls: boolean
  caFile: string
  certFile: string
  keyFile: string
  acceptInvalidCerts: boolean
  acceptInvalidHostnames: boolean
  tlsVersion: string
  /** 链路协议(iec104 | iec102 | modbus_tcp | modbus_udp | modbus_rtu | opcua)。 */
  protocol: string
  /** Modbus 从站号(unit id)。 */
  modbusSlaveId: number
  /** Modbus RTU 串口波特率。 */
  modbusBaud: number
  /** Modbus RTU 数据位(5..8)。 */
  modbusDataBits: number
  /** Modbus RTU 停止位(1/2)。 */
  modbusStopBits: number
  /** Modbus RTU 校验(none/odd/even)。 */
  modbusParity: string
}

export interface LinkArgs {
  stationId: string
  linkId: string
  name: string
  ip: string
  port: number
  commonAddr: number
  role: string
  priority: number
  enabled: boolean
  useTls: boolean
  caFile: string
  certFile: string
  keyFile: string
  acceptInvalidCerts: boolean
  acceptInvalidHostnames: boolean
  tlsVersion: string
  /** 链路协议(默认 iec104)。 */
  protocol?: string
  modbusSlaveId?: number
  modbusBaud?: number
  modbusDataBits?: number
  modbusStopBits?: number
  modbusParity?: string
}

export interface PointConfig {
  id: number
  stationId: string
  pointId: number
  targetName: string
  category: string
  asduTypeId: number
  unit: string
  scale: number | null
  offset: number | null
  invert: boolean
  rangeLo: number | null
  rangeHi: number | null
  /** Modbus 区(coil/discrete/input_reg/holding_reg),空=非 Modbus。 */
  modbusArea?: string
  /** Modbus 数据类型(u16/i16/u32/i32/f32 等),空=非 Modbus。 */
  modbusDataType?: string
  /** Modbus 字节序(big/little/word_swap),默认 big。 */
  modbusByteOrder?: string
}

export interface PointArgs {
  stationId: string
  pointId: number
  targetName: string
  category: string
  asduTypeId: number
  unit: string
  scale: number | null
  offset: number | null
  invert: boolean
  rangeLo: number | null
  rangeHi: number | null
  modbusArea?: string
  modbusDataType?: string
  modbusByteOrder?: string
}

export interface StationParams {
  stationId: string
  asduAddrLen: number
  cotLen: number
  ioaLen: number
  t0: number
  t1: number
  t2: number
  t3: number
  k: number
  w: number
  giIoa: number
  startdtCompat?: number
  giInterval: number
  counterInterval: number
  clockSyncInterval: number
}

export interface LinkStats {
  rxPoints: number
  reconnects: number
  lastDataSecsAgo: number | null
}

export interface LinkStatus {
  linkId: string
  name: string
  role: string
  priority: number
  enabled: boolean
  state: string // online | degraded | connecting | failed | stopped
  detail: string
  stats: LinkStats
}

export interface StationStatus {
  stationId: string
  name: string
  enabled: boolean
  activeLink: string | null
  links: LinkStatus[]
  pointCount: number
  configuredPointCount?: number
  ownerNode?: string | null
}

export interface EngineeredPoint {
  pointId: number
  name: string
  category: string
  asduTypeId: number
  value: string
  raw: string
  unit: string
  quality: string
  qualityBad: boolean
  timestamp: string | null
  linkId: string
  /** 链路协议(iec104/iec102/modbus_tcp/modbus_rtu/modbus_udp)。 */
  protocol: string
  // 协议保真度元数据(仅对应类型存在)
  transient?: boolean | null
  counterCarry?: boolean | null
  counterSequence?: number | null
  counterAdjusted?: boolean | null
}

export interface SoeRecord {
  id: number
  stationId: string
  ts: string
  pointId: number
  targetName: string
  /** 信号分类(YX/SOE/KWH/YC),同号段 YX/YC 变位事件据此区分。 */
  category?: string
  oldValue: string
  newValue: string
  quality: string
  sourceLink: string
  /** 链路协议(iec104/iec102/modbus_tcp/modbus_rtu/modbus_udp)。 */
  protocol?: string
}

export interface StationDetail {
  stationId: string
  name: string
  activeLink: string | null
  params: StationParams
  points: EngineeredPoint[]
  soe: SoeRecord[]
  unmatchedIoas?: string[]
}

export interface ClusterConfig {
  enabled: boolean
  mode: string
  nodeId: string
  priority: number
  peers: string[]
  witnessUrl: string | null
  heartbeatIntervalS: number
  failoverTimeoutS: number
  preemptDelayS: number
}

export interface PeerStatus {
  nodeId: string
  url: string
  priority: number
  healthy: boolean
  lastSeenMs: number
  role: string
  eligible: boolean
  ownedStations: string[]
  configRev?: number
  left?: boolean
}


export interface ClusterEvent {
  ts: string
  kind: string
  detail: string
}

export interface ClusterReport {
  enabled: boolean
  mode: string
  nodeId: string
  priority: number
  eligible: boolean
  role: string
  ownedStations: string[]
  peers: PeerStatus[]
  events: ClusterEvent[]
  configRev: number
}

export interface InfluxConfig {
  storageType: string
  enabled: boolean
  url: string
  queryUrl: string | null
  vmCluster: boolean
  syncStorage: boolean
  database: string
  username: string
  password: string
  snapshotIntervalS: number
}

export interface InfluxStats {
  okBatches: number
  okLines: number
  errBatches: number
  droppedLines: number
  lastError: string
  lastOkAt: number | null
}

/** MQTT 北向输出配置(与后端 scada_mqtt::MqttConfig camelCase 对齐)。 */
export interface MqttConfig {
  enabled: boolean
  host: string
  port: number
  username: string
  password: string
  clientId: string
  topicPrefix: string
  keepAliveS: number
}

export interface MqttStats {
  okPublishes: number
  errPublishes: number
  errConnections: number
  dropped: number
  lastError: string
  lastOkAt: number | null
}

export type ScadaEvent =
  | { kind: 'link_state'; stationId: string; linkId: string; state: string; detail: string; stats: LinkStats }
  | { kind: 'active_link'; stationId: string; linkId: string | null }
  | { kind: 'data'; stationId: string; points: EngineeredPoint[] }
  | { kind: 'soe'; stationId: string; record: SoeRecord }
  | { kind: 'status_snapshot'; stations: StationStatus[] }
  | { kind: 'lagged'; skipped: number }
  | { kind: 'cluster_event'; ev: ClusterEvent }

export const api = {
  // 单位
  getTree: () => http<TreeNode[]>('GET', '/api/tree'),
  createGroup: (name: string, parentId?: number | null) => http('POST', '/api/groups', { name, parentId }),
  renameGroup: (id: number, name: string) => http('POST', `/api/groups/${id}/rename`, { name, parentId: null }),
  moveGroup: (id: number, parentId: number | null) => http('POST', `/api/groups/${id}/move`, { name: '', parentId }),
  deleteGroup: (id: number) => http('DELETE', `/api/groups/${id}`),
  // 子站
  createStation: (groupId: number, stationId: string, name: string) => http('POST', '/api/stations', { groupId, stationId, name }),
  updateStation: (id: number, name: string, groupId: number) => http('POST', `/api/stations/${id}`, { groupId, stationId: '', name }),
  startStation: (id: number) => http('POST', `/api/stations/${id}/start`),
  stopStation: (id: number) => http('POST', `/api/stations/${id}/stop`),
  setStationEnabled: (stationId: string, enabled: boolean) => http('POST', '/api/stations/enable', { stationId, enabled }),
  deleteStation: (id: number) => http('DELETE', `/api/stations/${id}`),
  // 链路
  getLinks: (stationId: string) => http<LinkConfig[]>(`GET`, `/api/stations/${stationId}/links`),
  createLink: (args: LinkArgs) => http('POST', '/api/links', args),
  updateLink: (args: LinkArgs, id: number) => http('POST', `/api/links/${id}`, args),
  deleteLink: (id: number) => http('DELETE', `/api/links/${id}`),
  startLink: (id: number) => http('POST', `/api/links/${id}/start`),
  stopLink: (id: number) => http('POST', `/api/links/${id}/stop`),
  // 测点
  getPoints: (stationId: string) => http<PointConfig[]>('GET', `/api/stations/${stationId}/points`),
  createPoint: (args: PointArgs) => http('POST', '/api/points', args),
  updatePoint: (args: PointArgs, id: number) => http('POST', `/api/points/${id}`, args),
  deletePoint: (id: number) => http('DELETE', `/api/points/${id}`),
  deletePoints: (stationId: string) => http<number>('DELETE', `/api/stations/${stationId}/points`),
  bulkCreatePoints: (args: PointArgs[]) => http<[number, number]>('POST', '/api/points/bulk', args),
  exportPointsCsv: (stationId: string) => http<string>('GET', `/api/stations/${stationId}/points/csv`),
  importPointsCsv: (stationId: string, csv: string, replace = false) =>
    http<[number, number]>('POST', `/api/stations/${stationId}/points/csv${replace ? '?mode=replace' : ''}`, csv),
  getPointsCsvTemplate: () => http<string>('GET', '/api/points/csv/template'),
  // 工具: 服务端离线报文解析(hex 串 → 结构化帧)。
  parseFrame: (hex: string) => http<any>('POST', '/api/tools/parse-frame', { hex }),
  // 参数
  getParams: (stationId: string) => http<StationParams>('GET', `/api/stations/${stationId}/params`),
  saveParams: (p: StationParams) => http('POST', '/api/params', p),
  // SOE
  querySoe: (stationId?: string | null, beforeId?: number | null, limit?: number) =>
    http<SoeRecord[]>('GET', `/api/soe${qs({ stationId: stationId ?? null, beforeId: beforeId ?? null, limit: limit ?? null })}`),
  // 运行时
  getAllStatus: () => http<StationStatus[]>('GET', '/api/status'),
  getStationDetail: (stationId: string) => http<StationDetail>('GET', `/api/stations/${stationId}/detail`),
  getLinkStatus: (stationId: string) => http<LinkStatus[]>('GET', `/api/stations/${stationId}/links/status`),
  getLinkLogs: (stationId: string, linkId: string) => http<any[]>('GET', `/api/stations/${stationId}/links/${linkId}/logs`),
  sendGi: (stationId: string) => http('POST', `/api/stations/${stationId}/gi`),
  sendClockSync: (stationId: string) => http('POST', `/api/stations/${stationId}/clock`),
  sendCounterRead: (stationId: string) => http('POST', `/api/stations/${stationId}/counter`),
  sendControl: (args: { stationId: string; kind: string; ioa: number; value: number; select: boolean; qu: number }) =>
    http('POST', '/api/control', args),
  // InfluxDB 1.x
  getInfluxConfig: () => http<InfluxConfig>('GET', '/api/influx/config'),
  getInfluxStats: () => http<InfluxStats>('GET', '/api/influx/stats'),
  saveInfluxConfig: (cfg: InfluxConfig) => http('POST', '/api/influx/config', cfg),
  testInflux: (cfg: InfluxConfig) => http<string>('POST', '/api/influx/test', cfg),
  // MQTT 北向输出
  getMqttConfig: () => http<MqttConfig>('GET', '/api/mqtt/config'),
  getMqttStats: () => http<MqttStats>('GET', '/api/mqtt/stats'),
  saveMqttConfig: (cfg: MqttConfig) => http('POST', '/api/mqtt/config', cfg),
  testMqtt: (cfg: MqttConfig) => http<string>('POST', '/api/mqtt/test', cfg),
  // 集群
  getClusterStatus: () => http<ClusterReport>('GET', '/api/cluster/status'),
  getClusterConfig: () => http<ClusterConfig>('GET', '/api/cluster/config'),
  saveClusterConfig: (cfg: ClusterConfig) => http('POST', '/api/cluster/config', cfg),
  // 趋势曲线
  getTrend: (stationId: string, pointIds: number[], fromMs: number, toMs: number) =>
    http<any[]>('GET', `/api/trend${qs({ stationId, pointIds: pointIds.join(','), fromMs, toMs })}`),
  // 认证
  login: (username: string, password: string) =>
    http<{ username: string; defaultPwd: boolean; requirePwdChange: boolean; sessionToken: string; expiresAt: number }>('POST', '/api/auth/login', { username, password }),
  logout: () => http('POST', '/api/auth/logout'),
  me: () => http<{ username: string; defaultPwd: boolean }>('GET', '/api/auth/me'),
  changePassword: (oldPassword: string, newPassword: string) =>
    http('POST', '/api/auth/change-password', { oldPassword, newPassword }),
}



export const LINK_STATE_LABEL: Record<string, string> = {
  online: '在线',
  degraded: '降级',
  connecting: '连接中',
  failed: '失败',
  stopped: '已停止',
}

export const LINK_STATE_COLOR: Record<string, string> = {
  online: '#2ea043',
  degraded: '#d29922',
  connecting: '#1f6feb',
  failed: '#f85149',
  stopped: '#6e7681',
}

export const ROLE_LABEL: Record<string, string> = {
  primary: '主',
  backup: '备',
  bypass: '旁路',
}

export const CATEGORY_LABEL: Record<string, string> = {
  YX: '遥信',
  YC: '遥测',
  SOE: 'SOE',
  KWH: '电度',
}

/** UTC RFC3339 → 本地时区展示串。withMs=true 时含毫秒。 */
export function fmtLocal(ts: string | null | undefined, withMs = false): string {
  if (!ts) return '—'
  const d = new Date(ts)
  if (isNaN(d.getTime())) return ts
  const p = (n: number) => String(n).padStart(2, '0')
  const base = `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
  return withMs ? `${base}.${String(d.getMilliseconds()).padStart(3, '0')}` : base
}

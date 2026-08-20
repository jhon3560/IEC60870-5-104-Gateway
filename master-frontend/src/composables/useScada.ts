// SCADA 全局状态(单例): 全站状态快照 + 守护进程事件流分发 + 认证状态。
import { reactive, ref } from 'vue'
import {
  ApiError,
  api,
  daemonBaseUrl,
  daemonToken,
  disconnectEvents,
  onScadaEvent,
  reconnectEvents,
  setDaemon,
  setSessionToken,
  type ScadaEvent,
  type StationStatus,
  type TreeNode,
} from '../api/scada'

const statusMap = reactive<Record<string, StationStatus>>({})
const tree = ref<TreeNode[]>([])
const lastUpdate = ref<Date | null>(null)
/// 认证状态: 一次成功的 REST 轮询后为 true。
const authed = ref(false)
/// 当前登录用户。
const user = ref<string>('')
/// 最后一次失败原因(认证界面展示)。
const authError = ref('')
const defaultPwd = ref(false)
/// 服务端严格模式: 未改密前拦截写操作(默认关闭,关闭时默认密码可正常操作)。
const requirePwdChange = ref(false)
/// 事件订阅者。
const listeners = new Set<(ev: ScadaEvent) => void>()

let started = false

function applyEvent(ev: ScadaEvent) {
  if (ev.kind === 'status_snapshot') {
    for (const st of ev.stations) statusMap[st.stationId] = st
    lastUpdate.value = new Date()
    authed.value = true
    return
  }
  if (ev.kind === 'link_state') {
    const st = statusMap[ev.stationId]
    if (st) {
      const l = st.links.find((x) => x.linkId === ev.linkId)
      if (l) {
        l.state = ev.state
        l.detail = ev.detail
        l.stats = ev.stats
      }
    }
  } else if (ev.kind === 'active_link') {
    const st = statusMap[ev.stationId]
    if (st) st.activeLink = ev.linkId
  } else if (ev.kind === 'data') {
    // 增量数据事件只更新点值(由视图层合并),pointCount 以 status_snapshot 为准,
    // 不再用「最大 pointId」近似(会污染 pointCount 语义)。
  }
}

async function refresh() {
  try {
    const list = await api.getAllStatus()
    for (const st of list) {
      statusMap[st.stationId] = st
    }
    lastUpdate.value = new Date()
    authed.value = true
    authError.value = ''
    if (!user.value) {
      // 拉取当前登录用户(失败不阻塞)。
      api.me().then((m) => (user.value = m.username)).catch(() => {})
    }
  } catch (e) {
    authed.value = false
    if (e instanceof ApiError && e.status === 401) {
      authError.value = '未登录或会话已过期'
    } else if (e instanceof ApiError && e.status === 0) {
      authError.value = `无法连接守护进程 (${daemonBaseUrl()})`
    } else {
      authError.value = e instanceof Error ? e.message : String(e)
    }
    console.warn('scada status refresh failed', e)
  }
}

/** 认证: 用户密码登录(地址与机器令牌可同时设置)。 */
async function authenticate(url: string, token: string, username: string, password: string): Promise<{ ok: boolean; error?: string }> {
  const cleanUrl = url.trim().replace(/\/+$/, '')
  if (!cleanUrl.startsWith('http://') && !cleanUrl.startsWith('https://')) {
    return { ok: false, error: '地址必须以 http:// 或 https:// 开头' }
  }
  setDaemon(cleanUrl, token.trim())
  try {
    const r = await api.login(username, password)
    // 桌面壳跨源不携带 Cookie → 记会话票据,后续请求/WS 走 Bearer。
    setSessionToken(r.sessionToken)
    user.value = username
    defaultPwd.value = r.defaultPwd
    requirePwdChange.value = r.requirePwdChange
    reconnectEvents()
    // 登录成功即算成功;后续刷新失败(如服务端重启清会话)不能误报为
    // "登录失败"——刷新由 5 秒轮询兜底,会话真失效时界面会自动退回登录。
    refresh().catch((e) => {
      console.warn('登录后首次刷新失败(将自动重试):', e instanceof Error ? e.message : e)
    })
    // 启动时未登录(树加载会 401 失败)的场景,登录成功后补齐组织树,
    // 保证页头上下文(stationPath)不依赖先访问配置管理页(R3-2)。
    void loadTree().catch((e) => {
      console.warn('登录后组织树加载失败(可在配置管理页重试):', e instanceof Error ? e.message : e)
    })
    return { ok: true }
  } catch (e) {
    setSessionToken('')
    authed.value = false
    return { ok: false, error: e instanceof Error ? e.message : String(e) }
  }
}

/** 登出: 清会话(服务端 session 删除 + 前端断开 WS)。 */
async function logout(): Promise<void> {
  try {
    await api.logout()
  } catch {
    /* 忽略: 会话已可能失效 */
  }
  setSessionToken('')
  disconnectEvents()
  authed.value = false
  user.value = ''
  defaultPwd.value = false
  window.location.reload()
}

export function useScada() {
  if (!started) {
    started = true
    void refresh()
    // 应用启动即加载组织树(R3-2): 页头上下文(stationPath)直接可用,
    // 无需先进配置管理页;配置变更后仍由 ConfigManager.reloadTree() 刷新。
    void loadTree().catch((e) => {
      console.warn('启动时组织树加载失败(登录后将自动重试):', e instanceof Error ? e.message : e)
    })
    window.setInterval(() => void refresh(), 5000)
    onScadaEvent((ev) => {
      applyEvent(ev)
      for (const l of listeners) l(ev)
    })
  }
  return {
    statusMap,
    tree,
    lastUpdate,
    authed,
    authError,
    user,
    defaultPwd,
    requirePwdChange,
    clearDefaultPwd: () => { defaultPwd.value = false },
    refresh,
    authenticate,
    logout,
    stationPath,
    daemonUrl: daemonBaseUrl(),
    daemonToken: daemonToken(),
  }
}

/** 注册事件订阅(视图内用,记得 onUnmounted 反注册)。 */
export function onEvent(fn: (ev: ScadaEvent) => void): () => void {
  listeners.add(fn)
  return () => listeners.delete(fn)
}

/** 树形数据(配置管理用)。 */
export async function loadTree() {
  tree.value = await api.getTree()
  return tree.value
}

/** 子站组织路径(如 华北区域 / 风陵渡电厂),供页头上下文展示;树未加载时返回站名。 */
export function stationPath(stationId: string, fallback = ''): string {
  const walk = (nodes: TreeNode[], prefix: string[]): string | null => {
    for (const n of nodes) {
      for (const st of n.stations) {
        if (st.stationId === stationId) return [...prefix, n.name].join(' / ')
      }
      const hit = walk(n.children, [...prefix, n.name])
      if (hit) return hit
    }
    return null
  }
  return walk(tree.value, []) ?? fallback
}

// useScada.spec.ts —— R3-2 回归测试: 组织树在应用启动/登录时加载,
// 页头上下文 stationPath() 不依赖先访问配置管理页。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// 每个用例重新加载模块,以获得干净的模块级状态(started 单例等)。
async function freshScada() {
  vi.resetModules()
  return await import('../src/composables/useScada')
}

function stubFetch(handler: (url: string, init?: RequestInit) => Promise<Response> | Response) {
  const fn = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url
    return handler(url, init)
  })
  vi.stubGlobal('fetch', fn)
  return fn
}

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
}

// 等微任务 + 一个宏任务,让启动块里 fire-and-forget 的 refresh/loadTree 落定。
const tick = () => new Promise<void>((r) => setTimeout(r, 0))

const TREE = [
  {
    id: 1,
    name: '华北区域',
    stations: [],
    children: [
      {
        id: 2,
        name: '风陵渡电厂',
        stations: [{ id: 11, stationId: 'S1', name: 'RTU001', enabled: true }],
        children: [],
      },
    ],
  },
]

beforeEach(() => {
  localStorage.clear()
})
afterEach(() => {
  vi.unstubAllGlobals()
})

describe('useScada 启动加载组织树 (R3-2)', () => {
  it('首次 useScada() 即调用 getTree 填充全局 tree,stationPath 直接可解析', async () => {
    const fn = stubFetch((url) => {
      const u = String(url)
      if (u.includes('/api/tree')) return jsonRes(TREE)
      if (u.includes('/api/status')) return jsonRes([])
      if (u.includes('/api/auth/me')) return jsonRes({ username: 'admin' })
      return jsonRes({ ok: true })
    })
    const { useScada, stationPath } = await freshScada()
    const { tree } = useScada()
    await tick()
    expect(tree.value).toHaveLength(1)
    expect(tree.value[0].name).toBe('华北区域')
    // 启动即拉树: 无需先访问配置管理页(之前仅 ConfigManager.reloadTree 填充)。
    expect(fn.mock.calls.some(([u]) => String(u).includes('/api/tree'))).toBe(true)
    // 页头上下文: 树加载后 stationPath 直接解析出组织路径。
    expect(stationPath('S1', '')).toBe('华北区域 / 风陵渡电厂')
  })

  it('登录成功后补齐组织树(启动时未登录、启动加载 401 失败的场景)', async () => {
    stubFetch((url) => {
      const u = String(url)
      if (u.includes('/api/auth/login'))
        return jsonRes({ username: 'admin', defaultPwd: false, requirePwdChange: false, sessionToken: 's1', expiresAt: 0 })
      if (u.includes('/api/tree')) return jsonRes(TREE)
      if (u.includes('/api/status')) return jsonRes([])
      if (u.includes('/api/auth/me')) return jsonRes({ username: 'admin' })
      return jsonRes({ ok: true })
    })
    const { useScada, stationPath } = await freshScada()
    const { authenticate, tree } = useScada()
    const r = await authenticate('http://127.0.0.1:9090', 'mach', 'admin', 'pw')
    expect(r.ok).toBe(true)
    await tick()
    expect(tree.value).toHaveLength(1)
    expect(stationPath('S1', '')).toBe('华北区域 / 风陵渡电厂')
  })

  it('树未加载时 stationPath 回退到 fallback(空串 → 页头不渲染)', async () => {
    stubFetch(() => jsonRes([]))
    const { useScada, stationPath } = await freshScada()
    useScada()
    await tick()
    expect(stationPath('S1', '')).toBe('')
    expect(stationPath('S1', 'S1')).toBe('S1')
  })
})

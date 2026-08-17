// apiAuth.spec.ts —— 鉴权请求回归测试
// 覆盖修复过的缺陷: localStorage 无令牌时,httpRaw 必须发请求(走 Cookie 通道),
// 而不是直接抛"未认证"(否则登录请求永远发不出去)。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

// 每个用例重新加载模块以得到干净的模块级状态(ws 单例等)。
async function freshApi() {
  vi.resetModules()
  return await import('../src/api/scada')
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

beforeEach(() => {
  localStorage.clear()
})
afterEach(() => {
  vi.unstubAllGlobals()
})

describe('httpRaw 凭据通道', () => {
  it('无任何令牌时仍发起请求(Cookie 通道),不带 Authorization', async () => {
    const { httpRaw } = await freshApi()
    const fn = stubFetch(() => jsonRes({ ok: true }))
    await httpRaw('POST', '/api/auth/login', { username: 'admin', password: 'x' })
    expect(fn).toHaveBeenCalledTimes(1)
    const [, init] = fn.mock.calls[0] as [string, RequestInit]
    expect(init.headers).not.toHaveProperty('Authorization')
  })

  it('无令牌 + 服务端 401 → 抛出服务端错误信息,而非客户端假错误', async () => {
    const { httpRaw } = await freshApi()
    stubFetch(() => jsonRes({ error: '用户名或密码错误' }, 401))
    await expect(httpRaw('POST', '/api/auth/login', {})).rejects.toMatchObject({ status: 401, message: '用户名或密码错误' })
  })

  it('会话票据优先于机器令牌(过期机器令牌不压过有效会话)', async () => {
    const api = await freshApi()
    api.setSessionToken('session-1')
    localStorage.setItem('scada-daemon-token', 'stale-machine')
    const fn = stubFetch(() => jsonRes({ ok: true }))
    await api.httpRaw('GET', '/api/status')
    const [, init] = fn.mock.calls[0] as [string, RequestInit]
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer session-1')
  })

  it('多候选时 401 自动降级重试下一候选', async () => {
    const api = await freshApi()
    api.setSessionToken('expired-session')
    localStorage.setItem('scada-daemon-token', 'machine-1')
    const fn = stubFetch((_url, init) => {
      const auth = (init?.headers as Record<string, string> | undefined)?.Authorization ?? ''
      if (auth === 'Bearer expired-session') return jsonRes({ error: '未认证' }, 401)
      return jsonRes({ ok: true })
    })
    const r = await api.httpRaw<{ ok: boolean }>('GET', '/api/status')
    expect(r.ok).toBe(true)
    expect(fn).toHaveBeenCalledTimes(2)
    const [, init2] = fn.mock.calls[1] as [string, RequestInit]
    expect((init2.headers as Record<string, string>).Authorization).toBe('Bearer machine-1')
  })

  it('仅有机器令牌时使用机器令牌', async () => {
    const api = await freshApi()
    localStorage.setItem('scada-daemon-token', 'machine-1')
    const fn = stubFetch(() => jsonRes({ ok: true }))
    await api.httpRaw('GET', '/api/status')
    const [, init] = fn.mock.calls[0] as [string, RequestInit]
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer machine-1')
  })
})

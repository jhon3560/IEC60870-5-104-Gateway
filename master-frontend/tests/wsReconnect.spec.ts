// wsReconnect.spec.ts —— P1-22 回归测试: WS 重连定时器可取消 + 401/1008 停止退避。
// 原缺陷: scheduleWsRetry 的 setTimeout 未保存句柄,登出(disconnectEvents)后
// 挂起重连无法取消,无限重连风暴。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

/** jsdom 无 WebSocket,用可控桩: 记录实例,可手动触发 open/close。 */
class FakeWebSocket {
  static instances: FakeWebSocket[] = []
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3
  readyState: number = FakeWebSocket.CONNECTING
  url: string
  onopen: (() => void) | null = null
  onclose: ((e: { code: number }) => void) | null = null
  onerror: (() => void) | null = null
  onmessage: ((e: { data: string }) => void) | null = null
  constructor(url: string) {
    this.url = url
    FakeWebSocket.instances.push(this)
  }
  close() { this.readyState = FakeWebSocket.CLOSED }
  open() { this.readyState = FakeWebSocket.OPEN; this.onopen?.() }
  serverClose(code: number) { this.readyState = FakeWebSocket.CLOSED; this.onclose?.({ code }) }
}

async function freshApi() {
  vi.resetModules()
  return await import('../src/api/scada')
}

beforeEach(() => {
  localStorage.clear()
  FakeWebSocket.instances = []
  vi.stubGlobal('WebSocket', FakeWebSocket)
  vi.useFakeTimers()
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe('WS 重连控制 (P1-22)', () => {
  it('登出(disconnectEvents)取消挂起的重连定时器,不再创建新连接', async () => {
    const api = await freshApi()
    api.setSessionToken('sess-1')
    api.onScadaEvent(() => {}) // 触发 ensureWs
    expect(FakeWebSocket.instances.length).toBe(1)

    // 掉线(令牌存在 → 会安排退避重连)。
    FakeWebSocket.instances[0].serverClose(1006)
    api.disconnectEvents() // 登出: 取消定时器 + 断开
    api.setSessionToken('')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(FakeWebSocket.instances.length).toBe(1) // 无任何新连接
  })

  it('close 1008(服务端策略拒绝)停止重连', async () => {
    const api = await freshApi()
    api.setSessionToken('sess-1')
    api.onScadaEvent(() => {})
    FakeWebSocket.instances[0].serverClose(1008)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(FakeWebSocket.instances.length).toBe(1)
  })

  it('从未 open 即关闭且无令牌(401 握手失败)停止重连', async () => {
    const api = await freshApi()
    api.onScadaEvent(() => {})
    FakeWebSocket.instances[0].serverClose(1006)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(FakeWebSocket.instances.length).toBe(1)
  })

  it('有令牌且曾成功 open 时掉线仍按退避重连(恢复可用)', async () => {
    const api = await freshApi()
    api.setSessionToken('sess-1')
    api.onScadaEvent(() => {})
    FakeWebSocket.instances[0].open()
    FakeWebSocket.instances[0].serverClose(1006)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(FakeWebSocket.instances.length).toBeGreaterThan(1)
  })
})

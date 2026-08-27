// mqttApi.spec.ts —— MQTT 北向输出前端 API 回归测试
// 覆盖 api 层 getMqttConfig/saveMqttConfig/testMqtt/getMqttStats 的
// 路径/方法与载荷序列化,防止 URL 拼错或字段改名。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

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

const sampleCfg = {
  enabled: true,
  host: '127.0.0.1',
  port: 1883,
  username: '',
  password: '',
  clientId: 'iec104sim-gateway',
  topicPrefix: 'scada',
  keepAliveS: 60,
}

describe('MQTT API 通道', () => {
  it('getMqttConfig 走 GET /api/mqtt/config', async () => {
    const { api } = await freshApi()
    const fn = stubFetch(() => jsonRes(sampleCfg))
    const cfg = await api.getMqttConfig()
    expect(fn).toHaveBeenCalledTimes(1)
    expect(fn.mock.calls[0][0]).toBe('http://127.0.0.1:9090/api/mqtt/config')
    expect(cfg.topicPrefix).toBe('scada')
    expect(cfg.port).toBe(1883)
  })

  it('getMqttStats 走 GET /api/mqtt/stats', async () => {
    const { api } = await freshApi()
    const stats = { okPublishes: 3, errPublishes: 1, errConnections: 2, dropped: 5, lastError: '', lastOkAt: 1700000000 }
    const fn = stubFetch(() => jsonRes(stats))
    const got = await api.getMqttStats()
    expect(fn.mock.calls[0][0]).toBe('http://127.0.0.1:9090/api/mqtt/stats')
    expect(got.okPublishes).toBe(3)
    expect(got.dropped).toBe(5)
  })

  it('saveMqttConfig POST 载荷为 camelCase 配置', async () => {
    const { api } = await freshApi()
    const fn = stubFetch(() => jsonRes({ ok: true }))
    await api.saveMqttConfig(sampleCfg)
    expect(fn.mock.calls[0][0]).toBe('http://127.0.0.1:9090/api/mqtt/config')
    const init = fn.mock.calls[0][1] as RequestInit
    expect(init.method).toBe('POST')
    const body = JSON.parse(init.body as string)
    expect(body).toEqual(sampleCfg)
  })

  it('testMqtt 走 POST /api/mqtt/test 并返回诊断串', async () => {
    const { api } = await freshApi()
    const fn = stubFetch(() => jsonRes('MQTT broker (CONNACK 0)'))
    const v = await api.testMqtt(sampleCfg)
    expect(fn.mock.calls[0][0]).toBe('http://127.0.0.1:9090/api/mqtt/test')
    expect(v).toContain('CONNACK')
  })

  it('业务错误(非 2xx)抛出服务端信息', async () => {
    const { api } = await freshApi()
    stubFetch(() => jsonRes({ error: 'broker 不可用' }, 400))
    await expect(api.testMqtt(sampleCfg)).rejects.toThrow(/broker 不可用/)
  })
})

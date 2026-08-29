// eventLog.spec.ts —— R6-2 回归测试: 事件记录导出 CSV
// (BOM + 表头 + 逗号/引号字段转义 + Blob 下载触发)。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import EventLog from '../src/views/scada/EventLog.vue'

const mocks = vi.hoisted(() => ({
  querySoe: vi.fn(),
}))

// 打桩全局 SCADA 状态与事件订阅。
vi.mock('../src/composables/useScada', async () => {
  const { reactive, ref } = await import('vue')
  const statusMap = reactive<Record<string, any>>({
    S1: { stationId: 'S1', name: '风陵渡电厂', enabled: true, activeLink: null, links: [] },
  })
  return {
    useScada: () => ({
      statusMap,
      stationPath: (id: string, fallback = '') => (id === 'S1' ? '华北区域 / 风陵渡电厂' : fallback),
      tree: ref([]),
    }),
    onEvent: () => () => {},
  }
})

// 仅覆写用到的 api 方法。
vi.mock('../src/api/scada', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/api/scada')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      querySoe: mocks.querySoe,
      getAllStatus: vi.fn().mockResolvedValue([]),
      me: vi.fn().mockResolvedValue({ username: 'admin' }),
      getTree: vi.fn().mockResolvedValue([]),
    },
  }
})

beforeEach(() => {
  mocks.querySoe.mockReset()
})
afterEach(() => {
  vi.unstubAllGlobals()
  document.body.innerHTML = ''
})

describe('EventLog 导出 CSV (R6-2)', () => {
  it('导出: BOM + 表头 + 逗号/引号字段正确转义,经 Blob 触发下载', async () => {
    mocks.querySoe.mockResolvedValueOnce([
      {
        id: 1,
        ts: '2026-08-20T10:00:00+08:00',
        stationId: 'S1',
        pointId: 101,
        category: 'YX',
        targetName: '电压"高"',
        oldValue: '0,5',
        newValue: '1',
        quality: 'OK',
        sourceLink: 'L1',
      },
      {
        id: 2,
        ts: '2026-08-20T10:00:01+08:00',
        stationId: 'S1',
        pointId: 202,
        targetName: null,
        oldValue: '0',
        newValue: '1',
        quality: 'OK',
        sourceLink: 'L1',
      },
    ])
    let captured: Blob | null = null
    const createObjectURL = vi.fn((b: Blob) => {
      captured = b
      return 'blob:mock'
    })
    const revokeObjectURL = vi.fn()
    vi.stubGlobal('URL', { createObjectURL, revokeObjectURL })

    const wrapper = mount(EventLog)
    await flushPromises()

    const btn = wrapper.findAll('button').find((b) => b.text() === '导出 CSV')
    expect(btn?.attributes('disabled')).toBeUndefined()
    await btn!.trigger('click')

    expect(createObjectURL).toHaveBeenCalledTimes(1)
    expect(revokeObjectURL).toHaveBeenCalled()
    // jsdom 的 Blob.text() 解码时会吞掉 BOM,按原始字节断言 EF BB BF,
    // 并带 BOM 解码文本做内容断言。
    const buf = new Uint8Array(await captured!.arrayBuffer())
    expect([buf[0], buf[1], buf[2]]).toEqual([0xef, 0xbb, 0xbf])
    const text = new TextDecoder('utf-8', { ignoreBOM: true }).decode(buf)
    expect(text.startsWith('\uFEFF')).toBe(true)
    // 表头
    expect(text).toContain('时间,子站,点号,名称,旧值,新值,品质,链路')
    // 含引号字段 → 包裹 + 引号翻倍: 电压"高" → "电压""高"""
    expect(text).toContain('"电压""高"""')
    // 含逗号字段 → 引号包裹: 0,5 → "0,5"
    expect(text).toContain('"0,5"')
    // 子站 id → 名称映射,空名称回退「测点+点号」
    expect(text).toContain('风陵渡电厂')
    expect(text).toContain('测点202')
  })

  it('无记录时导出按钮禁用', async () => {
    mocks.querySoe.mockResolvedValueOnce([])
    const wrapper = mount(EventLog)
    await flushPromises()
    const btn = wrapper.findAll('button').find((b) => b.text() === '导出 CSV')
    expect(btn?.attributes('disabled')).toBeDefined()
  })

  it('P1-20: 公式注入前缀(= + - @)的单元格导出时前置单引号,防 Excel 公式执行', async () => {
    mocks.querySoe.mockResolvedValueOnce([
      {
        id: 9,
        ts: '2026-08-20T11:00:00+08:00',
        stationId: 'S1',
        pointId: 101,
        category: 'YX',
        targetName: '=HYPERLINK("http://evil")',
        oldValue: '+2+3',
        newValue: '@SUM(A1)',
        quality: 'OK',
        sourceLink: 'L1',
      },
    ])
    let captured: Blob | null = null
    const createObjectURL = vi.fn((b: Blob) => {
      captured = b
      return 'blob:mock'
    })
    vi.stubGlobal('URL', { createObjectURL, revokeObjectURL: vi.fn() })

    const wrapper = mount(EventLog)
    await flushPromises()
    await wrapper.findAll('button').find((b) => b.text() === '导出 CSV')!.trigger('click')

    const buf = new Uint8Array(await captured!.arrayBuffer())
    const text = new TextDecoder('utf-8', { ignoreBOM: true }).decode(buf)
    // 含引号字段 → 整体引号包裹,内部引号翻倍,单引号前缀在包裹内。
    expect(text).toContain(`"'=HYPERLINK(""http://evil"")"`)
    expect(text).toContain(`'+2+3`)
    expect(text).toContain(`'@SUM(A1)`)
    expect(text).not.toContain(',=HYPERLINK')
  })
})

// debugConsole.spec.ts —— R3-1 回归测试: 遥控成功反馈保留
// 「已发送 · 经活跃链路 X(返校结果见通信日志)」,不被 run() 的「成功」覆盖。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import DebugConsole from '../src/views/scada/DebugConsole.vue'

// 遥控发送等 API 打桩,便于断言调用与返回值。
const mocks = vi.hoisted(() => ({
  sendControl: vi.fn().mockResolvedValue({ ok: true }),
  getLinks: vi.fn().mockResolvedValue([]),
}))

// 打桩全局 SCADA 状态: 预置子站 S1(活跃链路 L1),组织路径直接可用。
vi.mock('../src/composables/useScada', async () => {
  const { reactive, ref } = await import('vue')
  const statusMap = reactive<Record<string, any>>({
    S1: {
      stationId: 'S1',
      name: '风陵渡电厂',
      enabled: true,
      activeLink: 'L1',
      links: [
        { linkId: 'L1', name: '主链路', state: 'up', detail: '', stats: { rxPoints: 10, reconnects: 0 } },
      ],
    },
  })
  return {
    useScada: () => ({
      statusMap,
      refresh: vi.fn(),
      stationPath: (id: string, fallback = '') => (id === 'S1' ? '华北区域 / 风陵渡电厂' : fallback),
      tree: ref([]),
    }),
  }
})

// 仅覆写用到的 api 方法,其余(常量/类型/工具)保留原实现。
vi.mock('../src/api/scada', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/api/scada')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      getLinks: mocks.getLinks,
      sendControl: mocks.sendControl,
      getAllStatus: vi.fn().mockResolvedValue([]),
      me: vi.fn().mockResolvedValue({ username: 'admin' }),
      getTree: vi.fn().mockResolvedValue([]),
      sendGi: vi.fn().mockResolvedValue({ ok: true }),
      sendClockSync: vi.fn().mockResolvedValue({ ok: true }),
      sendCounterRead: vi.fn().mockResolvedValue({ ok: true }),
      setStationEnabled: vi.fn().mockResolvedValue({ ok: true }),
    },
  }
})

let confirmSpy: ReturnType<typeof vi.spyOn>

beforeEach(() => {
  confirmSpy = vi.spyOn(window, 'confirm').mockReturnValue(true)
  mocks.sendControl.mockClear()
  mocks.getLinks.mockClear()
})
afterEach(() => {
  confirmSpy.mockRestore()
  document.body.innerHTML = ''
})

describe('DebugConsole 遥控结果反馈 (R3-1)', () => {
  it('遥控成功: ctrl-msg 显示「已发送 · 经活跃链路 L1(返校结果见通信日志)」而非「成功」', async () => {
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    // 默认参数即合法(single/IOA 1/值 1/QU 0),直接点「发送」。
    await wrapper.find('button.primary').trigger('click')
    await flushPromises()

    expect(mocks.sendControl).toHaveBeenCalledTimes(1)
    expect(mocks.sendControl).toHaveBeenCalledWith({
      stationId: 'S1',
      kind: 'single',
      ioa: 1,
      value: 1,
      select: false,
      qu: 0,
    })
    const msg = wrapper.find('.ctrl-msg')
    expect(msg.exists()).toBe(true)
    expect(msg.text()).toBe('已发送 · 经活跃链路 L1(返校结果见通信日志)')
    expect(msg.classes()).not.toContain('err')
  })

  it('页头上下文随树可用时一并渲染(R3-2 侧证: ctx-path 显示组织路径)', async () => {
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    expect(wrapper.find('.ctx-path').text()).toBe('华北区域 / 风陵渡电厂')
  })

  it('遥控失败仍显示错误文案(原有失败分支不回退)', async () => {
    mocks.sendControl.mockRejectedValueOnce('链路 L1 未连接')
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    await wrapper.find('button.primary').trigger('click')
    await flushPromises()
    const msg = wrapper.find('.ctrl-msg')
    expect(msg.text()).toBe('链路 L1 未连接')
    expect(msg.classes()).toContain('err')
  })
})

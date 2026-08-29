// debugConsole.spec.ts —— R3-1 / R5 回归测试:
// R3-1: 遥控成功反馈保留「已发送 · 经活跃链路 X」,不被 run() 的「成功」覆盖;
// R5: 链路停/启二次确认 + Toast 反馈 + getLinks 失败可见反馈(避免 rowId=0 误操作)。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import DebugConsole from '../src/views/scada/DebugConsole.vue'

// 遥控发送等 API 打桩,便于断言调用与返回值。
const mocks = vi.hoisted(() => ({
  sendControl: vi.fn().mockResolvedValue({ ok: true }),
  getLinks: vi.fn().mockResolvedValue([]),
  getPoints: vi.fn().mockResolvedValue([]),
  stopLink: vi.fn().mockResolvedValue({ ok: true }),
  startLink: vi.fn().mockResolvedValue({ ok: true }),
  getLinkLogs: vi.fn().mockResolvedValue([]),
  refresh: vi.fn(),
}))

// 打桩全局 SCADA 状态: 预置子站 S1(活跃链路 L1,链路已启用),组织路径直接可用。
vi.mock('../src/composables/useScada', async () => {
  const { reactive, ref } = await import('vue')
  const statusMap = reactive<Record<string, any>>({
    S1: {
      stationId: 'S1',
      name: '风陵渡电厂',
      enabled: true,
      activeLink: 'L1',
      links: [
        { linkId: 'L1', name: '主链路', enabled: true, state: 'up', detail: '', stats: { rxPoints: 10, reconnects: 0 } },
      ],
    },
    // P1-23: 无活跃链路子站(验证遥控发送按钮禁用)。
    S2: {
      stationId: 'S2',
      name: '备用站',
      enabled: true,
      activeLink: null,
      links: [],
    },
  })
  return {
    useScada: () => ({
      statusMap,
      refresh: mocks.refresh,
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
      getPoints: mocks.getPoints,
      sendControl: mocks.sendControl,
      stopLink: mocks.stopLink,
      startLink: mocks.startLink,
      getLinkLogs: mocks.getLinkLogs,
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

beforeEach(async () => {
  confirmSpy = vi.spyOn(window, 'confirm').mockReturnValue(true)
  mocks.sendControl.mockClear()
  mocks.getLinks.mockClear()
  mocks.stopLink.mockClear()
  mocks.startLink.mockClear()
  mocks.getLinkLogs.mockClear()
  mocks.refresh.mockClear()
  // 恢复共享 statusMap 中链路启用态(启链路用例会临时置为禁用)。
  const { useScada } = await import('../src/composables/useScada')
  const st = useScada().statusMap['S1']
  if (st?.links?.[0]) st.links[0].enabled = true
})
afterEach(() => {
  confirmSpy.mockRestore()
  document.body.innerHTML = ''
})

/** 链路配置打桩: getLinks 返回含 rowId 的配置,保证 linkRowId 非 0。 */
function stubLinkConfig() {
  mocks.getLinks.mockResolvedValue([
    { id: 55, linkId: 'L1', name: '主链路', ip: '10.0.0.1', port: 2404, enabled: true, role: 'primary', priority: 1 },
  ])
}

function toastTexts(): string[] {
  return [...document.querySelectorAll('[style*="sc-toast-in"]')].map((t) => t.textContent ?? '')
}

function buttonByText(wrapper: ReturnType<typeof mount>, text: string) {
  return wrapper.findAll('button').find((b) => b.text() === text)
}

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

  it('P1-23: 发送期间按钮锁定,重复点击不会连发遥控', async () => {
    let resolveSend!: (v: unknown) => void
    mocks.sendControl.mockImplementationOnce(() => new Promise((res) => { resolveSend = res }))
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    const btn = wrapper.find('button.primary')
    await btn.trigger('click') // 确认后发送挂起
    await flushPromises()
    expect(btn.attributes('disabled')).toBeDefined() // 发送中锁定
    await btn.trigger('click') // busy 期间再点 → 忽略
    await flushPromises()
    expect(mocks.sendControl).toHaveBeenCalledTimes(1)
    resolveSend({ ok: true })
    await flushPromises()
    expect(btn.attributes('disabled')).toBeUndefined() // 完成后解锁
  })

  it('P1-23: 无活跃链路时发送按钮禁用,并显示不可用提示', async () => {
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S2' } })
    await flushPromises()
    const btn = wrapper.find('button.primary')
    expect(btn.attributes('disabled')).toBeDefined()
    // 禁用按钮不派发 click;提示文案直接可见。
    expect(wrapper.find('.ctrl-msg').text()).toContain('无活跃链路')
    expect(mocks.sendControl).not.toHaveBeenCalled()
  })

  it('P1-24: IOA 从点表联动回显名称/分类/单位,未配置则告警', async () => {
    mocks.getPoints.mockResolvedValue([
      { id: 1, stationId: 'S1', pointId: 101, targetName: '有功功率', category: 'YC', asduTypeId: 13, unit: 'MW', scale: null, offset: null, invert: false, rangeLo: null, rangeHi: null },
    ])
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    const input = wrapper.find('input.ioa')
    await input.setValue(101)
    await flushPromises()
    expect(wrapper.find('.ctrl-ioa-hint').text()).toContain('有功功率')
    expect(wrapper.find('.ctrl-ioa-hint').text()).toContain('YC')
    await input.setValue(999)
    await flushPromises()
    expect(wrapper.find('.ctrl-ioa-hint').text()).toContain('未在点表配置')
    expect(mocks.sendControl).not.toHaveBeenCalled()
  })
})

describe('DebugConsole 链路停/启安全与反馈 (R5)', () => {it('停链路: 二次确认展示链路信息与「停止后该链路采集中断」,确认后调用 stopLink 并刷新', async () => {
    stubLinkConfig()
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    await buttonByText(wrapper, '停')!.trigger('click')
    await flushPromises()

    // 二次确认: 链路 ID/名称/IP:端口 + 危险说明。
    expect(confirmSpy).toHaveBeenCalledTimes(1)
    const msg = String(confirmSpy.mock.calls[0][0])
    expect(msg).toContain('L1')
    expect(msg).toContain('主链路')
    expect(msg).toContain('10.0.0.1:2404')
    expect(msg).toContain('停止后该链路采集中断')
    // 用 rowId 而非 0,成功后有 Toast 并刷新当前状态。
    expect(mocks.stopLink).toHaveBeenCalledTimes(1)
    expect(mocks.stopLink).toHaveBeenCalledWith(55)
    expect(toastTexts().some((t) => t.includes('链路 L1 已停止'))).toBe(true)
    expect(mocks.refresh).toHaveBeenCalled()
  })

  it('停链路取消确认则不调用 stopLink', async () => {
    stubLinkConfig()
    confirmSpy.mockReturnValue(false)
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    await buttonByText(wrapper, '停')!.trigger('click')
    await flushPromises()
    expect(mocks.stopLink).not.toHaveBeenCalled()
  })

  it('启链路无需确认,直接调用 startLink', async () => {
    stubLinkConfig()
    // 链路 disabled 时显示「启」;把 statusMap 的 L1 置为未启用以渲染启按钮。
    const { useScada } = await import('../src/composables/useScada')
    useScada().statusMap['S1'].links[0].enabled = false
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    await buttonByText(wrapper, '启')!.trigger('click')
    await flushPromises()
    expect(confirmSpy).not.toHaveBeenCalled()
    expect(mocks.startLink).toHaveBeenCalledWith(55)
    expect(toastTexts().some((t) => t.includes('链路 L1 已启动'))).toBe(true)
    expect(mocks.refresh).toHaveBeenCalled()
  })

  it('getLinks 失败: 显示可见错误条,启/停按钮禁用,不产生 rowId=0 误操作', async () => {
    mocks.getLinks.mockRejectedValueOnce('守护进程离线')
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    expect(wrapper.find('.link-cfg-err').exists()).toBe(true)
    expect(wrapper.find('.link-cfg-err').text()).toContain('守护进程离线')
    const stopBtn = buttonByText(wrapper, '停')
    expect(stopBtn?.attributes('disabled')).toBeDefined()
    expect(toastTexts().some((t) => t.includes('加载链路配置失败'))).toBe(true)
  })
})

describe('DebugConsole 侧栏直达自动选站 (R7-1)', () => {
  it('无 initialStation 且子站非空时,onMounted 自动选中第一个子站,不出现「请选择子站」', async () => {
    stubLinkConfig()
    const wrapper = mount(DebugConsole) // 模拟从侧栏菜单进入,无定位参数
    await flushPromises()
    expect(wrapper.find('.right').exists()).toBe(true)
    expect(wrapper.find('.right').text()).not.toContain('请选择子站')
    expect(wrapper.find('.title').text()).toContain('风陵渡电厂')
  })

  it('有 initialStation(Dashboard 下钻)仍精确定位到指定子站', async () => {
    stubLinkConfig()
    const wrapper = mount(DebugConsole, { props: { initialStation: 'S1' } })
    await flushPromises()
    expect(wrapper.find('.title').text()).toContain('风陵渡电厂')
    expect(wrapper.find('.right').text()).not.toContain('请选择子站')
  })
})

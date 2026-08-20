// stationMonitor.spec.ts —— R4-1 回归测试: 加载失败空态区分
// 「加载失败」与「暂无数据」,不再把失败误报为「暂无数据」。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import StationMonitor from '../src/views/scada/StationMonitor.vue'

const mocks = vi.hoisted(() => ({
  getStationDetail: vi.fn(),
}))
// 打桩全局 SCADA 状态: 预置子站 S1(组织路径可用),事件订阅为空实现。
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

// 仅覆写用到的 api 方法,其余保留原实现。
vi.mock('../src/api/scada', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/api/scada')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      getStationDetail: mocks.getStationDetail,
      getAllStatus: vi.fn().mockResolvedValue([]),
      me: vi.fn().mockResolvedValue({ username: 'admin' }),
      getTree: vi.fn().mockResolvedValue([]),
    },
  }
})

beforeEach(() => {
  mocks.getStationDetail.mockReset()
})
afterEach(() => {
  document.body.innerHTML = ''
})

/** 构造带测点的 StationDetail。 */
function detailWithPoints(points: any[]) {
  return { stationId: 'S1', name: '风陵渡电厂', activeLink: null, points, soe: [] }
}

const yxPoint = (pointId: number, name: string) => ({
  pointId,
  category: 'YX',
  name,
  asduTypeId: 1,
  value: 1,
  unit: '',
  quality: 'OK',
  qualityBad: false,
  timestamp: null,
})

describe('StationMonitor 加载失败空态区分 (R4-1)', () => {
  it('加载失败: 显示「加载失败」错误空态,不再误报「暂无数据」', async () => {
    mocks.getStationDetail.mockRejectedValueOnce('守护进程离线')
    const wrapper = mount(StationMonitor)
    await flushPromises()
    const empty = wrapper.find('.sc-empty')
    expect(empty.exists()).toBe(true)
    expect(empty.text()).toContain('加载失败')
    expect(empty.classes()).toContain('err')
    expect(empty.text()).not.toContain('暂无数据')
  })

  it('加载成功但无数据: 仍显示「暂无数据」空态', async () => {
    mocks.getStationDetail.mockResolvedValueOnce({
      stationId: 'S1',
      name: '风陵渡电厂',
      activeLink: null,
      points: [],
      soe: [],
    })
    const wrapper = mount(StationMonitor)
    await flushPromises()
    const empty = wrapper.find('.sc-empty')
    expect(empty.exists()).toBe(true)
    expect(empty.text()).toContain('暂无数据')
    expect(empty.classes()).not.toContain('err')
  })
})

describe('StationMonitor 测点搜索 (R6-1)', () => {
  it('按点号/名称过滤,大小写不敏感', async () => {
    mocks.getStationDetail.mockResolvedValueOnce(
      detailWithPoints([yxPoint(101, '1号机组电压'), yxPoint(202, 'BUS Frequency')]),
    )
    const wrapper = mount(StationMonitor)
    await flushPromises()
    expect(wrapper.findAll('tbody tr').length).toBe(2)

    // 按点号过滤
    await wrapper.find('.search-inp').setValue('101')
    await flushPromises()
    let rows = wrapper.findAll('tbody tr')
    expect(rows.length).toBe(1)
    expect(rows[0].text()).toContain('101')
    expect(rows[0].text()).toContain('1号机组电压')

    // 按名称过滤(关键字小写,名称含大写 → 大小写不敏感命中)
    await wrapper.find('.search-inp').setValue('bus frequency')
    await flushPromises()
    rows = wrapper.findAll('tbody tr')
    expect(rows.length).toBe(1)
    expect(rows[0].text()).toContain('202')
  })

  it('搜索无结果: 显示「无匹配测点」而非「暂无数据」', async () => {
    mocks.getStationDetail.mockResolvedValueOnce(
      detailWithPoints([yxPoint(101, '1号机组电压')]),
    )
    const wrapper = mount(StationMonitor)
    await flushPromises()
    await wrapper.find('.search-inp').setValue('不存在的测点')
    await flushPromises()
    const empty = wrapper.find('.sc-empty')
    expect(empty.exists()).toBe(true)
    expect(empty.text()).toBe('无匹配测点')
    expect(empty.text()).not.toContain('暂无数据')
  })
})

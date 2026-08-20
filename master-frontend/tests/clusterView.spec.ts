// clusterView.spec.ts —— R4-1 回归测试: reload 失败不产生未捕获 rejection,
// 显示可见错误信息并 Toast。R4-2(save 统一 Toast)用例见提交二追加。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import ClusterView from '../src/views/scada/ClusterView.vue'
import { showToast } from '../src/composables/useToast'

const mocks = vi.hoisted(() => ({
  getClusterStatus: vi.fn(),
  getClusterConfig: vi.fn(),
  saveClusterConfig: vi.fn(),
}))

// 事件订阅与 Toast 打桩(Toast 断言调用,不真正注入 DOM)。
vi.mock('../src/composables/useScada', () => ({
  onEvent: () => () => {},
}))
vi.mock('../src/composables/useToast', () => ({
  showToast: vi.fn(),
}))

// 仅覆写用到的 api 方法。
vi.mock('../src/api/scada', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../src/api/scada')>()
  return {
    ...actual,
    api: {
      ...actual.api,
      getClusterStatus: mocks.getClusterStatus,
      getClusterConfig: mocks.getClusterConfig,
      saveClusterConfig: mocks.saveClusterConfig,
    },
  }
})

const report = {
  enabled: false, mode: 'active_standby', nodeId: 'node-1', priority: 100,
  eligible: true, role: 'standalone', ownedStations: [], peers: [], events: [], configRev: 0,
}
const cfg = {
  enabled: false, mode: 'active_standby', nodeId: 'node-1', priority: 100,
  peers: [], witnessUrl: null, heartbeatIntervalS: 2, failoverTimeoutS: 10, preemptDelayS: 30,
}

beforeEach(() => {
  mocks.getClusterStatus.mockReset().mockResolvedValue(report)
  mocks.getClusterConfig.mockReset().mockResolvedValue(cfg)
  mocks.saveClusterConfig.mockReset().mockResolvedValue({ ok: true })
  vi.mocked(showToast).mockClear()
})
afterEach(() => {
  document.body.innerHTML = ''
})

describe('ClusterView 读操作反馈 (R4-1)', () => {
  it('reload 失败不产生未捕获拒绝,显示可见错误信息并 Toast', async () => {
    mocks.getClusterStatus.mockRejectedValueOnce('守护进程离线')
    const wrapper = mount(ClusterView)
    await flushPromises()
    expect(wrapper.find('.small').text()).toContain('加载失败')
    expect(showToast).toHaveBeenCalledWith('加载失败: 守护进程离线', 'err')
  })
})

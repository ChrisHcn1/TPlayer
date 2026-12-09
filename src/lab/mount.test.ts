/**
 * 挂载表回归测试
 *
 * 验证「调整挂载位置 = 改配置，功能不删除重建」这一契约：
 *  - 实验室 UI 条目与 lab-switch 挂载项一一对应（防止漏登记 / 幽灵功能）；
 *  - 已毕业功能记为 always + 正式宿主，不再受 lab 开关门控；
 *  - 关闭态零影响：lab-switch 在开关关闭时返回 false；
 *  - 激活入口按 host 路由，换宿主只需改挂载表。
 */
import { beforeEach, describe, expect, it } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

import { LAB_FEATURES } from './registry'
import {
  FEATURE_MOUNTS,
  getFeatureMount,
  isFeatureEnabled,
  mountsByHost,
} from './mount'
import { useLabStore } from '../stores/lab'

describe('lab mount（挂载表）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  it('实验室 UI 的每一项都有对应的 lab-switch 挂载声明，反之亦然', () => {
    const switchIds = FEATURE_MOUNTS.filter((m) => m.gate.kind === 'lab-switch')
      .map((m) => m.id)
      .sort()
    const registryIds = LAB_FEATURES.map((f) => f.id).sort()
    expect(switchIds).toEqual(registryIds)
  })

  it('挂载 id 唯一，且每项都有合法 gate / host', () => {
    const ids = FEATURE_MOUNTS.map((m) => m.id)
    expect(new Set(ids).size).toBe(ids.length)
    for (const m of FEATURE_MOUNTS) {
      expect(['lab-switch', 'always', 'disabled']).toContain(m.gate.kind)
      expect(['activate', 'component', 'backend', 'shell', 'skin-system', 'settings']).toContain(m.host)
    }
  })

  it('已毕业功能常开、宿主为正式系统，不受实验室开关影响', () => {
    for (const id of ['theme-colors', 'custom-wallpaper']) {
      const mount = getFeatureMount(id)
      expect(mount?.gate.kind).toBe('always')
      expect(mount?.host).toBe('skin-system')
      expect(isFeatureEnabled(id)).toBe(true)
    }
    // 悬浮歌词 / 模块化工作台毕业后常开，不受实验室开关影响
    for (const id of ['floating-lyrics', 'modular-workspace']) {
      const mount = getFeatureMount(id)
      expect(mount?.gate.kind).toBe('always')
      expect(mount?.host).toBe('settings')
      expect(isFeatureEnabled(id)).toBe(true)
    }
  })

  it('实验室剩余功能默认关闭（关闭态零影响），开启后由同一入口生效', async () => {
    expect(isFeatureEnabled('audio-visualizer')).toBe(false)

    const lab = useLabStore()
    await lab.setEnabled('audio-visualizer', true)
    expect(isFeatureEnabled('audio-visualizer')).toBe(true)
  })

  it('未登记的功能一律视为关闭', () => {
    expect(isFeatureEnabled('never-registered')).toBe(false)
    expect(getFeatureMount('never-registered')).toBeUndefined()
  })

  it('无网同步续播默认关闭：由实验室开关门控，关闭时后端洗牌退化为纯随机', async () => {
    // 默认关闭（关闭态零影响：与历史版本的随机播放行为完全一致）
    expect(isFeatureEnabled('sync-resume')).toBe(false)

    const mount = getFeatureMount('sync-resume')
    expect(mount?.gate).toEqual({ kind: 'lab-switch', id: 'sync-resume' })
    // 后端运行时门控：开关变化由后端处理（清空/注入冷却标记）
    expect(mount?.host).toBe('backend')

    const lab = useLabStore()
    await lab.setEnabled('sync-resume', true)
    expect(isFeatureEnabled('sync-resume')).toBe(true)
  })

  it('激活入口按 host 路由：悬浮歌词毕业后启动钩子不再承载功能', () => {
    expect(mountsByHost('activate').map((m) => m.id)).toEqual([])
    expect(mountsByHost('settings').map((m) => m.id)).toEqual([
      'floating-lyrics',
      'modular-workspace',
    ])
  })
})

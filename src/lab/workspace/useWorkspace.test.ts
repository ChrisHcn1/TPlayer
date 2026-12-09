/**
 * 工作台 store 回归测试 —— 磁吸落定与比例关系维持
 *
 * 验证三条用户可见契约：
 *  1. 吸附落定后模块尺寸不变（不形变）；
 *  2. 建立关系后，关联模块随主体移动 / 随缩放同步（比例关系被维持）；
 *  3. 拖拽预览与落定结果一致（所见即所得），关系与配置可持久化。
 */
import { beforeEach, describe, expect, it } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

import { useWorkspace } from './useWorkspace'
import { relationId } from './snapping'

describe('工作台 store —— 磁吸与比例关系', () => {
  beforeEach(() => {
    localStorage.clear()
    setActivePinia(createPinia())
  })

  it('吸附落定后模块位置对齐，尺寸保持不变', () => {
    const store = useWorkspace()
    store.addModule('now-playing', 0, 0) // 300 x 260
    const b = store.addModule('controls', 400, 0) // 340 x 150
    const before = { ...store.modules.find((m) => m.id === b)!.geometry }

    // 把 b 拖到 a 的左边附近（4px < 阈值 8px）→ 应被吸到 x = 0
    store.moveModule(b, 4, 300)

    const after = store.modules.find((m) => m.id === b)!.geometry
    expect(after.x).toBe(0)
    expect(after.width).toBe(before.width)
    expect(after.height).toBe(before.height)
  })

  it('吸附落定会建立对齐关系，随后关联模块随主体移动', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)

    store.moveModule(b, 4, 300)
    store.commitSnapRelations(b)
    expect(store.relations.length).toBeGreaterThan(0)
    expect(store.partnersOf(b)).toContain(a)

    // 移动 a，b 应当跟随保持左边对齐
    store.moveModule(a, 100, 100)
    const aGeom = store.modules.find((m) => m.id === a)!.geometry
    const bGeom = store.modules.find((m) => m.id === b)!.geometry
    expect(bGeom.x).toBe(aGeom.x)
  })

  it('解除关联后不再联动', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    store.linkRelation({
      id: relationId(a, b, 'edge'),
      kind: 'edge',
      a,
      b,
      details: { aEdge: 'left', bEdge: 'left' },
    })

    store.moveModule(a, 100, 100)
    const aGeom = store.modules.find((m) => m.id === a)!.geometry
    expect(store.modules.find((m) => m.id === b)!.geometry.x).toBe(aGeom.x)

    store.unlink(a, b)
    const bBefore = store.modules.find((m) => m.id === b)!.geometry.x
    store.moveModule(a, 300, 300)
    expect(store.modules.find((m) => m.id === b)!.geometry.x).toBe(bBefore)
  })

  it('等宽关系随缩放同步，两个模块保持同宽', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    store.linkRelation({
      id: relationId(a, b, 'sameWidth'),
      kind: 'sameWidth',
      a,
      b,
      details: { ratio: 1 },
    })

    store.resizeModule(a, 'e', 0, 0, 500, 260)

    const ga = store.modules.find((m) => m.id === a)!.geometry
    const gb = store.modules.find((m) => m.id === b)!.geometry
    expect(gb.width).toBe(ga.width)
  })

  it('拖拽预览与落定结果一致（所见即所得）', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    store.linkRelation({
      id: relationId(a, b, 'edge'),
      kind: 'edge',
      a,
      b,
      details: { aEdge: 'left', bEdge: 'left' },
    })

    const bBefore = { ...store.modules.find((m) => m.id === b)!.geometry }
    const targetGeom = { x: 500, y: 400, width: 300, height: 260 }
    const preview = store.previewOffsets(a, targetGeom)

    store.moveModule(a, targetGeom.x, targetGeom.y)
    const bAfter = store.modules.find((m) => m.id === b)!.geometry

    expect(preview[a]).toBeUndefined()
    expect(preview[b].dx).toBe(bAfter.x - bBefore.x)
    expect(preview[b].dy).toBe(bAfter.y - bBefore.y)
  })

  it('等间距关系维持两模块之间的固定间距', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    // a 在左、b 在右，语义：b.left - a.right === 16
    store.linkRelation({
      id: relationId(a, b, 'gap'),
      kind: 'gap',
      a,
      b,
      details: { aEdge: 'right', bEdge: 'left', gap: 16 },
    })

    store.moveModule(a, 50, 0)

    const ga = store.modules.find((m) => m.id === a)!.geometry
    const gb = store.modules.find((m) => m.id === b)!.geometry
    expect(gb.x - (ga.x + ga.width)).toBe(16)
  })

  it('关系与吸附配置随布局一起持久化', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    store.linkRelation({
      id: relationId(a, b, 'sameWidth'),
      kind: 'sameWidth',
      a,
      b,
      details: { ratio: 1 },
    })
    store.updateSnapConfig({ threshold: 16 })
    store.flushSave()

    const raw = localStorage.getItem('tplayer.lab.workspaceLayout')
    expect(raw).toBeTruthy()
    const snapshot = JSON.parse(raw as string)
    expect(snapshot.relations.length).toBe(1)
    expect(snapshot.snapConfig.threshold).toBe(16)
    expect(snapshot.modules.length).toBe(2)
  })

  it('卡片脱离到桌面后从画布移除，收回时恢复', () => {
    const store = useWorkspace()
    const id = store.addModule('now-playing', 0, 0)

    const detached = store.detachModule(id, 120, 240)
    expect(detached).not.toBeNull()
    expect(detached).toMatchObject({ id, type: 'now-playing', x: 120, y: 240 })
    expect(store.modules).toHaveLength(0)
    expect(store.detachedModules).toHaveLength(1)

    store.updateDetachedGeometry(id, { x: 300, y: 400, width: 500 })
    expect(store.detachedModules[0]).toMatchObject({ x: 300, y: 400, width: 500 })

    store.reattachModule(id)
    expect(store.modules).toHaveLength(1)
    expect(store.modules[0].type).toBe('now-playing')
    expect(store.detachedModules).toHaveLength(0)
  })

  it('投放层创建的桌面模块可跨窗口同步且不会重复', () => {
    const store = useWorkspace()
    const d = {
      id: 'now-playing-desktop-1',
      type: 'now-playing' as const,
      x: 320,
      y: 180,
      width: 360,
      height: 260,
      zIndex: 10,
    }
    store.addDetachedModule(d)
    store.addDetachedModule(d)
    expect(store.detachedModules).toHaveLength(1)
    expect(store.modules).toHaveLength(0)

    store.flushSave()
    const snapshot = JSON.parse(localStorage.getItem('tplayer.lab.workspaceLayout') as string)
    expect(snapshot.detachedModules).toHaveLength(1)
    expect(snapshot.detachedModules[0]).toMatchObject({ id: d.id, x: 320, y: 180 })
  })

  it('脱离的卡片随布局一起持久化，旧版快照按空数组迁移', () => {
    const store = useWorkspace()
    const id = store.addModule('lyrics', 0, 0)
    store.detachModule(id, 80, 160)
    store.flushSave()

    const raw = localStorage.getItem('tplayer.lab.workspaceLayout')
    expect(raw).toBeTruthy()
    const snapshot = JSON.parse(raw as string)
    expect(snapshot.version).toBe(2)
    expect(snapshot.detachedModules).toHaveLength(1)

    // v1 快照（无 detachedModules）不应被丢弃
    delete snapshot.detachedModules
    snapshot.version = 1
    localStorage.setItem('tplayer.lab.workspaceLayout', JSON.stringify(snapshot))
    setActivePinia(createPinia())
    const migrated = useWorkspace()
    expect(migrated.modules).toHaveLength(0)
    expect(migrated.detachedModules).toEqual([])
  })

  it('旧版画布模块在加载时迁移为桌面悬浮窗', () => {
    localStorage.setItem(
      'tplayer.lab.workspaceLayout',
      JSON.stringify({
        version: 1,
        modules: [
          {
            id: 'legacy-lyrics',
            type: 'lyrics',
            geometry: { x: 24, y: 32, width: 360, height: 260 },
            zIndex: 10,
          },
        ],
        relations: [],
        snapToGrid: true,
        snapConfig: {},
      }),
    )
    setActivePinia(createPinia())
    const store = useWorkspace()
    expect(store.modules).toHaveLength(0)
    expect(store.detachedModules).toHaveLength(1)
    expect(store.detachedModules[0]).toMatchObject({
      id: 'legacy-lyrics',
      type: 'lyrics',
      visible: true,
    })
  })

  it('悬浮窗显隐与位置可批量更新并持久化', () => {
    const store = useWorkspace()
    store.addDetachedModule({
      id: 'lyrics-a',
      type: 'lyrics',
      x: 0,
      y: 0,
      width: 360,
      height: 260,
      zIndex: 10,
    })
    store.setModuleVisible('lyrics-a', false)
    expect(store.detachedModules[0].visible).toBe(false)
    store.setAllModulesVisible(true)
    store.updateModulePositions([{ id: 'lyrics-a', x: 96, y: 128 }])
    store.flushSave()

    const snapshot = JSON.parse(
      localStorage.getItem('tplayer.lab.workspaceLayout') as string,
    )
    expect(snapshot.detachedModules[0]).toMatchObject({ visible: true, x: 96, y: 128 })
  })

  it('一键恢复原界面可把所有桌面卡片收回画布', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('lyrics', 400, 0)
    store.detachModule(a, 120, 240)
    store.detachModule(b, 520, 240)
    expect(store.modules).toHaveLength(0)
    expect(store.detachedModules).toHaveLength(2)

    store.reattachAll()
    store.flushSave()

    expect(store.modules).toHaveLength(2)
    expect(store.detachedModules).toHaveLength(0)
    const snapshot = JSON.parse(
      localStorage.getItem('tplayer.lab.workspaceLayout') as string,
    )
    expect(snapshot.detachedModules).toHaveLength(0)
    expect(snapshot.modules).toHaveLength(2)
  })

  it('移除模块时连带清理其关系', () => {
    const store = useWorkspace()
    const a = store.addModule('now-playing', 0, 0)
    const b = store.addModule('controls', 400, 0)
    store.linkRelation({
      id: relationId(a, b, 'sameWidth'),
      kind: 'sameWidth',
      a,
      b,
      details: { ratio: 1 },
    })
    store.removeModule(b)
    expect(store.relations.length).toBe(0)
    expect(store.partnersOf(a)).toEqual([])
  })
})

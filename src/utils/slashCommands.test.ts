/**
 * 命令表、命令行语法与执行层回归测试。
 *
 * 纯语法层不依赖 Pinia / router；执行层用最小替身隔离所有副作用模块，
 * 重点验证隐藏页解锁、组合命令、参数校验与错误反馈。
 */
/// <reference types="node" />
import fs from 'node:fs'
import path from 'node:path'

import { beforeEach, describe, expect, it, vi } from 'vitest'

const m = vi.hoisted(() => ({
  push: vi.fn(),
  warning: vi.fn(),
  info: vi.fn(),
  unlockCalls: 0,
}))

vi.mock('../router', () => ({ router: { push: m.push } }))
vi.mock('../i18n', () => ({
  t: (key: string) => key,
  LOCALES: [{ code: 'zh-CN' }, { code: 'en' }],
  setLocale: vi.fn(),
  useI18n: () => ({ currentLocale: { value: 'zh-CN' } }),
}))
vi.mock('../stores/toast', () => ({
  useToastStore: () => ({ warning: m.warning, info: m.info }),
}))
vi.mock('../composables/useCommandPalette', () => ({
  useCommandPalette: () => ({ open: vi.fn(), openWith: vi.fn(), close: vi.fn() }),
}))
vi.mock('../composables/useLayout', () => ({
  useLayout: () => ({
    isSidebarCollapsed: { value: false },
    isDesktopLyricsVisible: { value: false },
    isCoverAccentEnabled: { value: false },
    isNowPlayingOpen: { value: false },
    toggleSidebar: vi.fn(),
    togglePanelTab: vi.fn(),
    setPanelTab: vi.fn(),
    closePanel: vi.fn(),
    toggleDesktopLyrics: vi.fn(),
    setCoverAccent: vi.fn(),
    openNowPlaying: vi.fn(),
    closeNowPlaying: vi.fn(),
  }),
}))
vi.mock('../composables/useTheme', () => ({
  useTheme: () => ({ applyTheme: vi.fn(), toggleTheme: vi.fn() }),
}))
vi.mock('../features/equalizer', () => ({
  applyPreset: vi.fn(),
  resetEqualizer: vi.fn(),
  setBandGain: vi.fn(),
  setEqEnabled: vi.fn(),
  useEqualizerState: () => ({ config: { value: { enabled: false } } }),
}))
vi.mock('../stores/library', () => ({
  useLibraryStore: () => ({
    setKeyword: vi.fn(),
    refresh: vi.fn(),
    scan: vi.fn(),
    cancelScan: vi.fn(),
    toggleFavorite: vi.fn(),
  }),
}))
vi.mock('../stores/player', () => ({
  usePlayerStore: () => ({
    snapshot: {
      trackId: 'track-1', positionMs: 10_000, durationMs: 200_000,
      volume: 0.5, muted: false, rate: 1, mode: 'order',
    },
    resume: vi.fn(), pause: vi.fn(), toggle: vi.fn(), next: vi.fn(),
    previous: vi.fn(), stop: vi.fn(), seek: vi.fn(), setVolume: vi.fn(),
    setMuted: vi.fn(), setMode: vi.fn(), setRate: vi.fn(), cycleMode: vi.fn(),
    setSleepTimer: vi.fn(), cancelSleepTimer: vi.fn(),
  }),
}))
vi.mock('../stores/settings', () => ({
  useSettingsStore: () => ({ replaygain: { enabled: true }, setReplaygainEnabled: vi.fn() }),
}))
vi.mock('../stores/updater', () => ({
  useUpdaterStore: () => ({ manualCheck: vi.fn() }),
}))

import {
  COMMAND_GROUPS,
  LOCALE_CODES,
  SLASH_COMMANDS,
  findSlashCommand,
  formatUsage,
  groupSuggestions,
  hasCombinator,
  isActionableCommandLine,
  isSlashCommandInput,
  parseCommandLine,
  splitSegments,
  suggestSlashCommands,
  tokenize,
} from './commandCatalog'
import {
  isHiddenToolsUnlocked,
  resetHiddenToolsUnlockForTest,
} from './hiddenPages'
import { runSlashCommand } from './slashCommandRuntime'

const names = SLASH_COMMANDS.map((def) => def.name)

function firstParsed(raw: string) {
  const result = parseCommandLine(raw)
  expect(result.ok).toBe(true)
  if (!result.ok) throw new Error('unreachable')
  return result.invocations[0]?.parsed
}

describe('command catalog', () => {
  it('命令名、别名互不冲突，分组与用法齐全', () => {
    expect(new Set(names).size).toBe(names.length)
    const aliases = SLASH_COMMANDS.flatMap((def) => [...def.aliases])
    expect(aliases.every((alias) => !names.includes(alias))).toBe(true)
    expect(new Set(aliases).size).toBe(aliases.length)
    const groupIds = new Set(COMMAND_GROUPS.map((group) => group.id))
    for (const def of SLASH_COMMANDS) {
      expect(groupIds.has(def.group)).toBe(true)
      expect(def.command.startsWith('/')).toBe(true)
      expect(def.labelKey).toMatch(/^commands\.c[A-Z]/)
      expect(def.descriptionKey).toMatch(/^commands\.d[A-Z]/)
      expect(formatUsage(def).startsWith(def.command)).toBe(true)
    }
    expect(LOCALE_CODES).toContain('zh-CN')
  })

  it('导航命令覆盖全部设置页签，隐藏页带解锁标记', () => {
    const paths = SLASH_COMMANDS.filter((d) => d.action.kind === 'navigate').map(
      (d) => (d.action.kind === 'navigate' ? d.action.path : ''),
    )
    for (const tab of [
      'appearance', 'playback', 'library', 'lyrics', 'report', 'lab', 'update', 'about',
    ]) {
      expect(paths).toContain(`/settings/${tab}`)
    }
    // 转换入口总开关关闭：/tools 不注册，浏览全部命令时也不会暴露
    expect(findSlashCommand('tools')).toBeUndefined()
  })

  it('输入形态、精确查找与别名大小写不敏感', () => {
    expect(isSlashCommandInput('  /SETTINGS')).toBe(true)
    expect(isSlashCommandInput('tools')).toBe(false)
    expect(findSlashCommand('/SETTINGS')?.name).toBe('settings')
    expect(findSlashCommand('v')?.name).toBe('vol')
    expect(findSlashCommand('?')?.name).toBe('help')
    expect(findSlashCommand('!!')?.name).toBe('!')
    expect(findSlashCommand('/tool')).toBeUndefined()
  })
})

describe('command line grammar', () => {
  it('组合分隔符不切开引号内的内容', () => {
    expect(splitSegments('/theme dark && /vol 40')).toEqual(['/theme dark', '/vol 40'])
    expect(splitSegments('/pause; /next')).toEqual(['/pause', '/next'])
    expect(splitSegments('/search "A && B"')).toEqual(['/search "A && B"'])
    expect(hasCombinator('/play && /pause')).toBe(true)
    expect(hasCombinator('/play')).toBe(false)
    expect(tokenize('/search "Dark Side of the Moon"')).toEqual([
      '/search', 'Dark Side of the Moon',
    ])
  })

  it('数值与相对参数', () => {
    expect(firstParsed('/vol 50')).toMatchObject({ number: 0.5 })
    expect(firstParsed('/VOL +10')).toMatchObject({ number: 0.1, relative: true })
    expect(firstParsed('/vol -20')).toMatchObject({ number: -0.2, relative: true })
    expect(firstParsed('/rate 1.5')).toMatchObject({ number: 1.5 })
  })

  it('时间参数支持分秒、相对秒与百分比', () => {
    expect(firstParsed('/seek 2:30')).toMatchObject({ number: 150 })
    expect(firstParsed('/seek 90s')).toMatchObject({ number: 90 })
    expect(firstParsed('/seek -15')).toMatchObject({ number: -15, relative: true })
    expect(firstParsed('/seek 50%')).toMatchObject({ number: 0.5, percent: true })
  })

  it('枚举、开关与预设参数', () => {
    expect(firstParsed('/mode shuffle')).toMatchObject({ mode: 'shuffle' })
    expect(firstParsed('/mode 随机')).toMatchObject({ mode: 'shuffle' })
    expect(firstParsed('/mode')?.mode).toBeUndefined()
    expect(firstParsed('/theme dark')).toMatchObject({ theme: 'dark' })
    expect(firstParsed('/theme')).toMatchObject({ theme: 'toggle' })
    expect(firstParsed('/lang zh-CN')).toMatchObject({ locale: 'zh-CN' })
    expect(firstParsed('/lang toggle')).toMatchObject({ locale: 'toggle' })
    expect(firstParsed('/eq rock')).toMatchObject({ preset: 'rock' })
    expect(firstParsed('/eq off')).toMatchObject({ preset: 'off' })
    expect(firstParsed('/mute on')).toMatchObject({ switch: 'on' })
    expect(firstParsed('/mute')).toMatchObject({ switch: 'toggle' })
    expect(firstParsed('/panel queue')).toMatchObject({ panel: 'queue' })
    expect(firstParsed('/sleep 30')).toMatchObject({ sleep: 30 })
    expect(firstParsed('/sleep off')).toMatchObject({ sleep: 'off' })
    expect(firstParsed('/sleep eot')).toMatchObject({ sleep: 'eot' })
  })

  it('文本、双参与路径参数', () => {
    expect(firstParsed('/search "Dark Side"')).toMatchObject({ text: 'Dark Side' })
    expect(firstParsed('/eq-band 3 -4.5')).toMatchObject({ band: 3, db: -4.5 })
    expect(firstParsed('/goto /settings/appearance')).toMatchObject({
      text: '/settings/appearance',
    })
  })

  it('非法参数与多余参数一律拒绝', () => {
    const invalid = [
      '/vol abc', '/vol 200', '/rate 9', '/rate 0.1', '/mode bad', '/eq nope',
      '/seek abc', '/seek 3:99', '/eq-band 11 0', '/eq-band 2 30',
      '/goto relative', '/main extra', '/search', '/sleep -3', '/panel nope',
    ]
    for (const raw of invalid) {
      const result = parseCommandLine(raw)
      expect(result.ok, raw).toBe(false)
      if (!result.ok) expect(result.kind, raw).toBe('invalid')
    }
  })

  it('组合命令按序解析；裸 / 与未知输入分别处理', () => {
    const combo = parseCommandLine('/theme dark && /vol 40 && /play')
    expect(combo.ok).toBe(true)
    if (combo.ok) {
      expect(combo.invocations.map((inv) => inv.def.name)).toEqual(['theme', 'vol', 'play'])
    }
    expect(parseCommandLine('/pause; /next').ok).toBe(true)
    const browse = parseCommandLine('/')
    expect(browse.ok).toBe(true)
    if (browse.ok) expect(browse.invocations).toHaveLength(0)
    expect(parseCommandLine('/xyz123')).toMatchObject({ ok: false, kind: 'unknown' })
    expect(parseCommandLine('hello')).toMatchObject({ ok: false, kind: 'not-command' })
  })

  it('建议按前缀 / 别名 / 关键词过滤，分组顺序固定', () => {
    expect(suggestSlashCommands('/')).toHaveLength(SLASH_COMMANDS.length)
    expect(suggestSlashCommands('/v').map((d) => d.name)).toContain('vol')
    expect(suggestSlashCommands('/深色').map((d) => d.name)).toContain('theme')
    expect(suggestSlashCommands('tools')).toEqual([])
    // 转换相关关键词也不应命中任何命令，避免普通用户浏览命令时发现该功能
    expect(suggestSlashCommands('/转换')).toEqual([])
    expect(suggestSlashCommands('/converter')).toEqual([])
    const groups = groupSuggestions(suggestSlashCommands('/'))
    expect(groups.map((g) => g.id)).toEqual(COMMAND_GROUPS.map((g) => g.id))
    expect(groups.reduce((sum, g) => sum + g.items.length, 0)).toBe(SLASH_COMMANDS.length)
  })

  it('可判定整行是否应作为命令执行', () => {
    expect(isActionableCommandLine('/vol 50')).toBe(true)
    expect(isActionableCommandLine('/play && /pause')).toBe(true)
    expect(isActionableCommandLine('/')).toBe(false)
    expect(isActionableCommandLine('/tool')).toBe(false)
  })
})

describe('command runtime', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    resetHiddenToolsUnlockForTest()
  })

  it('/! 在没有历史时给出提示', () => {
    expect(runSlashCommand('/!')).toBe('executed')
    expect(m.warning).toHaveBeenCalled()
  })

  it('/tools 命令未注册，无法解锁或跳转到隐藏工具页', () => {
    expect(isHiddenToolsUnlocked()).toBe(false)
    runSlashCommand('/TOOLS')
    expect(isHiddenToolsUnlocked()).toBe(false)
    expect(m.push).not.toHaveBeenCalledWith('/settings/tools')
  })

  it('普通导航命令不解锁隐藏页', () => {
    expect(runSlashCommand('/main')).toBe('executed')
    expect(m.push).toHaveBeenCalledWith('/songs')
    expect(isHiddenToolsUnlocked()).toBe(false)
  })

  it('组合命令、浏览态、未知命令与参数错误反馈', () => {
    expect(runSlashCommand('/main && /pause')).toBe('executed')
    expect(m.push).toHaveBeenCalledWith('/songs')
    expect(runSlashCommand('/')).toBe('browse')
    expect(runSlashCommand('/xyz123')).toBe('unknown')
    expect(runSlashCommand('/vol abc')).toBe('invalid')
    expect(m.warning).toHaveBeenCalledTimes(2)
  })
})

/** 递归收集嵌套资源中的叶子键路径，用于比对三份资源的完整键集合 */
function leafKeys(value: unknown, prefix = ''): string[] {
  if (value === null || typeof value !== 'object') return prefix ? [prefix] : []
  return Object.entries(value as Record<string, unknown>).flatMap(([key, child]) =>
    leafKeys(child, prefix ? `${prefix}.${key}` : key),
  )
}

describe('command locale resources', () => {
  it('三份语言资源全量键集合一致，且覆盖全部命令文案', () => {
    const files = ['zh-CN.json', 'en.json', 'en-US.json']
    const resources = files.map((file) => {
      // en-US 为只读历史残本，已从 public 移出以免随包分发；仅测试 parity。
      const dir = file === 'en-US.json' ? 'src/i18n/legacy' : 'public/locales'
      return JSON.parse(
        fs.readFileSync(path.join(process.cwd(), dir, file), 'utf8'),
      ) as Record<string, unknown>
    })
    resources.forEach((json, index) => {
      expect(json.commands, `${files[index]} 缺少 commands`).toBeDefined()
    })
    // 旧断言只比对 commands 这一层，en-US.json 曾缺 130 个键仍能通过，
    // 导致英文界面缺键回落中文。这里改为全量键路径比对，防止再次漂移。
    const fullKeySets = resources.map((json) => leafKeys(json).sort())
    expect(fullKeySets[1]).toEqual(fullKeySets[0])
    expect(fullKeySets[2]).toEqual(fullKeySets[0])

    const keySets = resources.map(
      (json) => Object.keys((json.commands ?? {}) as Record<string, string>).sort(),
    )
    for (const def of SLASH_COMMANDS) {
      expect(keySets[0]).toContain(def.labelKey.replace('commands.', ''))
      expect(keySets[0]).toContain(def.descriptionKey.replace('commands.', ''))
    }
    for (const group of COMMAND_GROUPS) {
      expect(keySets[0]).toContain(group.labelKey.replace('commands.', ''))
    }
    for (const key of ['unknown', 'unknownHint', 'invalid', 'errUsage', 'noReplay']) {
      expect(keySets[0]).toContain(key)
    }
  })

  it('输入框占位文案不再提示命令入口', () => {
    const zh = JSON.parse(
      fs.readFileSync(path.join(process.cwd(), 'public/locales/zh-CN.json'), 'utf8'),
    ) as { commands: Record<string, string> }
    expect(zh.commands.searchPlaceholder).toBe('搜索曲目 / 专辑 / 歌手')
  })
})

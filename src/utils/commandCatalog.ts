/**
 * 斜杠命令表与命令行语法（纯逻辑层）。
 *
 * 本文件不 import router / Pinia / DOM，便于单测与复用。实际动作由
 * slashCommandRuntime.ts 依据 action 分派执行。
 *
 * 语法约定：
 *  - 命令统一小写、以 `/` 开头；大小写不敏感；别名与主命令等价；
 *  - 参数用空格分隔，支持 `"` / `'` 包裹含空格的文本；
 *  - `&&` 或 `;` 串联多条命令，按序执行，任一段失败即中止；
 *  - 相对参数用 `+` / `-`，百分比用 `%`，时间支持 `2:30` / `90` / `90s`；
 *  - 开关统一 `on` / `off` / `toggle`，省略时按 toggle 处理；
 *  - 裸 `/` 表示浏览全部命令，不执行任何动作。
 */
import { CONVERTER_UI_ENABLED } from './hiddenPages' // 纯常量模块，不引入 router / store

export type CommandGroup =
  | 'navigation'
  | 'playback'
  | 'view'
  | 'audio'
  | 'library'
  | 'system'
  | 'meta'

export interface CommandGroupMeta {
  id: CommandGroup
  labelKey: string
}

export const COMMAND_GROUPS: readonly CommandGroupMeta[] = [
  { id: 'navigation', labelKey: 'commands.groupNavigation' },
  { id: 'playback', labelKey: 'commands.groupPlayback' },
  { id: 'view', labelKey: 'commands.groupView' },
  { id: 'audio', labelKey: 'commands.groupAudio' },
  { id: 'library', labelKey: 'commands.groupLibrary' },
  { id: 'system', labelKey: 'commands.groupSystem' },
  { id: 'meta', labelKey: 'commands.groupMeta' },
]

export type ArgKind =
  | 'none'
  | 'percent'
  | 'time'
  | 'rate'
  | 'mode'
  | 'sleep'
  | 'theme'
  | 'locale'
  | 'eq'
  | 'switch'
  | 'panel'
  | 'text'
  | 'eq-band'
  | 'path'

export interface ArgSpec {
  kind: ArgKind
  /** 省略参数时按默认动作处理（toggle / cycle） */
  optional?: boolean
  /** 覆盖用法提示中的占位符 */
  placeholder?: string
}

export type CommandAction =
  | { kind: 'navigate'; path: string; unlock?: boolean }
  | {
      kind: 'player'
      op:
        | 'play'
        | 'pause'
        | 'toggle'
        | 'next'
        | 'prev'
        | 'stop'
        | 'seek'
        | 'volume'
        | 'mute'
        | 'rate'
        | 'ab'
        | 'mode'
        | 'sleep'
        | 'favorite'
    }
  | {
      kind: 'layout'
      op:
        | 'sidebar'
        | 'panel'
        | 'panel-lyrics'
        | 'panel-queue'
        | 'desktop-lyrics'
        | 'nowplaying'
        | 'cover-accent'
    }
  | { kind: 'appearance'; op: 'theme' | 'locale' }
  | { kind: 'audio'; op: 'eq' | 'eq-band' | 'replaygain' }
  | { kind: 'library'; op: 'search' | 'filter' | 'refresh' | 'scan' | 'scan-cancel' }
  | { kind: 'system'; op: 'check' | 'goto' | 'palette' }
  | { kind: 'meta'; op: 'help' | 'replay' }

export interface SlashCommand {
  /** 不含前导斜杠的小写命令名 */
  name: string
  /** 含前导斜杠，便于直接展示与执行 */
  command: string
  group: CommandGroup
  labelKey: string
  descriptionKey: string
  arg: ArgSpec
  action: CommandAction
  aliases: readonly string[]
  /** 额外检索词，让建议浮层可通过用途反查命令 */
  keywords: readonly string[]
}

interface RawDef {
  key: string
  name: string
  group: CommandGroup
  action: CommandAction
  arg?: ArgSpec
  aliases?: readonly string[]
  keywords?: readonly string[]
}

function build(defs: readonly RawDef[]): readonly SlashCommand[] {
  return defs.map((d) => ({
    name: d.name,
    command: `/${d.name}`,
    group: d.group,
    labelKey: `commands.c${d.key}`,
    descriptionKey: `commands.d${d.key}`,
    arg: d.arg ?? { kind: 'none' },
    action: d.action,
    aliases: d.aliases ?? [],
    keywords: d.keywords ?? [],
  }))
}

/** 与 features/equalizer.ts 的 EQ_PRESETS 键保持一致 */
export const EQ_PRESET_IDS: readonly string[] = [
  'flat', 'rock', 'pop', 'jazz', 'classical', 'vocal', 'bass', 'electronic', 'metal',
  'piano', 'acoustic', 'treble', 'speech', 'game', 'movie', 'relax', 'car',
]

/** 与 i18n/index.ts 的 LOCALES 保持一致 */
export const LOCALE_CODES: readonly string[] = ['zh-CN', 'en']

const nav = (path: string, unlock?: boolean): CommandAction => ({
  kind: 'navigate',
  path,
  ...(unlock ? { unlock: true } : {}),
})

export const SLASH_COMMANDS: readonly SlashCommand[] = build([
  // ---- navigation：与路由、设置页签一一对应 ----
  { key: 'Main', name: 'main', group: 'navigation', aliases: ['home'], keywords: ['主页', 'home'], action: nav('/songs') },
  { key: 'Songs', name: 'songs', group: 'navigation', action: nav('/songs') },
  { key: 'Recent', name: 'recent', group: 'navigation', action: nav('/recent') },
  { key: 'Favorites', name: 'favorites', group: 'navigation', aliases: ['likes'], action: nav('/favorites') },
  { key: 'Artists', name: 'artists', group: 'navigation', action: nav('/artists') },
  { key: 'Albums', name: 'albums', group: 'navigation', action: nav('/albums') },
  { key: 'Cue', name: 'cue', group: 'navigation', action: nav('/cue') },
  { key: 'Playlists', name: 'playlists', group: 'navigation', action: nav('/playlists') },
  { key: 'Stats', name: 'stats', group: 'navigation', keywords: ['收听报告', 'report'], action: nav('/stats') },
  { key: 'Report', name: 'report', group: 'navigation', keywords: ['统计', 'stats'], action: nav('/settings/report') },
  { key: 'Settings', name: 'settings', group: 'navigation', aliases: ['config'], action: nav('/settings') },
  { key: 'Appearance', name: 'appearance', group: 'navigation', keywords: ['主题', 'theme'], action: nav('/settings/appearance') },
  { key: 'Playback', name: 'playback', group: 'navigation', action: nav('/settings/playback') },
  { key: 'Library', name: 'library', group: 'navigation', keywords: ['媒体库', '扫描', 'scan'], action: nav('/settings/library') },
  { key: 'Lyrics', name: 'lyrics', group: 'navigation', action: nav('/settings/lyrics') },
  { key: 'Lab', name: 'lab', group: 'navigation', keywords: ['高级功能', 'advanced', '实验室'], action: nav('/settings/lab') },
  { key: 'Update', name: 'update', group: 'navigation', keywords: ['升级', 'upgrade'], action: nav('/settings/update') },
  { key: 'About', name: 'about', group: 'navigation', action: nav('/settings/about') },
  // 格式转换 / 分轨导出的入口默认不注册（CONVERTER_UI_ENABLED=false），这样在
  // 「输入 / 浏览全部命令」或 Ctrl+K 命令面板里都不会出现「工具（隐藏）」。
  // 命令定义完整保留：以后把该常量改为 true 即可恢复，无需重写任何实现。
  ...(CONVERTER_UI_ENABLED
    ? [{
        key: 'Tools', name: 'tools', group: 'navigation',
        keywords: ['转换', 'converter'], action: nav('/settings/tools', true),
      } satisfies RawDef]
    : []),

  // ---- playback：播放控制与播放参数 ----
  { key: 'Play', name: 'play', group: 'playback', aliases: ['resume'], action: { kind: 'player', op: 'play' } },
  { key: 'Pause', name: 'pause', group: 'playback', action: { kind: 'player', op: 'pause' } },
  { key: 'Toggle', name: 'toggle', group: 'playback', aliases: ['pp'], keywords: ['播放暂停'], action: { kind: 'player', op: 'toggle' } },
  { key: 'Next', name: 'next', group: 'playback', aliases: ['n'], action: { kind: 'player', op: 'next' } },
  { key: 'Prev', name: 'prev', group: 'playback', aliases: ['b', 'previous'], action: { kind: 'player', op: 'prev' } },
  { key: 'Stop', name: 'stop', group: 'playback', action: { kind: 'player', op: 'stop' } },
  { key: 'Seek', name: 'seek', group: 'playback', arg: { kind: 'time' }, keywords: ['跳转', '进度'], action: { kind: 'player', op: 'seek' } },
  { key: 'Vol', name: 'vol', group: 'playback', aliases: ['v', 'volume'], arg: { kind: 'percent' }, action: { kind: 'player', op: 'volume' } },
  { key: 'Mute', name: 'mute', group: 'playback', arg: { kind: 'switch', optional: true }, action: { kind: 'player', op: 'mute' } },
  { key: 'Rate', name: 'rate', group: 'playback', arg: { kind: 'rate' }, keywords: ['倍速'], action: { kind: 'player', op: 'rate' } },
  { key: 'AbLoop', name: 'ab', group: 'playback', arg: { kind: 'text' }, action: { kind: 'player', op: 'ab' } },
  { key: 'Mode', name: 'mode', group: 'playback', arg: { kind: 'mode', optional: true }, keywords: ['随机', '循环'], action: { kind: 'player', op: 'mode' } },
  { key: 'Sleep', name: 'sleep', group: 'playback', arg: { kind: 'sleep' }, keywords: ['定时'], action: { kind: 'player', op: 'sleep' } },
  { key: 'Fav', name: 'fav', group: 'playback', keywords: ['喜欢', '收藏'], action: { kind: 'player', op: 'favorite' } },

  // ---- view：窗口布局与外观 ----
  { key: 'Sidebar', name: 'sidebar', group: 'view', arg: { kind: 'switch', optional: true }, action: { kind: 'layout', op: 'sidebar' } },
  { key: 'Panel', name: 'panel', group: 'view', arg: { kind: 'panel' }, action: { kind: 'layout', op: 'panel' } },
  { key: 'PanelLyrics', name: 'panel-lyrics', group: 'view', keywords: ['歌词面板'], action: { kind: 'layout', op: 'panel-lyrics' } },
  { key: 'PanelQueue', name: 'panel-queue', group: 'view', keywords: ['队列面板'], action: { kind: 'layout', op: 'panel-queue' } },
  { key: 'DesktopLyrics', name: 'desktop-lyrics', group: 'view', arg: { kind: 'switch', optional: true }, action: { kind: 'layout', op: 'desktop-lyrics' } },
  { key: 'Nowplaying', name: 'nowplaying', group: 'view', arg: { kind: 'switch', optional: true }, keywords: ['封面', '全屏'], action: { kind: 'layout', op: 'nowplaying' } },
  { key: 'CoverAccent', name: 'cover-accent', group: 'view', arg: { kind: 'switch', optional: true }, keywords: ['取色'], action: { kind: 'layout', op: 'cover-accent' } },
  { key: 'Theme', name: 'theme', group: 'view', arg: { kind: 'theme', optional: true }, keywords: ['深色', '浅色', 'dark', 'light'], action: { kind: 'appearance', op: 'theme' } },
  { key: 'Palette', name: 'palette', group: 'view', aliases: ['cmd'], keywords: ['命令面板'], action: { kind: 'system', op: 'palette' } },

  // ---- audio：均衡器与音频选项 ----
  { key: 'Eq', name: 'eq', group: 'audio', arg: { kind: 'eq' }, keywords: ['均衡器', 'equalizer', '音效'], action: { kind: 'audio', op: 'eq' } },
  { key: 'EqBand', name: 'eq-band', group: 'audio', arg: { kind: 'eq-band' }, action: { kind: 'audio', op: 'eq-band' } },
  { key: 'Lang', name: 'lang', group: 'audio', aliases: ['locale'], arg: { kind: 'locale' }, keywords: ['语言', 'language'], action: { kind: 'appearance', op: 'locale' } },
  { key: 'Replaygain', name: 'replaygain', group: 'audio', arg: { kind: 'switch' }, keywords: ['音量归一化'], action: { kind: 'audio', op: 'replaygain' } },

  // ---- library：检索与曲库维护 ----
  { key: 'Search', name: 'search', group: 'library', aliases: ['s'], arg: { kind: 'text' }, keywords: ['搜索', 'find'], action: { kind: 'library', op: 'search' } },
  { key: 'Filter', name: 'filter', group: 'library', arg: { kind: 'text' }, keywords: ['筛选'], action: { kind: 'library', op: 'filter' } },
  { key: 'Refresh', name: 'refresh', group: 'library', action: { kind: 'library', op: 'refresh' } },
  { key: 'Scan', name: 'scan', group: 'library', keywords: ['扫描'], action: { kind: 'library', op: 'scan' } },
  { key: 'ScanCancel', name: 'scan-cancel', group: 'library', action: { kind: 'library', op: 'scan-cancel' } },

  // ---- system：更新与进阶路由 ----
  { key: 'Check', name: 'check', group: 'system', keywords: ['检查更新', 'upgrade'], action: { kind: 'system', op: 'check' } },
  { key: 'Goto', name: 'goto', group: 'system', arg: { kind: 'path' }, keywords: ['直达', 'route'], action: { kind: 'system', op: 'goto' } },

  // ---- meta：命令系统自身 ----
  { key: 'Help', name: 'help', group: 'meta', aliases: ['?'], keywords: ['帮助', '列表', 'list'], action: { kind: 'meta', op: 'help' } },
  { key: 'Replay', name: '!', group: 'meta', aliases: ['!!'], keywords: ['重放', 'repeat'], action: { kind: 'meta', op: 'replay' } },
])

const ARG_PLACEHOLDERS: Record<ArgKind, string> = {
  none: '',
  percent: '<0-100|±n>',
  time: '<2:30|±秒|50%>',
  rate: '<0.25-4>',
  mode: '<order|repeat-all|repeat-one|shuffle>',
  sleep: '<分钟|off|eot>',
  theme: '<dark|light|toggle>',
  locale: '<zh-CN|en|toggle>',
  eq: '<预设|on|off|reset>',
  switch: '<on|off|toggle>',
  panel: '<lyrics|queue|info|off>',
  text: '<内容>',
  'eq-band': '<1-10> <-12~12dB>',
  path: '</路径>',
}

export function formatUsage(def: SlashCommand): string {
  const placeholder = def.arg.placeholder ?? ARG_PLACEHOLDERS[def.arg.kind]
  return placeholder ? `${def.command} ${placeholder}` : def.command
}

/** 是否为命令输入形态（供输入框与命令面板判断是否展示建议） */
export function isSlashCommandInput(raw: string): boolean {
  return raw.trimStart().startsWith('/')
}

/** 精确查找命令名或别名（不含前导斜杠也可） */
export function findSlashCommand(nameOrRaw: string): SlashCommand | undefined {
  const key = nameOrRaw.trim().toLowerCase().replace(/^\//, '')
  if (!key) return undefined
  return SLASH_COMMANDS.find(
    (def) => def.name === key || def.aliases.some((alias) => alias === key),
  )
}

/** 按 `&&` / `;` 切分组合命令；引号内的分隔符不生效 */
export function splitSegments(input: string): string[] {
  const parts: string[] = []
  let buffer = ''
  let quote: '"' | "'" | null = null
  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i] ?? ''
    if (quote) {
      buffer += ch
      if (ch === quote) quote = null
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      buffer += ch
      continue
    }
    if (ch === ';') {
      parts.push(buffer)
      buffer = ''
      continue
    }
    if (ch === '&' && input[i + 1] === '&') {
      parts.push(buffer)
      buffer = ''
      i += 1
      continue
    }
    buffer += ch
  }
  if (buffer.trim()) parts.push(buffer)
  return parts.map((part) => part.trim()).filter(Boolean)
}

/** 按空白分词，保留引号内的空格并去掉引号 */
export function tokenize(segment: string): string[] {
  const result: string[] = []
  let buffer = ''
  let quote: '"' | "'" | null = null
  let started = false
  for (const ch of segment) {
    if (quote) {
      if (ch === quote) quote = null
      else buffer += ch
      started = true
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      started = true
      continue
    }
    if (/\s/.test(ch)) {
      if (started) {
        result.push(buffer)
        buffer = ''
        started = false
      }
      continue
    }
    buffer += ch
    started = true
  }
  if (started) result.push(buffer)
  return result
}

export function hasCombinator(raw: string): boolean {
  return splitSegments(raw).length > 1
}

/** 该输入是否应作为完整命令执行（而非建议浏览态） */
export function isActionableCommandLine(raw: string): boolean {
  if (!isSlashCommandInput(raw)) return false
  if (hasCombinator(raw)) return true
  const head = tokenize(raw.trim())[0] ?? ''
  return head.startsWith('/') && findSlashCommand(head.slice(1)) !== undefined
}

export interface ParsedArg {
  number?: number
  text?: string
  relative?: boolean
  percent?: boolean
  switch?: 'on' | 'off' | 'toggle'
  mode?: string
  sleep?: 'off' | 'eot' | number
  theme?: string
  locale?: string
  preset?: string
  panel?: string
  band?: number
  db?: number
}

export interface CommandInvocation {
  def: SlashCommand
  raw: string
  args: string[]
  parsed: ParsedArg
}

export type ParseResult =
  | { ok: true; invocations: CommandInvocation[] }
  | { ok: false; kind: 'not-command' | 'unknown' | 'invalid'; input: string; def?: SlashCommand }

const MODE_ALIASES: Record<string, string> = {
  order: 'order', '顺序': 'order', sequential: 'order',
  'repeat-all': 'repeat-all', loop: 'repeat-all', '列表循环': 'repeat-all', all: 'repeat-all',
  'repeat-one': 'repeat-one', one: 'repeat-one', '单曲': 'repeat-one', single: 'repeat-one',
  shuffle: 'shuffle', random: 'shuffle', '随机': 'shuffle',
}

const SWITCH_ALIASES: Record<string, 'on' | 'off' | 'toggle'> = {
  on: 'on', true: 'on', '1': 'on', '开': 'on', enable: 'on',
  off: 'off', false: 'off', '0': 'off', '关': 'off', disable: 'off',
  toggle: 'toggle', '切换': 'toggle', flip: 'toggle',
}

const PANEL_ALIASES: Record<string, string> = {
  lyrics: 'lyrics', '歌词': 'lyrics',
  queue: 'queue', '队列': 'queue',
  info: 'info', '信息': 'info',
  off: 'off', close: 'off', '关闭': 'off',
}

function parseDuration(raw: string): number | null {
  if (/^\d+(\.\d+)?s$/i.test(raw)) return Number(raw.slice(0, -1))
  const colon = /^(\d+):([0-5]?\d)$/.exec(raw)
  if (colon) return Number(colon[1]) * 60 + Number(colon[2])
  if (/^\d+(\.\d+)?$/.test(raw)) return Number(raw)
  return null
}

function parseArg(def: SlashCommand, args: string[]): { ok: true; parsed: ParsedArg } | { ok: false } {
  const fail = (): { ok: false } => ({ ok: false })
  const first = args[0] ?? ''
  const lower = first.toLowerCase()

  switch (def.arg.kind) {
    case 'none':
      return args.length === 0 ? { ok: true, parsed: {} } : fail()

    case 'percent': {
      if (args.length !== 1) return fail()
      const m = /^([+-])?(\d+(?:\.\d+)?)(%)?$/.exec(first)
      if (!m) return fail()
      const magnitude = Number(m[2])
      if (magnitude > 100) return fail()
      if (m[1]) {
        return {
          ok: true,
          parsed: { number: (m[1] === '-' ? -magnitude : magnitude) / 100, relative: true },
        }
      }
      return { ok: true, parsed: { number: magnitude / 100 } }
    }

    case 'time': {
      if (args.length !== 1) return fail()
      if (/^\d+(\.\d+)?%$/.test(first)) {
        return { ok: true, parsed: { number: Number(first.slice(0, -1)) / 100, percent: true } }
      }
      const sign = first.startsWith('+') ? 1 : first.startsWith('-') ? -1 : 0
      const seconds = parseDuration(sign ? first.slice(1) : first)
      if (seconds === null || !Number.isFinite(seconds)) return fail()
      return {
        ok: true,
        parsed: {
          number: sign ? sign * seconds : seconds,
          relative: sign !== 0,
        },
      }
    }

    case 'rate': {
      if (args.length !== 1) return fail()
      const value = Number(first)
      if (!Number.isFinite(value) || value < 0.25 || value > 4) return fail()
      return { ok: true, parsed: { number: value } }
    }

    case 'mode': {
      if (args.length === 0) {
        return def.arg.optional ? { ok: true, parsed: {} } : fail()
      }
      if (args.length !== 1) return fail()
      const mode = MODE_ALIASES[lower]
      return mode ? { ok: true, parsed: { mode } } : fail()
    }

    case 'sleep': {
      if (args.length !== 1) return fail()
      if (lower === 'off' || lower === 'cancel' || lower === '取消') {
        return { ok: true, parsed: { sleep: 'off' } }
      }
      if (lower === 'eot' || lower === 'end' || lower === '播完') {
        return { ok: true, parsed: { sleep: 'eot' } }
      }
      const minutes = Number(first)
      if (!Number.isFinite(minutes) || minutes <= 0 || minutes > 600) return fail()
      return { ok: true, parsed: { sleep: minutes } }
    }

    case 'theme': {
      if (args.length === 0) {
        return def.arg.optional ? { ok: true, parsed: { theme: 'toggle' } } : fail()
      }
      if (args.length !== 1) return fail()
      const theme =
        lower === 'dark' || lower === '深色' ? 'dark'
        : lower === 'light' || lower === '浅色' ? 'light'
        : lower === 'toggle' || lower === '切换' ? 'toggle'
        : null
      return theme ? { ok: true, parsed: { theme } } : fail()
    }

    case 'locale': {
      if (args.length !== 1) return fail()
      if (lower === 'toggle' || lower === '切换') {
        return { ok: true, parsed: { locale: 'toggle' } }
      }
      const code =
        lower === 'zh' || lower === 'zh-cn' || lower === 'cn' || lower === '中文' ? 'zh-CN'
        : lower === 'en' || lower === 'en-us' || lower === 'english' ? 'en'
        : null
      return code ? { ok: true, parsed: { locale: code } } : fail()
    }

    case 'eq': {
      if (args.length !== 1) return fail()
      if (lower === 'on' || lower === 'off' || lower === 'reset' || lower === 'toggle') {
        return { ok: true, parsed: { preset: lower } }
      }
      return EQ_PRESET_IDS.includes(lower) ? { ok: true, parsed: { preset: lower } } : fail()
    }

    case 'switch': {
      if (args.length === 0) {
        return def.arg.optional ? { ok: true, parsed: { switch: 'toggle' } } : fail()
      }
      if (args.length !== 1) return fail()
      const value = SWITCH_ALIASES[lower]
      return value ? { ok: true, parsed: { switch: value } } : fail()
    }

    case 'panel': {
      if (args.length !== 1) return fail()
      const panel = PANEL_ALIASES[lower]
      return panel ? { ok: true, parsed: { panel } } : fail()
    }

    case 'text': {
      const text = args.join(' ').trim()
      return text ? { ok: true, parsed: { text } } : fail()
    }

    case 'eq-band': {
      if (args.length !== 2) return fail()
      const band = Number(args[0])
      const db = Number(args[1])
      if (!Number.isInteger(band) || band < 1 || band > 10) return fail()
      if (!Number.isFinite(db) || db < -12 || db > 12) return fail()
      return { ok: true, parsed: { band, db } }
    }

    case 'path': {
      const path = args.join(' ').trim()
      return path.startsWith('/') && !path.startsWith('//') ? { ok: true, parsed: { text: path } } : fail()
    }

    default:
      return fail()
  }
}

/** 解析整行输入（支持组合命令），不执行任何副作用 */
export function parseCommandLine(raw: string): ParseResult {
  if (!isSlashCommandInput(raw)) return { ok: false, kind: 'not-command', input: raw }
  const trimmed = raw.trim()
  if (trimmed === '/') return { ok: true, invocations: [] }

  const invocations: CommandInvocation[] = []
  for (const segment of splitSegments(trimmed)) {
    const tokens = tokenize(segment)
    const head = tokens[0] ?? ''
    if (!head.startsWith('/')) return { ok: false, kind: 'unknown', input: segment }
    const def = findSlashCommand(head.slice(1))
    if (!def) return { ok: false, kind: 'unknown', input: segment }
    const args = tokens.slice(1)
    const result = parseArg(def, args)
    if (!result.ok) return { ok: false, kind: 'invalid', input: segment, def }
    invocations.push({ def, raw: segment, args, parsed: result.parsed })
  }
  return { ok: true, invocations }
}

/** 建议按前缀 / 别名 / 关键词过滤；组合输入只匹配最后一段 */
export function suggestSlashCommands(raw: string): SlashCommand[] {
  if (!isSlashCommandInput(raw)) return []
  const tail = splitSegments(raw.trim()).pop() ?? '/'
  const head = (tokenize(tail)[0] ?? '/').toLowerCase()
  const prefix = head.startsWith('/') ? head.slice(1) : head
  if (!prefix) return [...SLASH_COMMANDS]
  return SLASH_COMMANDS.filter(
    (def) =>
      def.name.startsWith(prefix) ||
      def.aliases.some((alias) => alias.startsWith(prefix)) ||
      def.keywords.some((word) => word.toLowerCase().includes(prefix)),
  )
}

export interface CommandSuggestionGroup {
  id: CommandGroup
  labelKey: string
  items: SlashCommand[]
}

/** 把扁平建议按固定分组顺序整理，供两处输入界面渲染 */
export function groupSuggestions(
  commands: readonly SlashCommand[],
  limitPerGroup = 0,
): CommandSuggestionGroup[] {
  return COMMAND_GROUPS.map((group) => {
    const matched = commands.filter((def) => def.group === group.id)
    return {
      id: group.id,
      labelKey: group.labelKey,
      items: limitPerGroup > 0 ? matched.slice(0, limitPerGroup) : matched,
    }
  }).filter((group) => group.items.length > 0)
}

/**
 * 斜杠命令执行层：把 commandCatalog.ts 的解析结果映射为实际动作。
 *
 * 只暴露安全、可逆或幂等的动作；删除、重置、安装、卸载等破坏性操作不提供命令入口。
 * 长任务（扫描、检查更新）只做触发，进度与取消仍由原有界面承担。
 */
import {
  EQ_PRESET_IDS,
  formatUsage,
  hasCombinator,
  isSlashCommandInput,
  parseCommandLine,
  suggestSlashCommands,
  type CommandInvocation,
  type SlashCommand,
} from './commandCatalog'
import { HIDDEN_TOOLS_PATHS, unlockHiddenTools } from './hiddenPages'
import { LOCALES, setLocale, t, useI18n } from '../i18n'
import { router } from '../router'
import { useCommandPalette } from '../composables/useCommandPalette'
import { useLayout } from '../composables/useLayout'
import { useTheme } from '../composables/useTheme'
import {
  applyPreset,
  resetEqualizer,
  setBandGain,
  setEqEnabled,
  useEqualizerState,
} from '../features/equalizer'
import { useLibraryStore } from '../stores/library'
import { usePlayerStore } from '../stores/player'
import { useSettingsStore } from '../stores/settings'
import { useToastStore } from '../stores/toast'
import { useUpdaterStore } from '../stores/updater'

export type SlashCommandResult =
  | 'not-command'
  | 'executed'
  | 'unknown'
  | 'invalid'
  | 'browse'

/** 最近一次成功执行的命令，供 `/!` 重放 */
let lastCommand: string | null = null

export function getLastCommand(): string | null {
  return lastCommand
}

function applySwitch(current: boolean, mode?: 'on' | 'off' | 'toggle'): boolean {
  if (mode === 'on') return true
  if (mode === 'off') return false
  return !current
}

function executeNavigation(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'navigate') return
  // 必须先解锁再 push：router.beforeEach 会在同一次导航里检查隐藏页权限
  if (action.unlock) unlockHiddenTools()
  void router.push(action.path)
}

function executePlayer(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'player') return
  const player = usePlayerStore()
  const { parsed } = inv
  const snapshot = player.snapshot

  switch (action.op) {
    case 'play':
      void player.resume()
      break
    case 'pause':
      void player.pause()
      break
    case 'toggle':
      void player.toggle()
      break
    case 'next':
      void player.next()
      break
    case 'prev':
      void player.previous()
      break
    case 'stop':
      void player.stop()
      break
    case 'seek': {
      let positionMs: number
      if (parsed.percent) positionMs = snapshot.durationMs * (parsed.number ?? 0)
      else if (parsed.relative) positionMs = snapshot.positionMs + (parsed.number ?? 0) * 1000
      else positionMs = (parsed.number ?? 0) * 1000
      const upper = snapshot.durationMs > 0 ? snapshot.durationMs : Number.MAX_SAFE_INTEGER
      void player.seek(Math.max(0, Math.min(upper, positionMs)))
      break
    }
    case 'volume': {
      const volume = parsed.relative
        ? snapshot.volume + (parsed.number ?? 0)
        : (parsed.number ?? snapshot.volume)
      void player.setVolume(volume)
      break
    }
    case 'mute':
      void player.setMuted(applySwitch(snapshot.muted, parsed.switch))
      break
    case 'rate':
      void player.setRate(parsed.number ?? snapshot.rate)
      break
    case 'ab': {
      // /ab 10-90 设置 A=10s、B=90s；/ab off 关闭。秒 → 毫秒，边界校验在后端。
      const text = parsed.text?.trim().toLowerCase() ?? ''
      if (text === 'off' || text === 'cancel' || text === '关闭') {
        void player.setAbLoop(null)
        break
      }
      const match = text.match(/^(\d+(?:\.\d+)?)\s*[-:]\s*(\d+(?:\.\d+)?)$/)
      if (!match) break
      const a = Number(match[1]) * 1000
      const b = Number(match[2]) * 1000
      if (Number.isFinite(a) && Number.isFinite(b) && a < b) {
        void player.setAbLoop({ aMs: Math.round(a), bMs: Math.round(b) })
      }
      break
    }
    case 'mode':
      if (parsed.mode) void player.setMode(parsed.mode as typeof snapshot.mode)
      else void player.cycleMode()
      break
    case 'sleep':
      if (parsed.sleep === 'off') void player.cancelSleepTimer()
      else if (parsed.sleep === 'eot') void player.setSleepTimer(0, true)
      else if (typeof parsed.sleep === 'number') void player.setSleepTimer(parsed.sleep * 60_000)
      break
    case 'favorite':
      if (snapshot.trackId) void useLibraryStore().toggleFavorite(snapshot.trackId)
      break
  }
}

function executeLayout(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'layout') return
  const layout = useLayout()
  const { parsed } = inv

  switch (action.op) {
    case 'sidebar': {
      const current = layout.isSidebarCollapsed.value
      if (applySwitch(current, parsed.switch) !== current) layout.toggleSidebar()
      break
    }
    case 'panel': {
      const tab = parsed.panel
      if (tab === 'lyrics' || tab === 'queue' || tab === 'info') layout.setPanelTab(tab)
      else layout.closePanel()
      break
    }
    case 'panel-lyrics':
      layout.togglePanelTab('lyrics')
      break
    case 'panel-queue':
      layout.togglePanelTab('queue')
      break
    case 'desktop-lyrics': {
      const current = layout.isDesktopLyricsVisible.value
      if (applySwitch(current, parsed.switch) !== current) layout.toggleDesktopLyrics()
      break
    }
    case 'nowplaying': {
      const target = applySwitch(layout.isNowPlayingOpen.value, parsed.switch)
      if (target) layout.openNowPlaying()
      else layout.closeNowPlaying()
      break
    }
    case 'cover-accent':
      layout.setCoverAccent(applySwitch(layout.isCoverAccentEnabled.value, parsed.switch))
      break
  }
}

function executeAppearance(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'appearance') return
  const { parsed } = inv

  if (action.op === 'theme') {
    const theme = useTheme()
    if (parsed.theme === 'dark' || parsed.theme === 'light') theme.applyTheme(parsed.theme)
    else theme.toggleTheme()
    return
  }

  if (parsed.locale === 'toggle') {
    const { currentLocale } = useI18n()
    const index = LOCALES.findIndex((item) => item.code === currentLocale.value)
    const next = LOCALES[(index + 1) % LOCALES.length]
    if (next) void setLocale(next.code)
  } else if (parsed.locale) {
    void setLocale(parsed.locale)
  }
}

function executeAudio(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'audio') return
  const { parsed } = inv

  switch (action.op) {
    case 'eq': {
      const preset = parsed.preset ?? ''
      if (EQ_PRESET_IDS.includes(preset)) void applyPreset(preset)
      else if (preset === 'on') void setEqEnabled(true)
      else if (preset === 'off') void setEqEnabled(false)
      else if (preset === 'reset') void resetEqualizer()
      else if (preset === 'toggle') {
        const { config } = useEqualizerState()
        void setEqEnabled(!config.value.enabled)
      }
      break
    }
    case 'eq-band':
      setBandGain((parsed.band ?? 1) - 1, parsed.db ?? 0)
      break
    case 'replaygain': {
      const settings = useSettingsStore()
      void settings.setReplaygainEnabled(applySwitch(settings.replaygain.enabled, parsed.switch))
      break
    }
  }
}

function executeLibrary(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'library') return
  const library = useLibraryStore()
  const { parsed } = inv

  switch (action.op) {
    case 'search':
      void router.push({ path: '/search', query: { q: parsed.text ?? '' } })
      break
    case 'filter':
      library.setKeyword(parsed.text ?? '')
      void router.push('/songs')
      break
    case 'refresh':
      void library.refresh()
      break
    case 'scan':
      void library.scan(false)
      break
    case 'scan-cancel':
      void library.cancelScan()
      break
  }
}

function executeSystem(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'system') return
  switch (action.op) {
    case 'check':
      void useUpdaterStore().manualCheck()
      break
    case 'goto': {
      const target = inv.parsed.text ?? '/songs'
      // 隐藏页只认 /tools 命令，不接受路由直达
      if (HIDDEN_TOOLS_PATHS.includes(target)) {
        useToastStore().warning(t('commands.invalid', { input: target }), {
          description: t('commands.errUsage'),
        })
        break
      }
      void router.push(target)
      break
    }
    case 'palette':
      useCommandPalette().open()
      break
  }
}

function executeMeta(inv: CommandInvocation): void {
  const action = inv.def.action
  if (action.kind !== 'meta') return
  if (action.op === 'help') {
    useCommandPalette().openWith('/')
    return
  }
  const replay = lastCommand
  if (!replay) {
    useToastStore().warning(t('commands.noReplay'))
    return
  }
  runSlashCommand(replay)
}

function executeInvocation(inv: CommandInvocation): void {
  switch (inv.def.action.kind) {
    case 'navigate':
      executeNavigation(inv)
      break
    case 'player':
      executePlayer(inv)
      break
    case 'layout':
      executeLayout(inv)
      break
    case 'appearance':
      executeAppearance(inv)
      break
    case 'audio':
      executeAudio(inv)
      break
    case 'library':
      executeLibrary(inv)
      break
    case 'system':
      executeSystem(inv)
      break
    case 'meta':
      executeMeta(inv)
      break
  }
}

/**
 * 尝试执行整行输入。
 * - `not-command`：调用方照常搜索；
 * - `executed`：已执行，可清空输入；
 * - `browse`：仅浏览建议（裸 `/` 或仍有前缀候选），保留输入；
 * - `unknown` / `invalid`：已给出提示，保留输入以便修改。
 */
export function runSlashCommand(raw: string): SlashCommandResult {
  if (!isSlashCommandInput(raw)) return 'not-command'

  const parsed = parseCommandLine(raw)
  const toast = useToastStore()

  if (!parsed.ok) {
    if (parsed.kind === 'unknown') {
      if (!hasCombinator(raw) && suggestSlashCommands(raw).length > 0) return 'browse'
      toast.warning(t('commands.unknown', { command: raw.trim() }), {
        description: t('commands.unknownHint'),
      })
      return 'unknown'
    }
    if (parsed.kind === 'invalid') {
      const usage = parsed.def ? formatUsage(parsed.def as SlashCommand) : ''
      toast.warning(t('commands.invalid', { input: parsed.input }), {
        description: `${t('commands.errUsage')}${usage ? ` · ${usage}` : ''}`,
      })
      return 'invalid'
    }
    return 'not-command'
  }

  if (parsed.invocations.length === 0) return 'browse'

  for (const invocation of parsed.invocations) executeInvocation(invocation)

  // 元命令不进入重放历史，避免 `/!` 把自身变成上一条命令
  if (parsed.invocations.some((inv) => inv.def.action.kind !== 'meta')) {
    lastCommand = raw.trim()
  }
  return 'executed'
}

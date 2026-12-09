/**
 * 桌面小组件·歌词卡片的本地显示偏好
 *
 * 只在小组件窗口内生效（字号 / 对齐 / 是否显示翻译），不改变主界面的歌词面板。
 * 同一台机器上多个歌词组件共享同一份偏好；跨窗口通过 storage 事件同步。
 */
import { ref } from 'vue'

export type WidgetLyricsSize = 'sm' | 'md' | 'lg'
export type WidgetLyricsAlign = 'left' | 'center'

export interface WidgetLyricsPrefs {
  fontSize: WidgetLyricsSize
  align: WidgetLyricsAlign
  showTranslation: boolean
}

const KEY = 'tplayer.widget.lyrics'

const DEFAULT_PREFS: WidgetLyricsPrefs = {
  fontSize: 'md',
  align: 'center',
  showTranslation: true,
}

function read(): WidgetLyricsPrefs {
  try {
    const raw = localStorage.getItem(KEY)
    if (!raw) return { ...DEFAULT_PREFS }
    const parsed = JSON.parse(raw) as Partial<WidgetLyricsPrefs>
    return {
      fontSize:
        parsed.fontSize === 'sm' || parsed.fontSize === 'lg' ? parsed.fontSize : 'md',
      align: parsed.align === 'left' ? 'left' : 'center',
      showTranslation: parsed.showTranslation !== false,
    }
  } catch {
    return { ...DEFAULT_PREFS }
  }
}

const prefs = ref<WidgetLyricsPrefs>(read())

if (typeof window !== 'undefined') {
  window.addEventListener('storage', (event) => {
    if (event.key === KEY) prefs.value = read()
  })
}

/** 更新并持久化；同一窗口内所有使用方立即生效 */
export function setWidgetLyricsPrefs(patch: Partial<WidgetLyricsPrefs>): void {
  prefs.value = { ...prefs.value, ...patch }
  try {
    localStorage.setItem(KEY, JSON.stringify(prefs.value))
  } catch {
    /* 存储不可用：仅影响下次启动 */
  }
}

export function useWidgetLyricsPrefs() {
  return { prefs, setWidgetLyricsPrefs, DEFAULT_PREFS }
}

/**
 * Android 原生悬浮歌词外观配置（独立于桌面端，桌面端走窗口级 localStorage）
 *
 * 因原生悬浮窗由 Android 侧渲染，样式需以配置形式推送给原生层，故集中在此 store：
 *  - 字号 / 整体不透明度 / 文字颜色 / 背景颜色 / 宽度
 *  - 位置（x/y）由原生悬浮窗拖动决定并持久化在原生侧 SharedPreferences，不在此处
 *
 * 持久化用窗口级 localStorage（与桌面悬浮窗口一致），不污染主设置 schema。
 */
import { defineStore } from 'pinia'
import { ref, watch } from 'vue'

const PREFIX = 'tplayer.floatingLyrics.native.'

function load<T>(key: string, def: T): T {
  try {
    const v = localStorage.getItem(PREFIX + key)
    return v === null ? def : (JSON.parse(v) as T)
  } catch {
    return def
  }
}

function save(key: string, val: unknown): void {
  try {
    localStorage.setItem(PREFIX + key, JSON.stringify(val))
  } catch {
    /* 存储不可用：忽略 */
  }
}

export const useFloatingLyricsSettings = defineStore('floatingLyricsSettings', () => {
  /** 字号（px） */
  const fontSize = ref(load('fontSize', 22))
  /** 整体不透明度 0.3~1 */
  const opacity = ref(load('opacity', 0.9))
  /** 文字颜色 #rrggbb */
  const textColor = ref(load('textColor', '#ffffff'))
  /** 背景颜色 #rrggbb */
  const bgColor = ref(load('bgColor', '#12141a'))
  /** 宽度（dp） */
  const width = ref(load('width', 360))

  watch([fontSize, opacity, textColor, bgColor, width], () => {
    save('fontSize', fontSize.value)
    save('opacity', opacity.value)
    save('textColor', textColor.value)
    save('bgColor', bgColor.value)
    save('width', width.value)
  })

  return { fontSize, opacity, textColor, bgColor, width }
})

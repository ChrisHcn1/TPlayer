/**
 * 悬浮歌词外观配置
 *
 * 用户可配置项：字号 / 文字颜色 / 显隐状态（悬浮歌词 + 任务栏歌词）。
 * 背景、透明度、宽度均已移除：展示层为无背景纯文字，宽度按歌词内容和屏幕边界自适应。
 *
 * 显隐状态在此持久化：用户退出前的状态下次启动原样恢复（不再依赖已毕业的实验室开关）。
 * Android 原生悬浮窗由前端把配置推给原生层；浏览器兜底浮层直接读取本 store；
 * 桌面独立窗口使用窗口级 localStorage（见 src/floating-lyrics/App.vue）。
 * 位置由各平台展示层自行持久化，不在此处。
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
  /** 文字颜色 #rrggbb */
  const textColor = ref(load('textColor', '#ffffff'))
  /** 悬浮歌词上次退出前是否显示（下次启动恢复） */
  const visible = ref(load('visible', false))
  /** 任务栏歌词上次退出前是否显示（下次启动恢复） */
  const taskbarVisible = ref(load('taskbarVisible', false))

  watch([fontSize, textColor], () => {
    save('fontSize', fontSize.value)
    save('textColor', textColor.value)
  })
  watch(visible, (v) => save('visible', v))
  watch(taskbarVisible, (v) => save('taskbarVisible', v))

  return { fontSize, textColor, visible, taskbarVisible }
})

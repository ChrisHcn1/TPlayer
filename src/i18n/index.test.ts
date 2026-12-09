/// <reference types="node" />
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

import { useSettingsStore } from '../stores/settings'
import { hasMessage, initI18n, LOCALES, normalizeLocale, t } from './index'

/** 展开嵌套资源为点号分隔的叶子键集合 */
function leafKeys(obj: Record<string, unknown>, prefix = ''): Set<string> {
  const keys = new Set<string>()
  for (const [key, value] of Object.entries(obj)) {
    const path = prefix ? `${prefix}.${key}` : key
    if (value && typeof value === 'object' && !Array.isArray(value)) {
      for (const child of leafKeys(value as Record<string, unknown>, path)) keys.add(child)
    } else {
      keys.add(path)
    }
  }
  return keys
}

function loadLocaleKeys(code: string): Set<string> {
  const file = resolve(process.cwd(), 'public', 'locales', `${code}.json`)
  return leafKeys(JSON.parse(readFileSync(file, 'utf8')) as Record<string, unknown>)
}

describe('i18n（国际化运行时）', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.restoreAllMocks()
  })

  it('LOCALES 清单含默认 zh-CN 与英文 en（新增语言 = 追加一条 + 放一份 json）', () => {
    const codes = LOCALES.map((item) => item.code)
    expect(codes).toContain('zh-CN')
    expect(codes).toContain('en')
  })

  it('initI18n 后 t() 支持占位符插值且缺键回落默认语言（默认语言内联不 fetch，非默认按需 fetch）', async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      json: async () => ({
        test: { hello: 'Hello {name}' },
        nav: { songs: '全部歌曲' },
      }),
    }))
    vi.stubGlobal('fetch', fetchMock)
    // 默认语言 zh-CN 已内联，initI18n 不再 fetch；用非默认语言 en 验证按需加载与插值。
    useSettingsStore().locale = 'en'
    await initI18n()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(t('test.hello', { name: 'World' })).toBe('Hello World')
    expect(t('nav.songs')).toBe('全部歌曲')
    expect(hasMessage('test.hello')).toBe(true)
  })

  it('任意语言均缺失某键时，回落键尾段而非暴露原始 nav.xxx', () => {
    expect(t('nav.unknown')).toBe('unknown')
    expect(t('foo.bar.baz')).toBe('baz')
  })

  it('所有 5 种语言资源键集合与 zh-CN 完全一致（新增文案必须全语言同步）', () => {
    const zh = loadLocaleKeys('zh-CN')
    for (const code of ['zh-TW', 'en', 'ja', 'ko']) {
      const target = loadLocaleKeys(code)
      const missingInTarget = [...zh].filter((key) => !target.has(key))
      const missingInZh = [...target].filter((key) => !zh.has(key))
      expect(missingInTarget, `${code} 缺少的键：${missingInTarget.join(', ')}`).toEqual([])
      expect(missingInZh, `zh-CN 缺少 ${code} 的键：${missingInZh.join(', ')}`).toEqual([])
    }
  })

  it('en-US 为只读历史 locale：归一化到 en 且不在受支持清单中', () => {
    expect(normalizeLocale('en-US')).toBe('en')
    expect(LOCALES.map((item) => item.code)).not.toContain('en-US')
  })
})

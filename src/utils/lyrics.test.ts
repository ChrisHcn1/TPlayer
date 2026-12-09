import { describe, expect, it } from 'vitest'

import { toSingleLineLyric } from './lyrics'

describe('toSingleLineLyric', () => {
  it('保留普通单行歌词', () => {
    expect(toSingleLineLyric('我爱这放浪的生活')).toBe('我爱这放浪的生活')
  })

  it('折叠歌词内嵌换行与 Windows 换行', () => {
    expect(toSingleLineLyric('三环路流淌着梦碎者的泪滴噢\n噢\r\n噢')).toBe('三环路流淌着梦碎者的泪滴噢 噢 噢')
  })

  it('折叠连续空白并去除首尾空白', () => {
    expect(toSingleLineLyric('  第一行\t 第二行  ')).toBe('第一行 第二行')
  })

  it('空值返回空字符串', () => {
    expect(toSingleLineLyric(null)).toBe('')
    expect(toSingleLineLyric(undefined)).toBe('')
    expect(toSingleLineLyric('')).toBe('')
  })
})

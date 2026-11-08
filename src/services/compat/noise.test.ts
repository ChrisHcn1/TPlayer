import { describe, expect, it } from 'vitest'

import {
  decodeWavL1,
  encodeWav,
  looksLikeWhiteNoise,
  pcmLooksLikeWhiteNoise,
  readWavInfo,
  validateWavHeader,
} from './decoders'

function sine(frames = 8192, channels = 2): Int16Array {
  const pcm = new Int16Array(frames * channels)
  for (let i = 0; i < frames; i++) {
    const v = Math.round(Math.sin((2 * Math.PI * 440 * i) / 44100) * 12000)
    for (let c = 0; c < channels; c++) pcm[i * channels + c] = v
  }
  return pcm
}

function whiteNoise(frames = 8192, channels = 2): Int16Array {
  const pcm = new Int16Array(frames * channels)
  let seed = 12345
  for (let i = 0; i < pcm.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff
    pcm[i] = ((seed >> 8) % 65536) - 32768
  }
  return pcm
}

describe('无损解码产物白噪防护', () => {
  it('标准 16-bit PCM WAV 被正确解析', () => {
    const info = readWavInfo(encodeWav(sine(), 44100, 2))
    expect(info).not.toBeNull()
    expect(info).toMatchObject({ channels: 2, sampleRate: 44100, bitsPerSample: 16 })
  })

  it('拒绝位深 / 块对齐不符的产物，避免按 16-bit 误播', () => {
    const wav = encodeWav(sine(), 44100, 2)
    new DataView(wav).setUint16(34, 24, true)
    expect(readWavInfo(wav)).toBeNull()
    expect(validateWavHeader(wav)).toBeNull()

    const badAlign = encodeWav(sine(), 44100, 2)
    new DataView(badAlign).setUint16(32, 3, true)
    expect(readWavInfo(badAlign)).toBeNull()
  })

  it('正弦与静音不误报，白噪音必定被拦下', () => {
    expect(looksLikeWhiteNoise(encodeWav(sine(), 44100, 2))).toBe(false)
    expect(looksLikeWhiteNoise(encodeWav(whiteNoise(), 44100, 2))).toBe(true)
    expect(looksLikeWhiteNoise(encodeWav(new Int16Array(16384), 44100, 2))).toBe(false)
    expect(pcmLooksLikeWhiteNoise(sine(), 2)).toBe(false)
    expect(pcmLooksLikeWhiteNoise(whiteNoise(), 2)).toBe(true)
  })

  it('高采样率与多声道下判据同样稳定', () => {
    expect(looksLikeWhiteNoise(encodeWav(sine(8192, 6), 96000, 6))).toBe(false)
    expect(looksLikeWhiteNoise(encodeWav(whiteNoise(8192, 6), 96000, 6))).toBe(true)
  })

  it('伪装成 PCM 的压缩流不得进入 L1 直提', () => {
    const wv = encodeWav(sine(), 44100, 2)
    new Uint8Array(wv).set([0x77, 0x76, 0x70, 0x6b], 44) // wvpk
    expect(decodeWavL1(wv)).toBeNull()

    const dts = encodeWav(sine(), 44100, 2)
    new Uint8Array(dts).set([0x7f, 0xfe, 0x80, 0x01], 44) // DTS 16-bit BE 同步字
    expect(decodeWavL1(dts)).toBeNull()

    expect(decodeWavL1(encodeWav(sine(), 44100, 2))).not.toBeNull()
  })

  it('压缩流魔数/同步字偏离 data 起点时 L1 仍拒绝按 PCM 直读', () => {
    const wv = encodeWav(sine(), 44100, 2)
    new Uint8Array(wv).set([0x77, 0x76, 0x70, 0x6b], 44 + 100) // wvpk 在 +100
    expect(decodeWavL1(wv)).toBeNull()

    const dtsHd = encodeWav(sine(), 44100, 2)
    new Uint8Array(dtsHd).set([0x64, 0x58, 0x20, 0x25], 44 + 64) // DTS-HD 在 +64
    expect(decodeWavL1(dtsHd)).toBeNull()
  })
})

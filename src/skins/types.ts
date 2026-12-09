/**
 * 统一皮肤包规范（TPlayer Skin Package Spec）v1
 *
 * 设计者【必须】严格按照此结构设计与打包。一个皮肤包是一个自包含的 .tpskin（JSON）文件，
 * 内含完整元数据 + 主题定义 + 资源清单；可随包分发图片 / 字体等二进制资源
 * （以 data URI 内联，保证单文件可移植、免服务器）。
 *
 * ── 包结构（规范字段） ──
 *   format:        固定 'tplayer-skin-package'，用于识别与版本路由
 *   formatVersion: 规范版本号，当前 1
 *   package:       包名（唯一，建议反写域名风格，如 com.author.midnight）
 *   name:          展示名
 *   version:       语义化版本（如 1.0.0）
 *   author:        作者
 *   description?:  简介
 *   homepage?:     主页 / 仓库
 *   license?:      许可证（如 MIT）
 *   minAppVersion?: 最低兼容应用版本
 *   preview?:      预览图：data URI 字符串，或 resources 中某资源的 name
 *   tokens?:       主题语义 token 覆写（键为带 -- 前缀的 CSS 变量名）
 *   css?:          原始 CSS；通过 url(<resource name>) 引用 resources 中的资源
 *   resources?:    资源清单：随包分发的图片 / 字体等
 *
 * ── 分发 ──
 * 作者把 .tpskin 托管到任意可访问链接，使用者「从链接安装」；也可导出文件离线分享。
 * 校验不通过的包不会被安装（见 parseSkinPackage）。
 */
import { t } from '../i18n'

export interface SkinResource {
  /** 逻辑名，供 css 中 url(<name>) 引用 */
  name: string
  /** 包内原始相对路径（信息性，便于设计者对齐目录结构） */
  path: string
  /** MIME，如 image/png、image/svg+xml、font/ttf */
  mediaType: string
  /** 内联的 base64 / svg data URI（单文件分发用） */
  dataUri?: string
}

export interface SkinPackage {
  format: 'tplayer-skin-package'
  formatVersion: number
  /** 包名（唯一，建议反写域名风格，如 com.author.midnight） */
  package: string
  name: string
  version: string
  author: string
  description?: string
  homepage?: string
  license?: string
  minAppVersion?: string
  /** 预览图：data URI 字符串，或 resources 中某资源的 name */
  preview?: string
  /** 主题语义 token 覆写：键为带 -- 前缀的 CSS 变量名 */
  tokens?: Record<string, string>
  /** 原始 CSS（作用域 [data-user-skin="<package>"] 由运行时自动添加并提权，作者写无作用域的正常 CSS 即可）；通过 url(<resource name>) 引用 resources 中的资源 */
  css?: string
  /** 资源清单：随包分发的图片 / 字体等 */
  resources?: SkinResource[]
}

const PACKAGE_RE = /^[a-z0-9][a-z0-9._-]{1,127}$/i

export function isSkinPackage(v: unknown): v is SkinPackage {
  if (typeof v !== 'object' || v === null) return false
  const o = v as Record<string, unknown>
  return (
    o.format === 'tplayer-skin-package' &&
    typeof o.package === 'string' &&
    typeof o.name === 'string' &&
    typeof o.version === 'string' &&
    typeof o.author === 'string'
  )
}

/** 解析并校验皮肤包；失败抛出已本地化的错误 */
export function parseSkinPackage(text: string): SkinPackage {
  let data: unknown
  try {
    data = JSON.parse(text)
  } catch {
    throw new Error(t('skins.errInvalidJson'))
  }
  if (!isSkinPackage(data)) {
    throw new Error(t('skins.errInvalidPackage'))
  }
  if (!PACKAGE_RE.test(data.package)) {
    throw new Error(t('skins.errBadPackageName'))
  }
  if (typeof data.formatVersion !== 'number' || data.formatVersion < 1) {
    throw new Error(t('skins.errBadFormatVersion'))
  }
  if (!Array.isArray(data.resources)) {
    throw new Error(t('skins.errBadResources'))
  }
  return data
}

/** 解析预览图：data URI 直出；否则按 resources 中 name 查找 */
export function resolvePreview(pkg: SkinPackage): string | null {
  const p = pkg.preview
  if (!p) return null
  if (p.startsWith('data:')) return p
  const r = (pkg.resources ?? []).find((x) => x.name === p)
  return r?.dataUri ?? null
}

/** 把 css 中的 url(<resource name>) 改写为对应 data URI */
function rewriteResources(css: string, pkg: SkinPackage): string {
  const map = new Map<string, string>()
  for (const r of pkg.resources ?? []) {
    if (r.dataUri) map.set(r.name, r.dataUri)
  }
  if (map.size === 0) return css
  return css.replace(/url\(\s*(['"]?)([^'")]+)\1\s*\)/g, (m, _q, ref) => {
    const uri = map.get(ref.trim())
    return uri ? `url(${uri})` : m
  })
}

/** 把 tokens 编译为作用域样式（确保覆盖内置皮肤） */
export function tokensToCss(pkg: SkinPackage): string {
  const entries = Object.entries(pkg.tokens ?? {})
  if (entries.length === 0) return ''
  const body = entries.map(([k, v]) => `  ${k}: ${String(v).trim()};`).join('\n')
  return `:root[data-user-skin="${pkg.package}"] {\n${body}\n}`
}

/**
 * 把皮肤 css 的选择器统一提升到最高优先级，确保稳赢组件的 scoped 样式：
 * 每个选择器前加 html[data-user-skin="<pkg>"][data-user-skin="<pkg>"]（特异性约 (0,3,1)），
 * 高于常见 scoped 单/双类选择器。@keyframes 内部不处理，@media/@supports 内部递归提升。
 * 作者只需写「无作用域」的正常 CSS 即可（无需自行加 [data-user-skin] 前缀）。
 */
function matchingClose(css: string, open: number): number {
  let depth = 0
  for (let j = open; j < css.length; j++) {
    if (css[j] === '{') depth++
    else if (css[j] === '}') {
      depth--
      if (depth === 0) return j
    }
  }
  return -1
}

function boostCss(css: string, pkg: string): string {
  const prefix = `html[data-user-skin="${pkg}"][data-user-skin="${pkg}"] `
  const out: string[] = []
  let i = 0
  const n = css.length
  while (i < n) {
    const brace = css.indexOf('{', i)
    if (brace === -1) {
      out.push(css.slice(i))
      break
    }
    const prelude = css.slice(i, brace)
    const close = matchingClose(css, brace)
    if (close === -1) {
      out.push(css.slice(i))
      break
    }
    const block = css.slice(brace + 1, close)
    const trimmed = prelude.trim()
    if (trimmed === '' || trimmed.startsWith('@')) {
      if (trimmed !== '' && /^@(?:-\w+-)?keyframes\b/.test(trimmed)) {
        out.push(prelude + '{' + block + '}')
      } else if (trimmed !== '') {
        out.push(prelude + '{' + boostCss(block, pkg) + '}')
      } else {
        out.push(prelude + '{' + block + '}')
      }
    } else {
      const selectors = prelude
        .split(',')
        .map((s) => prefix + s.trim())
        .join(', ')
      out.push(selectors + '{' + block + '}')
    }
    i = close + 1
  }
  return out.join('')
}

/** 合成最终注入样式（作用域 tokens + 资源改写 + 特异性提升后的 css） */
export function buildSkinStyle(pkg: SkinPackage): string {
  const t = tokensToCss(pkg)
  const c = pkg.css ? boostCss(rewriteResources(pkg.css.trim(), pkg), pkg.package) : ''
  return [t, c].filter(Boolean).join('\n\n')
}

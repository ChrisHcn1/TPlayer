#!/usr/bin/env node
/**
 * sync-website-releases.mjs — 从本地构建产物 + RELEASE_NOTES.md 生成网站发布清单。
 *
 * 自动完成：
 *   1. 校验 package.json 与 tauri.conf.json 版本一致；
 *   2. 查找最新 NSIS / MSIX / APK / DMG / DEB 包并复制到 website/downloads；
 *   3. 用 RELEASE_NOTES.md 生成本版本更新日志；
 *   4. 合并历史版本日志（site/releases.json + website/downloads/releases.json）；
 *   5. 写出 website/downloads/releases.json、site/releases.json 和 SHA256SUMS.txt。
 *
 * 用法：npm run sync:site
 */
import { createHash } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(scriptDir, '..')

function readJson(file, fallback = null) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'))
  } catch {
    return fallback
  }
}

function sha256(file) {
  return createHash('sha256').update(fs.readFileSync(file)).digest('hex')
}

function normalizeVersion(value) {
  return String(value || '').replace(/^v/i, '').trim()
}

function findFile(startDir, predicate) {
  if (!fs.existsSync(startDir)) return null
  const stack = [startDir]
  while (stack.length) {
    const dir = stack.pop()
    let entries = []
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true })
    } catch {
      continue
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name)
      if (entry.isDirectory()) {
        stack.push(full)
      } else if (entry.isFile() && predicate(entry.name, full)) {
        return full
      }
    }
  }
  return null
}

function formatPublishedAt(dateText) {
  const match = String(dateText || '').match(/(\d{4}-\d{2}-\d{2})/)
  if (!match) return new Date().toISOString()
  return new Date(`${match[1]}T00:00:00Z`).toISOString()
}

function assetNameFromSource(source, targetName) {
  return targetName || path.basename(source)
}

function copyAsset(source, targetDir, targetName) {
  if (!source) return null
  const name = assetNameFromSource(source, targetName)
  const target = path.join(targetDir, name)
  if (path.resolve(source) !== path.resolve(target)) {
    fs.copyFileSync(source, target)
  }
  return target
}

const pkg = readJson(path.join(root, 'package.json'))
const tauriConf = readJson(path.join(root, 'src-tauri/tauri.conf.json'))
if (!pkg?.version || !tauriConf?.version) throw new Error('无法读取 package.json / tauri.conf.json 版本')
if (pkg.version !== tauriConf.version) {
  throw new Error(`版本不一致：package.json=${pkg.version}, tauri.conf.json=${tauriConf.version}`)
}

const version = pkg.version
const versionName = /^\d+\.\d+\.\d+$/.test(version) ? `${version}.0` : version
const notesPath = path.join(root, 'RELEASE_NOTES.md')
if (!fs.existsSync(notesPath)) throw new Error('缺少 RELEASE_NOTES.md')
const notes = fs.readFileSync(notesPath, 'utf8').trim()
const publishedAt = formatPublishedAt(notes.split('\n').find((line) => line.includes('发布日期')))

const websiteDir = path.join(root, 'website')
const downloadsDir = path.join(websiteDir, 'downloads')
fs.mkdirSync(downloadsDir, { recursive: true })

const bundleDir = path.join(root, 'src-tauri/target/release/bundle')
const candidates = {
  windows: findFile(path.join(bundleDir, 'nsis'), (name) => name === `TPlayer_${version}_x64-setup.exe`),
  msix: findFile(path.join(bundleDir, 'msix'), (name) => name === `TPlayer_${versionName}_x64.msix`),
  macos: findFile(path.join(bundleDir, 'dmg'), (name) => name === `TPlayer_${version}_aarch64.dmg`),
  linux: findFile(path.join(bundleDir, 'deb'), (name) => name.toLowerCase() === `tplayer_${version}_amd64.deb`),
  android: findFile(
    path.join(root, 'src-tauri/gen/android/app/build/outputs/apk'),
    (name) => name === 'TPlayer.apk',
  ),
}
const targetNames = {
  windows: `TPlayer_${version}_x64-setup.exe`,
  msix: `TPlayer_${versionName}_x64.msix`,
  macos: `TPlayer_${version}_aarch64.dmg`,
  linux: `tplayer_${version}_amd64.deb`,
  android: `TPlayer_${version}_android.apk`,
}
const platformLabels = {
  windows: 'Windows',
  msix: 'Windows',
  macos: 'macOS',
  linux: 'Linux',
  android: 'Android',
}

const assets = []
for (const [key, source] of Object.entries(candidates)) {
  if (!source) continue
  const target = copyAsset(source, downloadsDir, targetNames[key])
  assets.push({
    name: path.basename(target),
    size: fs.statSync(target).size,
    platform: platformLabels[key],
    url: `downloads/${path.basename(target)}`,
    sha256: sha256(target),
  })
}
if (!assets.length) {
  throw new Error('没有找到任何当前版本安装包；请先构建 NSIS / MSIX / APK 等产物')
}

const installer =
  assets.find((item) => item.name.endsWith('setup.exe')) ||
  assets.find((item) => item.name.endsWith('.msix')) ||
  assets.find((item) => item.name.endsWith('.apk')) ||
  assets[0]

const latest = {
  version,
  tag: `v${version}`,
  name: `TPlayer v${version}`,
  published_at: publishedAt,
  url: '#download',
  prerelease: false,
  body: notes,
  assets,
  installer,
}

const historyFiles = [
  path.join(root, 'site/releases.json'),
  path.join(downloadsDir, 'releases.json'),
]
const history = new Map()
for (const file of historyFiles) {
  const data = readJson(file)
  const list = Array.isArray(data?.releases) ? data.releases : []
  for (const entry of list) {
    const key = normalizeVersion(entry.version || entry.tag)
    if (!key) continue
    const prev = history.get(key) || {}
    history.set(key, {
      ...prev,
      ...entry,
      version: key,
      body: entry.body || prev.body || '',
    })
  }
}
history.set(version, latest)

const releases = [...history.values()].sort((a, b) => {
  const left = new Date(a.published_at || 0).getTime() || 0
  const right = new Date(b.published_at || 0).getTime() || 0
  return right - left
})

const payload = {
  updated_at: new Date().toISOString(),
  source: 'local',
  repo: 'ChrisHcn1/TPlayer',
  latest,
  releases,
}

const releasesJson = `${JSON.stringify(payload, null, 2)}\n`
fs.writeFileSync(path.join(downloadsDir, 'releases.json'), releasesJson)
fs.writeFileSync(path.join(root, 'site/releases.json'), releasesJson)

// 把同一份清单内嵌到首页：file:// 打开时浏览器禁止 fetch 本地 releases.json，
// 页面会直接读取这个快照，避免双击本地 index.html 仍显示旧版本。
const indexHtmlPath = path.join(websiteDir, 'index.html')
if (fs.existsSync(indexHtmlPath)) {
  const html = fs.readFileSync(indexHtmlPath, 'utf8')
  const embedded = JSON.stringify(payload).replace(/</g, '\\u003c')
  const block = `  <!-- RELEASE_SNAPSHOT_BEGIN -->\n  <script id="releaseSnapshot" type="application/json">${embedded}</script>\n  <!-- RELEASE_SNAPSHOT_END -->`
  const updated = html.replace(
    /  <!-- RELEASE_SNAPSHOT_BEGIN -->[\s\S]*?  <!-- RELEASE_SNAPSHOT_END -->/,
    block,
  )
  if (updated === html) throw new Error('website/index.html 缺少 RELEASE_SNAPSHOT 标记')
  fs.writeFileSync(indexHtmlPath, updated)
}

const checksumLines = []
for (const name of fs.readdirSync(downloadsDir).sort()) {
  const file = path.join(downloadsDir, name)
  if (!fs.statSync(file).isFile()) continue
  if (name === 'releases.json' || name === 'SHA256SUMS.txt') continue
  checksumLines.push(`${sha256(file)}  ${name}`)
}
fs.writeFileSync(path.join(downloadsDir, 'SHA256SUMS.txt'), `${checksumLines.join('\n')}\n`)

console.log(`[site] version: ${version}`)
console.log(`[site] assets: ${assets.map((item) => item.name).join(', ')}`)
console.log(`[site] releases: ${releases.length}`)
console.log(`[site] wrote: ${path.relative(root, path.join(downloadsDir, 'releases.json'))}`)
console.log(`[site] wrote: ${path.relative(root, path.join(downloadsDir, 'SHA256SUMS.txt'))}`)

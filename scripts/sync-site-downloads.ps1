<#
.SYNOPSIS
  把 Windows 自动升级产物整理成官网可托管的一份（latest.json + 安装包 + .sig）。

.DESCRIPTION
  应用内 updater 的 endpoint 为 https://tplayer.gleckes.cn/downloads/latest-{{target}}.json
  （X-04 平台文件优先），并回退 https://tplayer.gleckes.cn/downloads/latest.json。
  本脚本从 CI / 本地构建产物目录读取 tauri 生成的 latest.json（其中安装包 URL 指向
  GitHub Releases），把 URL 改写为官网直链，并把文件复制到 site/downloads/
  （同时产出 latest-windows.json 平台文件），供上传到官网服务器的 /downloads/ 目录。

  不改动 tauri 生成的原始产物；只在 site/downloads/ 生成官网版快照。
  签名不变（公钥已内置客户端），故 only URL 需改写，signature 字段原样保留。

.PARAMETER SourceDir
  构建产物目录（含 latest.json / *.exe / *.sig）。默认 src-tauri/target/release/bundle/nsis。

.PARAMETER SiteDownloadsDir
  官网下载目录（本地镜像）。默认 site/downloads。

.PARAMETER BaseUrl
  官网下载直链前缀。默认 https://tplayer.gleckes.cn/downloads。

.EXAMPLE
  pwsh -NoProfile -File scripts/sync-site-downloads.ps1
  # 生成 site/downloads/{latest.json,TPlayer_x.x.x_x64-setup.exe,*.sig}
  # 将整个目录上传到官网 /downloads/ 即完成升级源切换。
#>
param(
    [string]$SourceDir,
    [string]$SiteDownloadsDir,
    [string]$BaseUrl = 'https://tplayer.gleckes.cn/downloads'
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $SourceDir) { $SourceDir = Join-Path $root 'src-tauri/target/release/bundle/nsis' }
if (-not $SiteDownloadsDir) { $SiteDownloadsDir = Join-Path $root 'site/downloads' }
$SourceDir = (Resolve-Path $SourceDir -ErrorAction Stop).Path

$latestSrc = Join-Path $SourceDir 'latest.json'
if (-not (Test-Path $latestSrc)) {
    throw "未找到 $latestSrc。发布 CI 会将 createUpdaterArtifacts 临时置 true 生成 latest.json / .sig；本地若需生成，请临时把 tauri.conf.json 的 bundle.createUpdaterArtifacts 改为 true 并用已配置的签名密钥执行构建。"
}

$json = Get-Content $latestSrc -Raw | ConvertFrom-Json
# Tauri latest.json 结构：{ version, notes, date, platforms: { windows-x86_64: { signature, url } } }
if (-not $json.platforms) { throw 'latest.json 缺少 platforms 字段，格式不符，终止以免产出错误升级清单。' }

New-Item -ItemType Directory -Force -Path $SiteDownloadsDir | Out-Null

foreach ($prop in $json.platforms.PSObject.Properties) {
    $platform = $prop.Value
    if (-not $platform.url) { continue }
    $fileName = [System.IO.Path]::GetFileName(([uri]$platform.url).LocalPath)
    if (-not $fileName) { throw "平台 $($prop.Name) 的 url 无法解析出文件名: $($platform.url)" }

    $exeSrc = Join-Path $SourceDir $fileName
    if (-not (Test-Path $exeSrc)) {
        throw "构建产物缺少安装包: $exeSrc（latest.json 指向 $fileName）"
    }
    # 对应 .sig：tauri 产物与安装包同名加 .sig
    $sigSrc = "$exeSrc.sig"
    if (-not (Test-Path $sigSrc)) {
        throw "构建产物缺少签名: $sigSrc。无签名客户端会拒绝安装，终止。"
    }

    Copy-Item -LiteralPath $exeSrc -Destination (Join-Path $SiteDownloadsDir $fileName) -Force
    Copy-Item -LiteralPath $sigSrc -Destination (Join-Path $SiteDownloadsDir "$fileName.sig") -Force
    # URL 改写为官网直链（保留原文件名，保证与 .sig 配对）
    $platform.url = "$BaseUrl/$fileName"
    Write-Host ("[{0}] {1} -> {2}" -f $prop.Name, $fileName, $platform.url)
}

$latestDst = Join-Path $SiteDownloadsDir 'latest.json'
[System.IO.File]::WriteAllText($latestDst, ($json | ConvertTo-Json -Depth 32), [System.Text.UTF8Encoding]::new($false))

# X-04：按平台文件名再落一份 latest-windows.json。新客户端的 endpoint 优先请求
# latest-{{target}}.json（latest-windows.json），命中即用；命中不了会按序回退到
# latest.json（旧客户端唯一认识的文件，内容与本清单一致）。macOS（latest-darwin.json）
# 与 Linux（latest-linux.json）清单待各自打包通道就绪后在此一并生成。
$latestWinDst = Join-Path $SiteDownloadsDir 'latest-windows.json'
[System.IO.File]::WriteAllText($latestWinDst, ($json | ConvertTo-Json -Depth 32), [System.Text.UTF8Encoding]::new($false))
Write-Host ''
Write-Host "官网升级清单已生成：$latestDst"
Write-Host "                          $latestWinDst（X-04 平台文件，内容同 latest.json）"
Write-Host "请将整个 $SiteDownloadsDir 目录上传到官网 /downloads/ 路径。"
Write-Host '上传后客户端会从 https://tplayer.gleckes.cn/downloads/latest-<平台>.json 检查更新（回退 latest.json；签名校验不变）。'

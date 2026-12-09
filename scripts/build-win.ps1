<#
.SYNOPSIS
    TPlayer Next Windows 一键打包（NSIS 安装包 + 自动升级签名产物）。

.DESCRIPTION
    执行 `tauri build`，产物输出到 src-tauri/target/release/bundle/nsis/：
      - TPlayer.Next_<版本>_x64-setup.exe        用户安装包（同时也是自动升级包）
      - TPlayer.Next_<版本>_x64-setup.exe.sig    升级签名（minisign）
    发布时还需把 latest.json 与 setup.exe/.sig 一起上传到 GitHub Releases
    （tauri-action 会自动生成 latest.json 并上传全部产物）。

    签名密钥（minisign）二选一提供：
      1. 环境变量 TAURI_SIGNING_PRIVATE_KEY（私钥字符串或 .key 文件路径）
         环境变量 TAURI_SIGNING_PRIVATE_KEY_PASSWORD（私钥密码，无密码可省）
      2. 本地文件 src-tauri\.tauri-signing\TPlayerNext.key（已 gitignore，不入库）

    安装器行为：安装前自动检测并完整卸载旧版 TPlayer / TPlayerNext
    （hook 定义于 src-tauri\nsis\hooks.nsh，经 tauri.conf.json
    bundle.windows.nsis.installerHooks 注入 NSIS 安装器；旧版本静默卸载失败时，
    交互模式弹窗询问继续或终止，静默模式自动清理后继续；用户数据目录不受影响）。
    注意 installerHooks 路径按 src-tauri 目录解析（如 nsis\hooks.nsh）。

.EXAMPLE
    # 用环境变量
    $env:TAURI_SIGNING_PRIVATE_KEY = "C:\secrets\TPlayerNext.key"
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = "密钥密码"
    npm run build:win

.EXAMPLE
    # 直接运行（签名配置见文档）
    powershell -File scripts/build-win.ps1
#>
[CmdletBinding()]
param(
    # 跳过依赖安装（CI 或已手动 npm ci 时使用）
    [switch]$SkipInstall,
    # 打包目标：nsis / msix / all（默认 all）
    [ValidateSet('nsis', 'msix', 'all')]
    [string]$Target = 'all'
)

$ErrorActionPreference = 'Stop'

$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$localKey = Join-Path $root 'src-tauri\.tauri-signing\TPlayerNext.key'

# ---- 依赖来源前置检查（MSIX 只允许自编译产物）--------------------------------
# 旧流程要求仓库根 bin\ffmpeg.exe / ffprobe.exe / sacd_extract.exe 三个第三方
# 预编译可执行文件，并把它们打进 MSIX。现流程已替换为：
#   - 链接/运行期：thirdparty/ffmpeg-8.0.3-build 的自编译 libav* DLL（7 个）；
#   - SACD：编译进 TPlayer.exe 的纯 Rust 解析/导出 + 自编译 libavcodec 的 dst 解码；
#   - 根 bin\ 下的三个 exe 仅用于构建「独立可选依赖包」(build-deps-pack.ps1)，
#     **绝不进入 MSIX 产物**，也不需要存在。
# FFMPEG_DIR 与 src-tauri/.cargo/config.toml 中的链接期路径取同一份，
# 保证「exe 链接的库」和「打进包的库」是同一次自编译结果。
$needsMsix = ($Target -eq 'msix' -or $Target -eq 'all')
$cargoConfig = Join-Path $root 'src-tauri\.cargo\config.toml'
$ffmpegDir = ''
if (Test-Path $cargoConfig) {
    $hit = Select-String -Path $cargoConfig -Pattern '^\s*FFMPEG_DIR\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($hit) { $ffmpegDir = $hit.Matches[0].Groups[1].Value }
}
if (-not $ffmpegDir) { $ffmpegDir = Join-Path $root 'thirdparty\ffmpeg-8.0.3-build' }
$ffmpegDir = [IO.Path]::GetFullPath($ffmpegDir)
$ffmpegBin = Join-Path $ffmpegDir 'bin'
if (-not (Test-Path (Join-Path $ffmpegDir 'include\libavutil\ffversion.h'))) {
    throw "未找到自编译 FFmpeg 开发树：$ffmpegDir`n请先按 thirdparty/ffconfigure.sh 用 MSVC 编译 --enable-shared --disable-programs 版本；禁止使用第三方预编译运行时包。"
}
if (@(Get-ChildItem $ffmpegBin -Filter '*.dll' -File -ErrorAction SilentlyContinue).Count -eq 0) {
    throw "自编译 FFmpeg 缺少 DLL：$ffmpegBin"
}
if ($needsMsix -and @(Get-ChildItem $ffmpegBin -Filter '*.exe' -File -ErrorAction SilentlyContinue).Count -gt 0) {
    throw "自编译 FFmpeg 的 bin 目录含 .exe（应为 --disable-programs 构建）：$ffmpegBin"
}

# 安装后必须与 TPlayer.exe 同目录，否则 Windows 启动即报缺少 DLL。
# 因此这里把「DLL 存在」与「tauri.conf.json 确实会把它们打进 bundle 根目录」
# 都作为硬前置检查，避免再次产出看起来构建成功但安装后无法启动的安装包。
$requiredFfmpegDlls = @(
    'avcodec-62.dll', 'avdevice-62.dll', 'avfilter-11.dll', 'avformat-62.dll',
    'avutil-60.dll', 'swresample-6.dll', 'swscale-9.dll'
)
$missingFfmpegDlls = @($requiredFfmpegDlls | Where-Object { -not (Test-Path (Join-Path $ffmpegBin $_)) })
if ($missingFfmpegDlls.Count -gt 0) {
    throw "自编译 FFmpeg 缺少运行 DLL：$($missingFfmpegDlls -join ', ')`n目录：$ffmpegBin"
}

$configPath = Join-Path $root 'src-tauri\tauri.conf.json'
try {
    $cfg = Get-Content $configPath -Raw -Encoding UTF8 | ConvertFrom-Json
} catch {
    throw "无法解析 $configPath：$($_.Exception.Message)"
}

# X-03：bundle.resources 已按平台迁至 tauri.windows.conf.json（Tauri 加载时与
# 基础配置合并），Linux/macOS/Android 构建不再看到 Windows DLL 映射。
# 校验以平台文件为准，同时兼容仍写在基础配置里的旧位置。
$resourcesConfigPath = $configPath
$resourcesCfg = $cfg
$platformConfigPath = Join-Path $root 'src-tauri\tauri.windows.conf.json'
if (Test-Path $platformConfigPath) {
    try {
        $platformCfg = Get-Content $platformConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
    } catch {
        throw "无法解析 $platformConfigPath：$($_.Exception.Message)"
    }
    if ($platformCfg -and $platformCfg.bundle -and $platformCfg.bundle.resources) {
        $resourcesCfg = $platformCfg
        $resourcesConfigPath = $platformConfigPath
    }
}

$expectedResourceSource = '../thirdparty/ffmpeg-8.0.3-build/bin'
$expectedResourceTarget = '.'
$resourceMapped = $false
if ($resourcesCfg -and $resourcesCfg.bundle -and $resourcesCfg.bundle.resources) {
    $resources = $resourcesCfg.bundle.resources
    if ($resources -is [string]) {
        $resourceMapped = (($resources -replace '\\', '/').TrimEnd('/') -eq $expectedResourceSource)
    } elseif ($resources -is [System.Array]) {
        foreach ($entry in $resources) {
            $source = if ($entry -is [string]) { $entry } elseif ($entry.PSObject.Properties.Name -contains 'source') { [string]$entry.source } else { '' }
            if (($source -replace '\\', '/').TrimEnd('/') -eq $expectedResourceSource) { $resourceMapped = $true; break }
        }
    } else {
        foreach ($prop in $resources.PSObject.Properties) {
            $source = [string]$prop.Name
            if (($source -replace '\\', '/').TrimEnd('/') -ne $expectedResourceSource) { continue }
            if ($prop.Value -is [System.Array]) {
                $targets = @($prop.Value | ForEach-Object { [string]$_ })
            } else {
                $targets = @([string]$prop.Value)
            }
            if ($targets -contains $expectedResourceTarget) { $resourceMapped = $true; break }
        }
    }
}
if (-not $resourceMapped) {
    throw "$resourcesConfigPath 的 bundle.resources 缺少映射 `"$expectedResourceSource`" -> `"$expectedResourceTarget`"。`n该映射缺失会让安装后的 TPlayer.exe 找不到 $($requiredFfmpegDlls -join ', ') 并无法启动。"
}

Write-Host "[build] 自编译 FFmpeg   : $ffmpegDir" -ForegroundColor DarkGray
Write-Host "[build] Bundle DLL 映射 : $expectedResourceSource -> $expectedResourceTarget ($($requiredFfmpegDlls.Count) 个)" -ForegroundColor DarkGray
Write-Host '[build] MSIX 依赖来源   : 自编译 libav* DLL + exe 内纯 Rust SACD，不含 root bin/*.exe' -ForegroundColor DarkGray

# 仅当开启升级产物签名时才需要私钥；createUpdaterArtifacts=false 时跳过（直接出安装包）
$needSigning = $true
if ($cfg -and $cfg.bundle -and $cfg.bundle.createUpdaterArtifacts -eq $false) { $needSigning = $false }

if ($needSigning) {
    if (-not $env:TAURI_SIGNING_PRIVATE_KEY) {
        if (Test-Path $localKey) {
            $env:TAURI_SIGNING_PRIVATE_KEY = (Resolve-Path $localKey).Path
            Write-Host "[build] 未设置 TAURI_SIGNING_PRIVATE_KEY，回落使用本地密钥: $localKey" -ForegroundColor DarkGray
        } else {
            throw @(
                '未找到升级签名密钥。请任选一种方式提供：'
                '  1) 设置环境变量 TAURI_SIGNING_PRIVATE_KEY（私钥字符串或 .key 文件路径）；'
                '  2) 放置私钥到 src-tauri\.tauri-signing\TPlayerNext.key。'
                '私钥有密码时还需设置 TAURI_SIGNING_PRIVATE_KEY_PASSWORD。'
                '可用 `npm run tauri signer generate` 生成密钥对（公钥写入 tauri.conf.json）。'
                '若只是打包安装包、暂不需要自动升级签名，把 tauri.conf.json 的'
                'bundle.createUpdaterArtifacts 设为 false 即可跳过签名。'
            ) -join [Environment]::NewLine
        }
    }
} else {
    Write-Host '[build] createUpdaterArtifacts=false，跳过升级签名（仅生成安装包）。' -ForegroundColor DarkGray
}


# 签名所需环境变量未提供时跳过签名
if ($needSigning -and $null -eq $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) {
    Write-Warning '[build] TAURI_SIGNING_PRIVATE_KEY_PASSWORD 未设置；若私钥有密码，签名会失败。'
}

Push-Location $root
try {
    if (-not $SkipInstall) {
        Write-Host '[build] 安装前端依赖 (npm ci)…' -ForegroundColor Cyan
        npm ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci 失败' }
    }

    # 确定打包目标
    $targets = @()
    if ($Target -eq 'all' -or $Target -eq 'nsis') { $targets += 'nsis' }
    if ($Target -eq 'all' -or $Target -eq 'msix') { $targets += 'msix' }

    # 强制启用进程内自编译 ffmpeg（`ffmpeg-decode`）：解码/探测/ReplayGain
    # 全部走 libav*（FfmpegSource），**不派生外部 ffmpeg/ffprobe CLI 进程**。
    # 同时产出 src-tauri/target/release/TPlayer.exe，供 MSIX 手工打包复用。
    Write-Host '[build] 开始 Tauri release 构建（含自编译 ffmpeg-decode）…' -ForegroundColor Cyan
    & npx tauri build --features ffmpeg-decode
    if ($LASTEXITCODE -ne 0) { throw 'tauri build 失败' }

    if ($targets -contains 'msix') {
        # Tauri v2 不产出 MSIX；用 Windows SDK makeappx 手工打。
        # build-msix.ps1 会校验自编译来源、TPlayer.exe 导入表、包内二进制白名单
        # 与逐字节 SHA256，并生成 TPlayer_<ver>_x64.deps.json 审计清单。
        $appVersion = if ($cfg -and $cfg.version) { [string]$cfg.version } else { '2.0.6' }
        $msixVersion = if ($appVersion -match '^\d+\.\d+\.\d+$') { "$appVersion.0" } else { $appVersion }
        Write-Host "[build] 生成 MSIX（自编译依赖，版本 $msixVersion）…" -ForegroundColor Cyan
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'scripts\build-msix.ps1') `
            -Version $msixVersion -FfmpegDir $ffmpegDir
        if ($LASTEXITCODE -ne 0) { throw 'build-msix.ps1 失败' }
    }

    Write-Host ''
    Write-Host '[build] 构建完成，产物目录:' -ForegroundColor Green
    foreach ($t in $targets) {
        $bundleDir = Join-Path $root "src-tauri\target\release\bundle\$t"
        Write-Host ("  {0}: {1}" -f $t, $bundleDir) -ForegroundColor Green
        if (Test-Path $bundleDir) {
            Get-ChildItem $bundleDir | ForEach-Object { Write-Host "    - $($_.Name)" }
        }
    }
    Write-Host ''
    if ($targets -contains 'nsis') {
        Write-Host '发布时请运行 scripts/sync-site-downloads.ps1 把 latest.json / setup.exe / .sig 同步到 site/downloads，再上传到官网 /downloads/ 供应用内自动更新使用。' -ForegroundColor Yellow
    }
    if ($targets -contains 'msix') {
        Write-Host 'MSIX 产物可用于 Microsoft Store 提交；发布前请运行 scripts/verify-msix-deps.ps1 -Smoke 复核自编译依赖。' -ForegroundColor Yellow
    }

    Write-Host '[build] 同步网站发布清单…' -ForegroundColor Cyan
    & node (Join-Path $root 'scripts\sync-website-releases.mjs')
    if ($LASTEXITCODE -ne 0) { throw '网站发布清单同步失败' }
} finally {
    Pop-Location
}

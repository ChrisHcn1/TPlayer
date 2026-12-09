<#
  Android 构建（内置 DSD / DTS / APE / CUE 分轨 / SACD ISO 解码）。

  为什么需要单独的脚本：
   - src-tauri/.cargo/config.toml 的 [env] 把 FFMPEG_DIR 固化到 Windows 桌面库，
     Android 必须覆盖为对应 ABI 的 NDK 预编译库，否则 ffmpeg-sys 会链到错误架构。
   - Cargo 的 default feature 已含 ffmpeg-decode，但过去 Android release 用
     --no-default-features 关掉它，只剩 symphonia：DSD/DTS 无解码器，
     CUE 分轨区间被丢弃，SACD ISO 直接被拒绝。本脚本始终显式带上该 feature。

  前置（一次性）：
   1) pwsh scripts/setup-ffmpeg-prebuilt.ps1 -Source <预编译包>
      或 pwsh scripts/build-ffmpeg-android.ps1       （生成各 ABI 的 lib/include）
   2) pwsh scripts/sync-android-sources.ps1          （同步 Kotlin / Manifest / 资源）
   3) Android SDK + NDK r28，ANDROID_HOME / ANDROID_NDK_HOME 已设置
   4) LIBCLANG_PATH 指向 LLVM 的 bin（bindgen 需要）

  用法：
    pwsh scripts/build-android.ps1
    pwsh scripts/build-android.ps1 -DevBuild -Target aarch64
    pwsh scripts/build-android.ps1 -Aab -ExtraArgs @('--split-per-abi')
#>
param(
    # Gradle 生成工程只保留 arm64-v8a（build.gradle.kts 的 abiFilters/splits），
    # FFmpeg 预编译库也只有 arm64 单 ABI。允许其它目标会「构建成功但产物不含该
    # ABI」的假成功，故收窄为 aarch64；需要新增 ABI 时须先补 FFmpeg 库并放开 Gradle。
    [ValidateSet('aarch64')][string]$Target = 'aarch64',
    [switch]$DevBuild,
    [switch]$Aab,
    # 本地验证构建：跳过「同步网站发布清单」步骤，避免把测试包写进 website/downloads。
    [switch]$SkipSiteSync,
    [string[]]$ExtraArgs = @()
)

$ErrorActionPreference = 'Stop'

# Windows 自带 Windows PowerShell 5.1（powershell.exe），PowerShell 7（pwsh）并非必装。
# 需要以子进程调用其它脚本时自动选择可用的解释器，避免在没有 pwsh 的机器上直接报错。
$PowerShellExe = if (Get-Command pwsh -ErrorAction SilentlyContinue) {
    'pwsh'
} else {
    Join-Path $PSHOME 'powershell.exe'
}

# 发布签名凭据：优先使用环境变量（CI / 显式注入），否则从仓库外的用户目录加载。
# 不把 keystore 密码写进版本控制；凭据文件不存在时保持 sign-android-apk.ps1
# 原有的 debug.keystore 回退行为（仅本地自测），避免误把 debug 包当发布包上传。
$releaseCred = Join-Path (Join-Path ([Environment]::GetFolderPath('UserProfile')) '.tplayer') 'android-release-credentials.txt'
if (-not $env:TPLAYER_KEYSTORE -and (Test-Path $releaseCred)) {
    $credValues = @{}
    foreach ($line in [System.IO.File]::ReadAllLines($releaseCred, [System.Text.Encoding]::UTF8)) {
        if ($line -match '^([^=]+)=(.*)$') { $credValues[$Matches[1]] = $Matches[2] }
    }
    if ($credValues['keystore'] -and (Test-Path $credValues['keystore'])) {
        $env:TPLAYER_KEYSTORE = $credValues['keystore']
        $env:TPLAYER_KEYSTORE_PASSWORD = $credValues['storePassword']
        $env:TPLAYER_KEY_ALIAS = $credValues['alias']
        $env:TPLAYER_KEY_PASSWORD = $credValues['keyPassword']
        Write-Host 'Release signing: loaded production keystore'
    }
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$abiMap = @{
    aarch64 = 'arm64-v8a'
    armv7   = 'armeabi-v7a'
    i686    = 'x86'
    x86_64  = 'x86_64'
}
$abi = $abiMap[$Target]

# 1. 选定该 ABI 的预编译 FFmpeg 库（静态 .a 或动态 .so 都兼容）
$ffmpegDir = $null
$sharedLib = $false
foreach ($candidate in @("src-tauri/ffmpeg-prebuilt/$abi", "src-tauri/ffmpeg-android/$abi")) {
    $full = Join-Path $root $candidate
    if (Get-ChildItem (Join-Path $full 'lib') -Filter 'libavcodec.*' -ErrorAction SilentlyContinue) {
        $ffmpegDir = $full
        $sharedLib = [bool](Get-ChildItem (Join-Path $full 'lib') -Filter 'libavcodec.so*' -ErrorAction SilentlyContinue)
        break
    }
}
if (-not $ffmpegDir) {
    throw "找不到 $abi 的预编译 FFmpeg 库。请先运行 scripts/setup-ffmpeg-prebuilt.ps1 或 scripts/build-ffmpeg-android.ps1"
}
Write-Warning '库必须是 build-ffmpeg-android.ps1 最新配置构建的：旧裁剪列表漏掉了 dsd_lsbf / dts demuxer，DSD 与 DTS 仍会无声。'

# 2. 动态库构建才需要把 .so 放进 jniLibs；静态构建已链入应用自身的 so
if ($sharedLib) {
    $jni = Join-Path $root "src-tauri/gen/android/app/src/main/jniLibs/$abi"
    if (-not (Get-ChildItem $jni -Filter '*.so' -ErrorAction SilentlyContinue)) {
        throw "jniLibs/$abi 下没有 .so。请先运行 scripts/setup-ffmpeg-prebuilt.ps1，并确认 gradle 的 minSdk >= 28"
    }
}

# 3. Cargo config 的 [env] 不覆盖已存在的环境变量，这里显式注入本进程的 FFMPEG_DIR
$env:FFMPEG_DIR = $ffmpegDir
if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin' }
# bindgen（ffmpeg-sys-the-third 的 build.rs）用 host clang 生成 Rust 绑定，必须能
# 找到 C 标准库头（stddef.h 等）。Android 交叉编译下这些头位于 NDK 的 sysroot，
# FFMPEG_DIR 只暴露 FFmpeg 自己的 include，需经 BINDGEN_EXTRA_CLANG_ARGS 显式传入
# sysroot 与目标三元组，否则报 "stddef.h file not found" 导致绑定生成失败。
$clangTarget = switch ($Target) {
    'aarch64' { 'aarch64-linux-android' }
    'armv7'   { 'arm-linux-androideabi' }
    'i686'    { 'i686-linux-android' }
    'x86_64'  { 'x86_64-linux-android' }
}
$ndkRoot = $env:ANDROID_NDK_HOME
if ($ndkRoot -and (Test-Path $ndkRoot)) {
    $sysroot = (Join-Path $ndkRoot 'toolchains/llvm/prebuilt/windows-x86_64/sysroot').Replace('\', '/')
    # ffmpeg-sys 的 build.rs 会把本变量追加给 bindgen 的 clang，从而让交叉编译的
    # clang 能定位 NDK 的 C 标准库头（否则报 stddef.h not found）。必须用正斜杠，
    # 反斜杠在 clang 参数里会被当转义。
    $env:BINDGEN_EXTRA_CLANG_ARGS = "--sysroot=$sysroot --target=$clangTarget -isystem $sysroot/usr/include -isystem $sysroot/usr/include/$clangTarget"
}
Write-Host "FFMPEG_DIR = $env:FFMPEG_DIR"
Write-Host '解码能力：symphonia + 进程内 FFmpeg（DSD/DTS/APE/WavPack/TTA/TAK + CUE/SACD）'

# 0. 确保 Android 生成工程存在，并把我们的 Kotlin / Manifest / 资源同步进去。
#    Tauri 的 `android build` 在 gen 不存在时会自动 init，但 init 之后不会再
#    重新注入；这里显式先 init（仅首次）再 sync，保证 MediaBrowserController 服务、
#    resizeableActivity 分屏声明、车机字符串资源一定进入最终 APK，避免漏改。
$gen = Join-Path $root 'src-tauri/gen/android'
if (-not (Test-Path $gen)) {
    Write-Host '首次构建：生成 Android 工程（tauri android init）…'
    & npx tauri android init
    if ($LASTEXITCODE -ne 0) { throw 'tauri android init 失败（检查 SDK/NDK 与 tauri.conf.json）' }
}
Write-Host '同步 Kotlin / Manifest / 资源到生成工程…'
& $PowerShellExe -NoProfile -File (Join-Path $PSScriptRoot 'sync-android-sources.ps1')
if ($LASTEXITCODE -ne 0) { throw 'sync-android-sources.ps1 失败' }

$tauriArgs = @('tauri', 'android', 'build', '--target', $Target, '--features', 'ffmpeg-decode')
if ($DevBuild) { $tauriArgs += '--debug' }
if (-not $Aab) { $tauriArgs += '--apk' }
$tauriArgs += $ExtraArgs

Write-Host "npx $($tauriArgs -join ' ')"
# tauri.conf.json 的 bundle.resources 指向 Windows 自编译 DLL（桌面端用），
# 但 tauri android build 也会读取它并把这些 PE DLL 复制进 Android assets，
# 白占约 7MB APK 体积且对本平台无用。构建期间临时移除，结束（含失败）后恢复。
$confPath = Join-Path $root 'src-tauri/tauri.conf.json'
$confOriginal = [System.IO.File]::ReadAllText($confPath)
# 精确移除 "resources": { ... } 块（保留合法 JSON），不 JSON 往返以免改变其它字段。
$confForAndroid = [regex]::Replace(
    $confOriginal,
    '(?m)^\s*"resources"\s*:\s*\{[^}]*\}\s*,\r?\n',
    '')
if ($confForAndroid -ne $confOriginal) {
    [System.IO.File]::WriteAllText($confPath, $confForAndroid, [System.Text.UTF8Encoding]::new($false))
    Write-Host '临时移除 tauri.conf.json 的 bundle.resources（Android 不需要 Windows DLL）'
}
Push-Location $root
try {
    & npx @tauriArgs
    if ($LASTEXITCODE -ne 0) { throw "Android 构建失败（exit $LASTEXITCODE）" }
}
finally {
    Pop-Location
    # 无论成功失败都恢复桌面 bundle 配置，避免污染后续 Windows 构建。
    [System.IO.File]::WriteAllText($confPath, $confOriginal, [System.Text.UTF8Encoding]::new($false))
}

# 4. release 产物签名：Gradle 未配 signingConfig 时只会产出 *-release-unsigned.apk，
#    Android 拒绝安装未签名 APK（表现为「应用未安装 / 解析包失败」）。这里统一
#    用 zipalign + apksigner 签出 TPlayer.apk。dev 构建由 Gradle
#    自动用 debug.keystore 签名，无需处理。
if (-not $DevBuild) {
    Write-Host '签名 release APK…'
    & $PowerShellExe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'sign-android-apk.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'release APK 签名失败' }

    if ($SkipSiteSync) {
        Write-Host '跳过网站发布清单同步（-SkipSiteSync）'
    } else {
        Write-Host '同步网站发布清单…'
        & node (Join-Path $root 'scripts\sync-website-releases.mjs')
        if ($LASTEXITCODE -ne 0) { throw '网站发布清单同步失败' }
    }
}

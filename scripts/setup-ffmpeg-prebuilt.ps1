<#
  把 hzw1199/Android-FFmpeg-Prebuilt 的预编译库接入 TPlayerNext 的 Android 原生解码。

  背景与取舍：
   - Cargo.lock 中 ffmpeg-the-third = 4.1.0+ffmpeg-8.0，与仓库 ffmpeg-8.0.1 的 ABI 匹配；
     项目里 thirdparty/ffmpeg 自带的 6.0.2 静态库版本不匹配，不能直接用于该绑定。
   - 仓库只提供单个合并 libffmpeg.so（含 libavcodec/format/util/filter/device/swresample/swscale
     全部符号），没有 7 个独立 .so，也没有 .a / .pc 文件。
   - ffmpeg-sys-the-third 的 FFMPEG_DIR 分支会对 7 个库名分别输出 -l。
     真实库放成 libavcodec.so 供链接器解析全部符号，其余 6 个用 NDK 编出的空 stub，
     避免 APK 内塞 7 份同一份库；--as-needed 下运行时通常只依赖真实库的 SONAME。
   - 仓库要求 minSdk 28（NDK r28）；项目默认 minSdk 24，启用前需把
     gen/android/app/build.gradle.kts 的 minSdk 提到 28（或接受 API<28 设备加载失败）。
   - 该构建为 LGPL-2.1，动态链接需在分发物中保留许可证与源码获取说明，脚本会写入 LICENSE 文件。

  前置：Android NDK r25+（推荐 r28）、LLVM 的 libclang.dll（bindgen 用）。
  用法：
    pwsh scripts/setup-ffmpeg-prebuilt.ps1 -Source <下载的 zip 或已解压仓库目录>
    $env:FFMPEG_DIR = '<项目>/src-tauri/ffmpeg-prebuilt/arm64-v8a'
    $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin'
    npx tauri android build --debug --target aarch64 --apk --features ffmpeg-decode
#>
param(
    [Parameter(Mandatory = $true)][string]$Source,
    [string]$Ndk = $env:ANDROID_NDK_HOME,
    [int]$Api = 28,
    [string]$VersionDir = 'ffmpeg-8.0.1',
    [string]$Out = (Join-Path $PSScriptRoot '..' 'src-tauri' 'ffmpeg-prebuilt' 'arm64-v8a')
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Out = [System.IO.Path]::GetFullPath($Out)
$jniLibs = Join-Path $root 'src-tauri/gen/android/app/src/main/jniLibs/arm64-v8a'
$stage = Join-Path $env:TEMP 'tplayer-ffmpeg-stage'

if (-not (Test-Path $Source)) { throw "找不到预编译包：$Source" }
if (-not $Ndk -or -not (Test-Path $Ndk)) { throw '请设置 ANDROID_NDK_HOME 或 -Ndk' }
$toolchain = Join-Path $Ndk 'toolchains/llvm/prebuilt/windows-x86_64/bin'
$strip = Join-Path $toolchain 'llvm-strip.exe'
$readelf = Join-Path $toolchain 'llvm-readelf.exe'
$clang = Join-Path $toolchain "aarch64-linux-android$Api-clang.cmd"
foreach ($tool in @($strip, $readelf, $clang)) {
    if (-not (Test-Path $tool)) { throw "NDK 工具缺失：$tool" }
}

# —— 0. 增量判断 ------------------------------------------------------------
# 本脚本开销大（解压数百 MB + strip + 逐个 NDK 编译 stub + 重写合规声明），
# 源包与输出参数未变时整体跳过，避免重复 setup 刷新 .so/include 时间戳导致
# Rust bindgen 与 Gradle jniLibs 全量重处理。签名 = 源包长度/mtime + 关键参数。
$srcItem = Get-Item $Source
$setupSig = 'v1|{0}|{1}|{2}|{3}|{4}' -f $VersionDir, $Api, $srcItem.Length, `
    $srcItem.LastWriteTimeUtc.Ticks, ([System.IO.Path]::GetFullPath($Ndk))
$stampFile = Join-Path $Out '.tplayer-setup-stamp'
$keyOutputs = @(
    'lib/libavcodec.so', 'lib/libavutil.so', 'lib/libavformat.so', 'lib/libavdevice.so',
    'lib/libavfilter.so', 'lib/libswresample.so', 'lib/libswscale.so',
    'LICENSE-FFmpeg.txt', 'include/libavutil/avutil.h'
)
$outputsOk = $true
foreach ($rel in $keyOutputs) {
    if (-not (Test-Path (Join-Path $Out $rel))) { $outputsOk = $false; break }
}
if ($outputsOk -and (Test-Path $stampFile) -and ((Get-Content $stampFile -Raw).Trim() -eq $setupSig)) {
    Write-Host 'FFmpeg prebuilt 已就绪且源包未变，跳过 setup。'
    Write-Host "  FFMPEG_DIR = $Out"
    exit 0
}

# —— 1. 只提取所需条目（整包含 3 个版本 + CLI，可能数百 MB）——
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
$wanted = [regex]::Escape($VersionDir) + '/(include/.+|libffmpeg\.so)$'

if ((Get-Item $Source).PSIsContainer) {
    $srcDir = Join-Path $Source $VersionDir
    if (-not (Test-Path $srcDir)) { throw "目录中缺少 $VersionDir" }
    Copy-Item (Join-Path $srcDir 'include') (Join-Path $stage 'include') -Recurse -Force
    Copy-Item (Join-Path $srcDir 'libffmpeg.so') (Join-Path $stage 'libffmpeg.so') -Force
} else {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path $Source).Path)
    # zip 条目名来自外部包，必须拒绝 ../、绝对路径与越界目标（Zip-Slip），
    # 否则可把文件写到 stage 之外并覆盖项目文件。
    $stageRoot = [System.IO.Path]::GetFullPath($stage).TrimEnd([System.IO.Path]::DirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
    try {
        foreach ($e in $zip.Entries) {
            if ($e.Name -eq '' -or $e.FullName -notmatch $wanted) { continue }
            $rel = ($e.FullName -split "$([regex]::Escape($VersionDir))/", 2)[1]
            if ([string]::IsNullOrEmpty($rel) -or
                $rel -match '(^|[/\\])\.\.([/\\]|$)' -or
                [System.IO.Path]::IsPathRooted($rel)) {
                throw "非法 zip 条目路径：$($e.FullName)"
            }
            $dest = [System.IO.Path]::GetFullPath((Join-Path $stage ($rel -replace '/', [System.IO.Path]::DirectorySeparatorChar)))
            if (-not $dest.StartsWith($stageRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw "zip 条目越出暂存目录：$($e.FullName)"
            }
            New-Item -ItemType Directory -Force -Path (Split-Path $dest -Parent) | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($e, $dest, $true)
        }
    } finally { $zip.Dispose() }
}
$rawSo = Join-Path $stage 'libffmpeg.so'
$incDir = Join-Path $stage 'include'
if (-not (Test-Path $rawSo) -or -not (Test-Path $incDir)) {
    throw "提取失败：未找到 $VersionDir/libffmpeg.so 或 include/"
}
Write-Host "提取完成：libffmpeg.so $((Get-Item $rawSo).Length) 字节"

# —— 2. 布置 FFMPEG_DIR（strip 后作为 libavcodec.so，头文件原样）——
New-Item -ItemType Directory -Force -Path (Join-Path $Out 'lib'), (Join-Path $Out 'include'), $jniLibs | Out-Null
Copy-Item (Join-Path $incDir '*') (Join-Path $Out 'include') -Recurse -Force
$realLib = Join-Path $Out 'lib/libavcodec.so'
Copy-Item $rawSo $realLib -Force
& $strip --strip-unneeded $realLib
Write-Host "strip 后：$((Get-Item $realLib).Length) 字节"

# 运行时按 SONAME 加载；没有 SONAME 时退化为文件名 libavcodec.so
$sonameText = (& $readelf -d $realLib | Select-String 'SONAME' | Select-Object -First 1).Line
$runtimeName = 'libavcodec.so'
if ($sonameText -match '\[(.+\.so[^\]]*)\]') { $runtimeName = $Matches[1] }
Copy-Item $realLib (Join-Path $jniLibs $runtimeName) -Force
Write-Host "运行时库：$runtimeName -> $jniLibs"

# —— 3. 其余 6 个库名用空 stub 满足链接器的 -l 查找 ——
$emptyC = Join-Path $stage 'empty.c'
[System.IO.File]::WriteAllText($emptyC, 'void tplayer_ffmpeg_stub(void) {}')
foreach ($name in @('libavutil.so', 'libavformat.so', 'libavdevice.so', 'libavfilter.so', 'libswresample.so', 'libswscale.so')) {
    $stub = Join-Path $Out "lib/$name"
    & $clang -shared -fPIC -o $stub $emptyC
    if ($LASTEXITCODE -ne 0) { throw "生成 stub 失败：$name" }
    Copy-Item $stub (Join-Path $jniLibs $name) -Force
}

# —— 3.5 libffmpeg.so 依赖 NDK 的 C++ 运行时 libc++_shared.so（Gradle 不会自动打包）——
$cxx = Join-Path $Ndk 'toolchains/llvm/prebuilt/windows-x86_64/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so'
if (-not (Test-Path $cxx)) { throw "找不到 libc++_shared.so：$cxx" }
Copy-Item $cxx (Join-Path $jniLibs 'libc++_shared.so') -Force
Write-Host '已打包 libc++_shared.so（C++ 运行时，FFmpeg 8 需要）'

# —— 4. LGPL-2.1 合规材料（动态链接需在分发物中保留）——
$license = @"
FFmpeg prebuilt from https://github.com/hzw1199/Android-FFmpeg-Prebuilt ($VersionDir)
License: LGPL-2.1-or-later (built with --disable-gpl --disable-nonfree)
Source: https://ffmpeg.org/download.html , https://github.com/FFmpeg/FFmpeg (tag n8.0.1)
This application links dynamically to $runtimeName. You may replace this library
with a compatible build; see the URLs above for the corresponding source code.
"@
[System.IO.File]::WriteAllText((Join-Path $Out 'LICENSE-FFmpeg.txt'), $license)
[System.IO.File]::WriteAllText((Join-Path $jniLibs 'LICENSE-FFmpeg.txt'), $license)
# jniLibs 只打包 .so；合规声明必须放进 assets 才会进入 APK
$assets = Join-Path $root 'src-tauri/gen/android/app/src/main/assets'
New-Item -ItemType Directory -Force -Path $assets | Out-Null
[System.IO.File]::WriteAllText((Join-Path $assets 'LICENSE-FFmpeg.txt'), $license)

# —— 5. 预编译库基于 NDK r28，要求 minSdk 28 ——
$gradle = Join-Path $root 'src-tauri/gen/android/app/build.gradle.kts'
if (Test-Path $gradle) {
    $gradleText = Get-Content $gradle -Raw
    $updated = $gradleText.Replace('minSdk = 24', 'minSdk = 28')
    if ($updated -ne $gradleText) {
        [System.IO.File]::WriteAllText($gradle, $updated, [System.Text.UTF8Encoding]::new($false))
        Write-Host '已把 minSdk 从 24 提升到 28（预编译库要求 API 28+）'
    }
}

Write-Host ''
Write-Host 'FFMPEG_DIR 已就绪。启用方式：'
Write-Host "  `$env:FFMPEG_DIR = '$Out'"
Write-Host "  `$env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin'"
Write-Host '  npx tauri android build --debug --target aarch64 --apk --features ffmpeg-decode'
New-Item -ItemType Directory -Force -Path $Out | Out-Null
[System.IO.File]::WriteAllText($stampFile, $setupSig, [System.Text.UTF8Encoding]::new($false))
Write-Host '本脚本已把 minSdk 提升到 28；若重新生成 Android 工程，请重跑本脚本。'

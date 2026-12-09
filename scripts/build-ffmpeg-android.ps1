# 交叉编译 ffmpeg 为 Android 4 个 ABI（armv7 / arm64 / x86 / x86_64），
# 供 Rust 侧 `ffmpeg-the-third` 在启用 `ffmpeg-decode` feature 时链接。
#
# 前置条件（用户环境需自备）：
#   1. Android NDK（建议 r25+），并通过 $env:ANDROID_NDK_HOME 指向其根目录；
#   2. ffmpeg 源码（建议 6.x，与 ffmpeg-the-third 0.4 对齐），放到 -FfmpegSrc；
#   3. 主机装有 make（Windows 可用 MSYS2 / WSL 的 make）。
#
# 运行示例（PowerShell，在 MSYS2/WSL 的 sh 环境执行 ./configure / make）：
#   pwsh scripts/build-ffmpeg-android.ps1 -Ndk $env:ANDROID_NDK_HOME -Api 21
#
# 产物：<Out>/<abi>/{lib/*.a, include/*.h}，每个 ABI 一个目录（静态库供 Rust 链接）。
# 之后在 Android 构建前设置（见下方说明）：FFMPEG_DIR=<Out>/<abi>。

param(
    [string]$Ndk = $env:ANDROID_NDK_HOME,
    [string]$FfmpegSrc = (Resolve-Path "$PSScriptRoot/../thirdparty/ffmpeg").Path,
    [int]$Api = 21,
    [string]$Out
)

# 输出根目录：不依赖预先存在（避免被误删后 Resolve-Path 解析为空、导致后续
# cygpath 报错）；用 Join-Path 构造并提前创建，供后续 cygpath 转换为 MSYS 路径。
if (-not $Out) {
    $Out = Join-Path $PSScriptRoot '..' 'src-tauri' 'ffmpeg-android'
    New-Item -ItemType Directory -Force -Path $Out | Out-Null
}

if (-not $Ndk -or -not (Test-Path $Ndk)) {
    Write-Error "未找到 Android NDK，请设置 `$env:ANDROID_NDK_HOME 或 -Ndk"
    exit 1
}
if (-not (Test-Path $FfmpegSrc)) {
    Write-Error "未找到 ffmpeg 源码，请放置到 -FfmpegSrc"
    exit 1
}

# 主机工具链子目录（Windows 为 windows-x86_64；macOS/Linux 改为对应值）
$HostTag = 'windows-x86_64'
$Toolchain = Join-Path $Ndk "toolchains/llvm/prebuilt/$HostTag"
$Sysroot = Join-Path $Toolchain 'sysroot'

# 本项目仅产出 arm64-v8a APK（armeabi-v7a 仅作兼容）；x86/x86_64 用于模拟器且
# NDK clang 在 i686 上编译 hevc_cabac 等会触发内部编译器错误(ICE)，故限定为 ARM 双 ABI。
$abis = @(
    @{ name = 'armeabi-v7a'; arch = 'armv7-a'; prefix = 'armv7a-linux-androideabi' },
    @{ name = 'arm64-v8a';   arch = 'aarch64';  prefix = 'aarch64-linux-android' }
)

# —— 备份 ffbuild/library.mak，构建结束（含异常）后还原 ------------------------
# 原实现直接改写上游源码且不还原，重复运行会在已打补丁的文本上再次匹配失败或
# 污染源码树。这里用 try/finally 保证任何退出路径都恢复原内容。
$libMak = Join-Path $FfmpegSrc 'ffbuild/library.mak'
$libMakBackup = $null
$libMakOriginal = $null
if (Test-Path $libMak) {
    $libMakOriginal = [System.IO.File]::ReadAllText($libMak)
    $libMakBackup = Join-Path $env:TEMP "tplayer-library-mak-backup-$PID"
    [System.IO.File]::WriteAllText($libMakBackup, $libMakOriginal)
}

# —— 增量判断：configure 参数签名 + 各 ABI 关键静态库存在 -----------------------
# configure/make 全量重编极慢，参数与源码未变时跳过，避免无谓的源码树改写与耗时。
# 覆盖 libav*/ 全部 .c/.h（而非单个文件）：源码任意变动都要触发重编，
# 否则像 dsd_lsbf 解码器漏编那类改动会被错误跳过。
$srcFiles = @(Get-ChildItem $FfmpegSrc -Directory -Filter 'libav*' | ForEach-Object {
    Get-ChildItem $_.FullName -File -Include '*.c', '*.h' -Recurse -ErrorAction SilentlyContinue
})
$srcCount = $srcFiles.Count
$srcNewest = ($srcFiles | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1).LastWriteTimeUtc.Ticks
$buildSig = "v1|$Api|$HostTag|$srcCount|$srcNewest"
$skipAll = $true
foreach ($a in $abis) {
    $dest = Join-Path $Out $a.name
    $stamp = Join-Path $dest '.tplayer-build-stamp'
    if (-not (Test-Path (Join-Path $dest 'lib/libavcodec.a')) -or
        -not (Test-Path (Join-Path $dest 'include/libavcodec/avcodec.h')) -or
        -not (Test-Path $stamp) -or ((Get-Content $stamp -Raw).Trim() -ne $buildSig)) {
        $skipAll = $false
        break
    }
}
if ($skipAll) {
    Write-Host 'ffmpeg-android 各 ABI 产物已就绪且参数未变，跳过全量重编。'
    if ($libMakBackup) { Remove-Item $libMakBackup -Force -ErrorAction SilentlyContinue }
    exit 0
}

try {
# 响应文件补丁只在源码树里保留一次（原内容由 finally 还原）。
if ($libMakOriginal) {
    $oldLine = "`t`$(AR) `$(ARFLAGS) `$(AR_O) `$^"
    $newLines = "`t`$(file > `$@.rsp,`$^)`n`t`$(AR) `$(ARFLAGS) `$(AR_O) `@`$@.rsp`n`t`$(RM) `$@.rsp"
    if ($libMakOriginal.Contains($oldLine)) {
        [System.IO.File]::WriteAllText(
            $libMak, $libMakOriginal.Replace($oldLine, $newLines))
        Write-Host '已为 ffbuild/library.mak 打响应文件补丁（绕过 ar 命令行长度限制）'
    }
}

foreach ($a in $abis) {
    $cc  = Join-Path $Toolchain "bin/$($a.prefix)$Api-clang"
    $cxx = Join-Path $Toolchain "bin/$($a.prefix)$Api-clang++"
    $ar  = Join-Path $Toolchain 'bin/llvm-ar'
    $nm  = Join-Path $Toolchain 'bin/llvm-nm'
    $ranlib = Join-Path $Toolchain 'bin/llvm-ranlib'
    $dest = Join-Path $Out $a.name
    New-Item -ItemType Directory -Force -Path "$dest/lib", "$dest/include" | Out-Null

    Write-Host "==> 构建 $($a.name) -> $dest"
    $env:CC = $cc
    $env:CXX = $cxx
    $env:AR = $ar
    $env:NM = $nm
    $env:RANLIB = $ranlib
    $env:PKG_CONFIG = 'false'   # 强制 ffmpeg-the-third 走 FFMPEG_DIR 而非 pkg-config

    Push-Location $FfmpegSrc
    # 仅保留音频解码所需组件，关闭无关模块以控制体积与复杂度。
    # 显式启用所需解码器/解封装器/解析器（含通配 mp3*/aac*），确保即便某 ffmpeg 版本
    # 调整默认项也能覆盖 FLAC/ALAC/APE/WavPack/TTA/TAK/DSD/WAV/AIFF/MP3/AAC/Vorbis/Opus 等；
    # 其余默认组件保持开启（不 --disable-decoders），避免误关依赖项。强制静态链（.a）。
    # 统一把 NDK/输出路径转成 MSYS 形态（/c/Users/...），避免 Windows 反斜杠
    # 在 sh 里被当转义、导致 configure 找不到交叉编译器。
    # 用 sh 的位置参数传路径，避免路径中的单引号 / $(...) 被当成命令执行。
    # 旧写法 sh -c "cygpath -u '$cc'"：路径含单引号即可注入任意 shell 命令。
    $ccU   = (sh -c 'cygpath -u "$1"' _ $cc).Trim()
    $cxxU  = (sh -c 'cygpath -u "$1"' _ $cxx).Trim()
    $toolU = (sh -c 'cygpath -u "$1"' _ $Toolchain).Trim()
    $sysU  = (sh -c 'cygpath -u "$1"' _ $Sysroot).Trim()
    $destU = (sh -c 'cygpath -u "$1"' _ $dest).Trim()
    # configure 参数随后仍会拼进 sh -c，路径中不能出现可提前闭合引号的字符
    foreach ($u in @($ccU, $cxxU, $toolU, $sysU, $destU)) {
        if ($u.Contains("'") -or $u.Contains('"') -or $u.Contains("`n") -or $u.Contains('$')) {
            throw "MSYS 路径含可能破坏 configure 命令的字符：$u"
        }
    }

    # 用 PowerShell 拼成【单行】 configure 参数，避免反引号续行在部分环境下失效，
    # 否则 sh 会把每行当成独立命令、交叉编译参数全部丢失（退化成本机 gcc 而失败）。
    $configureArgs = @(
        "--prefix='$destU'",
        "--enable-cross-compile --target-os=android --arch=$($a.arch)",
        "--cross-prefix='$toolU/bin/$($a.prefix)-'",
        "--cc='$ccU' --cxx='$cxxU' --sysroot='$sysU'",
        # NDK 不使用 GNU binutils 三元组（如 aarch64-linux-android-nm 不存在），
        # 改用 llvm 工具链；不传 --ld，让 configure 回退用 clang 包装器链接（lld）。
        "--ar=llvm-ar --nm=llvm-nm --ranlib=llvm-ranlib --strip=llvm-strip",
        "--disable-programs --disable-doc --disable-network --disable-avdevice",
        "--disable-filters --disable-bsfs --disable-postproc --disable-swscale",
        # 仅需音频软解，关闭所有硬件加速（NDK 的 Vulkan 头文件不全，
        # hwcontext_vulkan.c 会因缺少 vulkan_beta.h 编译失败）。
        "--disable-vulkan --disable-hwaccels --disable-cuda --disable-cuvid --disable-vaapi --disable-vdpau --disable-videotoolbox --disable-mediacodec",
        # 仅保留音频所需：先整体关闭解码器/编码器/复用器/解封装器/解析器/协议，
        # 再按需逐个开启音频相关项。既避免引入庞大的视频编解码对象、缩小体积，
        # 也显著降低 ar 归档时的 .o 列表长度。
        "--disable-decoders --disable-encoders --disable-muxers --disable-demuxers --disable-parsers --disable-protocols",
        "--enable-protocol=file",
        # 注意必须用 ffmpeg 8 的真实组件名：configure 对 --enable-decoder=xxx 中的
        # 未知名字会静默忽略（`--disable-decoders` 后不会报错），曾经写成 `dsd` /
        # `dts` 导致 DSD、DTS 解码器实际根本没编进库，是 Android 端无声的主因之一。
        #  - DSD：dsf 解复用器 + dsd_lsbf/dsd_msbf(_planar) 解码器；dff 由 iff 解复用器处理
        #  - DST：SACD ISO 的 DST 压缩区由 Rust 封装为 DFF，需 iff 解复用器 + dst 解码器
        #  - DTS：dts 解复用器（裸 .dts）+ dca 解码器 + dca 解析器
        #  - SACD ISO：未压缩区导出单轨 DSF（dsf + dsd_lsbf）；DST 区导出单轨 DFF（iff + dst）
        #  - M4A / ALAC 由 mov（ISO-BMFF 容器族）解复用器覆盖；m4a/mp4 不是组件名，
        #    configure 会静默忽略，故不列入白名单。本播放器只取音频流。
        "--enable-demuxer='flac,wav,caf,mov,matroska,ogg,ape,wv,tta,tak,iff,dsf,dsdiff,dts,aiff,w64,ac3'",
        "--enable-parser='aac,mlp,dca,opus,flac,ac3'",
        "--enable-decoder='flac,alac,ape,wavpack,tta,tak,dsd_lsbf,dsd_msbf,dsd_lsbf_planar,dsd_msbf_planar,dst,mp3*,aac*,vorbis,opus,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,mlp,dca,truehd'",
        "--enable-swresample --enable-avformat --enable-avcodec --enable-avutil",
        "--enable-static --disable-shared"
    ) -join ' '
    sh -c "./configure $configureArgs"
    if ($LASTEXITCODE -ne 0) {
        Write-Error "configure 失败：$($a.name)"
        Pop-Location
        exit 1
    }
    sh -c 'make -j8 && make install'
    if ($LASTEXITCODE -ne 0) {
        Write-Error "make/install 失败：$($a.name)"
        Pop-Location
        exit 1
    }
    Pop-Location
    # 该 ABI 成功产物打上签名，下次参数/源码未变即可整体跳过。
    [System.IO.File]::WriteAllText((Join-Path $dest '.tplayer-build-stamp'), $buildSig,
        [System.Text.UTF8Encoding]::new($false))
}
} finally {
    # 无论成功/失败/中途退出，都把上游 library.mak 恢复原状。
    if ($libMakBackup -and (Test-Path $libMakBackup)) {
        [System.IO.File]::WriteAllText($libMak, [System.IO.File]::ReadAllText($libMakBackup))
        Remove-Item $libMakBackup -Force -ErrorAction SilentlyContinue
        Write-Host '已还原 ffbuild/library.mak 至原始内容'
    }
}

Write-Host "ffmpeg-android 构建完成，目录：$Out"
Write-Host "启用 Rust ffmpeg 解码前，请对每个 ABI 设置 FFMPEG_DIR=<Out>/<abi> 后再执行 cargo tauri android build。"

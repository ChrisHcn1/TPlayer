# build-msix.ps1 -- Build a Microsoft Store submittable .msix package for TPlayer.
#
# WHY MSIX (and not the MSI we built earlier):
#   The Store has two submission types with different rules.
#     - "Packaged app (MSIX/AppX)": you UPLOAD the package; the Store re-signs it
#       with its own Microsoft certificate -> NO CA code-signing certificate needed.
#     - "EXE or MSI app": you do NOT upload a file, you provide an HTTPS download URL,
#       and the binary MUST be signed with a certificate chaining to a CA in the
#       Microsoft Trusted Root Program -> a self-signed cert is rejected.
#   Tauri v2 cannot emit MSIX (tauri-bundler has no msix module), so we build the
#   package by hand with the Windows SDK's makeappx.exe, using the same on-disk
#   layout the NSIS installer produces:
#       TPlayer.exe            (frontend assets are embedded into the exe)
#       avcodec-62.dll ...     (SELF-BUILT FFmpeg 8.0.3 shared libraries,
#       swscale-9.dll          7 DLLs, flat next to the exe -- see below)
#       Assets\*.png           (icon set already ships UWP/MSIX-sized PNGs)
#       AppxManifest.xml
#
# ---- DEPENDENCY SOURCE: self-built only -------------------------------------
#   This package MUST contain ONLY binaries built from this repository's own
#   FFmpeg source tree. No third-party prebuilt library/exe is allowed.
#
#   * FFmpeg (libav* DLLs): self-built from thirdparty/ffmpeg-8.0.3 with MSVC,
#     configured by thirdparty/ffconfigure.sh (--enable-shared --disable-programs
#     --disable-everything + the project's decoder/demuxer allow-list), installed
#     into thirdparty/ffmpeg-8.0.3-build. The path is taken from FFMPEG_DIR in
#     src-tauri/.cargo/config.toml (the SAME path ffmpeg-the-third links against
#     via the default `ffmpeg-decode` feature) -- so the exe and the DLLs in this
#     package are guaranteed to come from one build.
#   * SACD decoder: pure Rust (src/library/sacd.rs ISO parsing + DSF/DFF export)
#     compiled INTO TPlayer.exe; DST-compressed SACD is decoded in-process by the
#     self-built libavcodec (dst decoder). No sacd_extract.exe, no DLL from
#     sacd-ripper, no other external decoder library.
#
#   REPLACED (previous MSIX layout, now forbidden):
#       bin\ffmpeg.exe, bin\ffprobe.exe, bin\sacd_extract.exe
#     Those were third-party prebuilt executables from the repo-root `bin/`.
#     They are NOT copied, NOT used at build time (the Wide tile is rendered with
#     System.Drawing), and the package whitelist asserts they cannot slip in.
#
#   DLL LAYOUT: tauri.conf.json maps "../thirdparty/ffmpeg-8.0.3-build/bin" -> ".",
#   i.e. NSIS flattens the 7 DLLs into the install root next to TPlayer.exe.
#   Windows resolves delay/import DLLs from the exe's own directory first, so the
#   MSIX payload MUST keep them at the package root (NOT under bin/ or a subdir),
#   otherwise the in-process ffmpeg fails to load and the app cannot start.
#
# Partner Center must already have RESERVED the app for this to be accepted:
#   - Identity/Name     = the reserved app name (e.g. TPlayer)
#   - Identity/Publisher = "CN=<publisher GUID>" shown in Partner Center > App
#     management > App identity. It MUST match the Store account exactly.
#   The package identity is what the Store checks, so rebuild with the real values
#   before submitting (see -IdentityName / -Publisher below).
#
# Usage (from repo root):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-msix.ps1 `
#       -IdentityName TPlayer -Publisher "CN=1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d" `
#       -Version 2.0.3.0
#
# Output: src-tauri\target\release\bundle\msix\TPlayer_<version>_x64.msix

[CmdletBinding()]
param(
    # Partner Center -> 应用管理 -> 应用标识 -> "Identity Name"（预留的应用名，包名，不能含空格）
    [string]$IdentityName = 'D57E920A.TPlayer',
    # Partner Center -> 应用管理 -> 应用标识 -> "Publisher"（形如 CN=1a2b3c4d-5e6f-...）
    [string]$Publisher = 'CN=4A6BC8B4-7E26-46D4-8F71-B56966D06EB0',
    # 4-part numeric version, e.g. 2.0.3.0
    [string]$Version = '2.0.3.0',
    # Partner Center -> 应用清单 -> "Display name"（应用显示名）
    [string]$DisplayName = 'TPlayer',
    # Partner Center -> 合作伙伴设置 -> "Publisher display name"（发布者显示名称）
    # Store 要求它与 manifest 的 Properties/PublisherDisplayName 完全一致，否则报
    # "PublisherDisplayName 元素 ... 与发布者显示名称 ... 不匹配"。
    [string]$PublisherDisplayName = '格力森',
    # 仅用于本地试打包：允许使用占位 Publisher（Store 一定会拒），默认禁止
    [switch]$AllowPlaceholderPublisher,
    # 自编译 FFmpeg 安装根目录（含 bin/ include/ lib/）。
    # 留空时从 src-tauri/.cargo/config.toml 的 FFMPEG_DIR 读取，保证与链接时
    # 使用的是同一份自编译产物；显式传入时必须同样指向自编译目录。
    [string]$FfmpegDir = ''
)

$ErrorActionPreference = 'Stop'
$root       = Split-Path -Parent $PSScriptRoot
$srcTauri   = Join-Path $root 'src-tauri'
$target     = Join-Path $srcTauri 'target'
$releaseDir = Join-Path $target 'release'
# 每次构建使用唯一 payload 目录：避免为了复用固定目录而递归删除旧文件
# （部分受限环境会拦截批量删除），同时保留历史 payload 便于排查。
$payloadDir = Join-Path $target ('msix-payload-' + [guid]::NewGuid().ToString('N'))
$outDir     = Join-Path $releaseDir 'bundle\msix'
$iconsDir   = Join-Path $srcTauri 'icons'

# ---- 自编译 FFmpeg 来源（唯一允许进入本包的二进制来源）----------------------
# 优先取构建期链接所用 FFMPEG_DIR（src-tauri/.cargo/config.toml），保证「exe 链接的库」
# 与「打进包的库」是同一次自编译产物；不允许指向任何第三方预编译发行包。
$cargoConfig = Join-Path $srcTauri '.cargo\config.toml'
if (-not $FfmpegDir -and (Test-Path $cargoConfig)) {
    $hit = Select-String -Path $cargoConfig -Pattern '^\s*FFMPEG_DIR\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($hit) { $FfmpegDir = $hit.Matches[0].Groups[1].Value }
}
if (-not $FfmpegDir) { $FfmpegDir = Join-Path $root 'thirdparty\ffmpeg-8.0.3-build' }
$FfmpegDir = [System.IO.Path]::GetFullPath($FfmpegDir)
$ffmpegBin = Join-Path $FfmpegDir 'bin'

# ffmpeg-the-third 4.1 / FFmpeg 8.0.x ABI 对应的 7 个自编译共享库。
# 必须与 TPlayer.exe 平铺在包根，Windows 才会按 exe 同目录优先加载。
$ffmpegDlls = @(
    'avcodec-62.dll', 'avdevice-62.dll', 'avfilter-11.dll',
    'avformat-62.dll', 'avutil-60.dll', 'swresample-6.dll', 'swscale-9.dll'
)
# 包内二进制白名单：除此之外任何 .exe/.dll/.so/.lib/.def 都判定为外部第三方库。
$allowedBinaries = @('TPlayer.exe') + $ffmpegDlls

# ---------------------------------------------------------------- preflight --
function Fail($msg) { Write-Host "[msix] ERROR: $msg" -ForegroundColor Red; exit 1 }

$sdkBins = @(
    'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64',
    'C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64',
    'C:\Program Files (x86)\Windows Kits\10\bin\10.0.17134.0\x64'
)
$makeappx = $null; $signtool = $null
foreach ($b in $sdkBins) {
    if (-not $makeappx -and (Test-Path (Join-Path $b 'makeappx.exe'))) { $makeappx = Join-Path $b 'makeappx.exe' }
    if (-not $signtool -and (Test-Path (Join-Path $b 'signtool.exe'))) { $signtool = Join-Path $b 'signtool.exe' }
}
if (-not $makeappx) { Fail 'makeappx.exe not found (install "Windows SDK" with the MSIX tooling)' }
if (-not $signtool) { Fail 'signtool.exe not found (install "Windows SDK" with the MSIX tooling)' }
if ($Publisher -match '00000000-0000-0000-0000-000000000000') {
    if (-not $AllowPlaceholderPublisher) {
        Write-Host '[msix] ERROR: -Publisher is still the placeholder value.' -ForegroundColor Red
        Write-Host '[msix]        Get the real one from Partner Center > App management > App identity' -ForegroundColor Red
        Write-Host '[msix]        ("Publisher", e.g. CN=1a2b3c4d-5e6f-7a8b-9c0d-1e2f3a4b5c6d).' -ForegroundColor Red
        Write-Host '[msix]        The Store rejects a package whose Identity/Publisher does not match your' -ForegroundColor Red
        Write-Host '[msix]        account, so producing one now would only waste an upload.' -ForegroundColor Red
        Write-Host '[msix]        (Pass -AllowPlaceholderPublisher for local packaging experiments only.)' -ForegroundColor Red
        exit 1
    }
    Write-Host '[msix] WARNING: using the PLACEHOLDER publisher -- the Store will reject this package.' -ForegroundColor Yellow
}
if ($IdentityName -match '\s') {
    Write-Host "[msix] ERROR: -IdentityName '$IdentityName' contains whitespace; a package identity name cannot." -ForegroundColor Red
    exit 1
}
if (-not $PublisherDisplayName) {
    Write-Host '[msix] ERROR: -PublisherDisplayName is required (Partner Center > publisher display name).' -ForegroundColor Red
    exit 1
}
Write-Host "[msix] identity      : Name=$IdentityName  Publisher=$Publisher  Version=$Version"
Write-Host "[msix] display names : DisplayName='$DisplayName'  PublisherDisplayName='$PublisherDisplayName'"

$appExe = Join-Path $releaseDir 'TPlayer.exe'
if (-not (Test-Path $appExe)) { Fail "TPlayer.exe not found in $releaseDir -- run 'npm run tauri -- build' first" }

# ---- 来源校验：只允许自编译安装树，且 exe 必须链接的就是这批 DLL -----------
function Test-PeFile([string]$path) {
    $fs = [IO.File]::OpenRead($path)
    try {
        $head = New-Object byte[] 2
        return ($fs.Read($head, 0, 2) -eq 2 -and $head[0] -eq 0x4D -and $head[1] -eq 0x5A)
    } finally { $fs.Dispose() }
}

if (-not (Test-Path $ffmpegBin)) { Fail "self-built FFmpeg bin dir not found: $ffmpegBin" }
$ffversion = Join-Path $FfmpegDir 'include\libavutil\ffversion.h'
if (-not (Test-Path $ffversion)) {
    Fail "not a self-built FFmpeg dev tree (missing $ffversion). Third-party prebuilt runtime packages are not allowed."
}
$ffversionText = Get-Content $ffversion -Raw
if ($ffversionText -match '#define\s+FFMPEG_VERSION\s+"(\d+\.\d+\.\d+)"') {
    $ffmpegVersion = $Matches[1]
} else {
    Fail "cannot read FFmpeg version from $ffversion"
}
if (-not $ffmpegVersion.StartsWith('8.0.')) {
    Fail "FFmpeg $ffmpegVersion is not the 8.0.x ABI required by ffmpeg-the-third 4.1 (Cargo.toml)"
}

# 自编译 shared 安装树会为每个 DLL 生成同名 .lib / .def；第三方运行时包只有 DLL/exe。
$libDir = Join-Path $FfmpegDir 'lib'
foreach ($dll in $ffmpegDlls) {
    $p = Join-Path $ffmpegBin $dll
    if (-not (Test-Path $p)) { Fail "missing self-built DLL: $p" }
    if (-not (Test-PeFile $p)) { Fail "not a valid PE DLL (self-built expected): $p" }
    $importLib = Join-Path $libDir ($dll -replace '-\d+\.dll$', '.lib')
    if (-not (Test-Path $importLib)) {
        Fail "missing import library $importLib -- $FfmpegDir is not a self-built FFmpeg install tree"
    }
}
$foreignExes = @(Get-ChildItem $ffmpegBin -Filter '*.exe' -File -ErrorAction SilentlyContinue)
if ($foreignExes.Count -gt 0) {
    Fail ("self-built bin dir contains executables (--disable-programs expected): " + ($foreignExes.Name -join ', '))
}

# exe 内出现这些 DLL 名，证明 TPlayer.exe 链接的正是本目录的自编译库，
# 而不是系统 PATH / 其它预编译版本。注意 MSVC 链接器只把**实际引用了符号**的库
# 写入导入表：avfilter / swscale 等可能仅作为其它自编译 DLL 的传递依赖存在，
# 不要求出现在 exe 里；因此这里只强校验进程内解码必需的三个核心库，
# 完整导入表解析由 scripts/verify-msix-deps.ps1 在打包后独立复核。
$exeAscii = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($appExe))
$linkedDlls = @($ffmpegDlls | Where-Object { $exeAscii.Contains($_) })
$coreDlls = @('avcodec-62.dll', 'avformat-62.dll', 'avutil-60.dll')
$missingCore = @($coreDlls | Where-Object { $linkedDlls -notcontains $_ })
if ($missingCore.Count -gt 0) {
    Fail ("TPlayer.exe was NOT linked against the self-built FFmpeg core DLLs (missing: " + ($missingCore -join ', ') + "). Rebuild with the default ffmpeg-decode feature and FFMPEG_DIR=$FfmpegDir")
}
Write-Host "[msix] FFmpeg source  : $FfmpegDir (self-built $ffmpegVersion, --disable-programs)"
Write-Host "[msix] linked DLLs    : $($linkedDlls.Count)/$($ffmpegDlls.Count) appear in TPlayer.exe ($($linkedDlls -join ', '))"

# ------------------------------------------------------------------ payload --
# MSIX/Store 沙箱不允许运行时下载并执行包外二进制，因此解码能力必须随包内置。
# 这里内置的是**自编译 FFmpeg 共享库 + 编译进 exe 的纯 Rust SACD 解码**，
# 不含 ffmpeg.exe / ffprobe.exe / sacd_extract.exe 等第三方预编译可执行文件。
# DLL 平铺在包根（与 TPlayer.exe 同级），与 tauri.conf.json bundle.resources
# 在 NSIS 中的落盘布局一致，Windows 才能按 exe 同目录优先加载。
Write-Host "[msix] Preparing payload: $payloadDir"
New-Item -ItemType Directory -Force -Path $payloadDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir 'Assets') | Out-Null

Copy-Item $appExe (Join-Path $payloadDir 'TPlayer.exe') -Force
foreach ($dll in $ffmpegDlls) {
    Copy-Item (Join-Path $ffmpegBin $dll) (Join-Path $payloadDir $dll) -Force
}
Write-Host "[msix] staged $($ffmpegDlls.Count) self-built FFmpeg DLLs at package root"

# Icon set: the repo already ships MSIX-named PNGs (Square44x44Logo, StoreLogo, ...).
$assetNames = @(
    'Square44x44Logo.png', 'Square71x71Logo.png', 'Square89x89Logo.png',
    'Square107x107Logo.png', 'Square142x142Logo.png', 'Square150x150Logo.png',
    'Square284x284Logo.png', 'Square310x310Logo.png', 'StoreLogo.png'
)
foreach ($a in $assetNames) {
    $src = Join-Path $iconsDir $a
    if (Test-Path $src) { Copy-Item $src (Join-Path $payloadDir "Assets\$a") -Force }
}
# Wide310x150Logo is not shipped in the repo -> render it from the main icon.
# 旧实现调用第三方预编译 bin\ffmpeg.exe 缩放；现改用 .NET System.Drawing，
# 构建期也不再引入/执行任何外部第三方二进制。
$wide = Join-Path $payloadDir 'Assets\Wide310x150Logo.png'
if (-not (Test-Path $wide)) {
    $rendered = $false
    try {
        Add-Type -AssemblyName System.Drawing -ErrorAction Stop
        $srcImg = [System.Drawing.Image]::FromFile((Join-Path $iconsDir 'icon.png'))
        $bmp = New-Object System.Drawing.Bitmap 310, 150
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.Clear([System.Drawing.Color]::Transparent)
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $scale = [Math]::Min(310.0 / $srcImg.Width, 150.0 / $srcImg.Height)
        $w = [int]($srcImg.Width * $scale)
        $h = [int]($srcImg.Height * $scale)
        $g.DrawImage($srcImg, [int]((310 - $w) / 2), [int]((150 - $h) / 2), $w, $h)
        $bmp.Save($wide, [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose(); $bmp.Dispose(); $srcImg.Dispose()
        $rendered = $true
    } catch {
        Write-Host "[msix] WARNING: System.Drawing tile render failed: $($_.Exception.Message)" -ForegroundColor Yellow
    }
    if (-not $rendered) {
        # 无 System.Drawing 时退回仓库自带图标；makeappx 不校验实际像素尺寸。
        $fallback = Join-Path $iconsDir 'Square310x310Logo.png'
        if (-not (Test-Path $fallback)) { Fail 'cannot render Assets\Wide310x150Logo.png and no fallback icon exists' }
        Copy-Item $fallback $wide -Force
        Write-Host '[msix] WARNING: used Square310x310Logo.png as Wide310x150Logo.png fallback' -ForegroundColor Yellow
    }
}

# ------------------------------------------------------------------ manifest --
$description = 'TPlayer 是本地优先的桌面音乐播放器：曲库数据与在线能力解耦，在线模块默认关闭且默认不上传本地曲库信息。'
$manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<Package
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap rescap">
  <Identity Name="$IdentityName" Publisher="$Publisher" Version="$Version" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>$DisplayName</DisplayName>
    <PublisherDisplayName>$PublisherDisplayName</PublisherDisplayName>
    <Description>$description</Description>
    <Logo>Assets\StoreLogo.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.22621.0" />
  </Dependencies>
  <Resources>
    <Resource Language="zh-CN" />
    <Resource Language="en-US" />
  </Resources>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
  </Capabilities>
  <Applications>
    <Application Id="App" Executable="TPlayer.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements
        DisplayName="$DisplayName"
        Description="$description"
        BackgroundColor="transparent"
        Square44x44Logo="Assets\Square44x44Logo.png"
        Square150x150Logo="Assets\Square150x150Logo.png">
        <uap:DefaultTile
          Square71x71Logo="Assets\Square71x71Logo.png"
          Square310x310Logo="Assets\Square310x310Logo.png"
          Wide310x150Logo="Assets\Wide310x150Logo.png" />
      </uap:VisualElements>
    </Application>
  </Applications>
</Package>
"@
$manifestPath = Join-Path $payloadDir 'AppxManifest.xml'
# BOM would break the XML parser in makeappx
[System.IO.File]::WriteAllText($manifestPath, $manifest, (New-Object System.Text.UTF8Encoding($false)))

# ---------------------------------------------------------------------- pack --
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$msixPath = Join-Path $outDir ("TPlayer_{0}_x64.msix" -f $Version)
if (Test-Path $msixPath) { Remove-Item $msixPath -Force }

Write-Host "[msix] Packing -> $msixPath"
& $makeappx pack /d $payloadDir /p $msixPath /o
if ($LASTEXITCODE -ne 0) { Fail "makeappx pack failed (exit $LASTEXITCODE)" }

# --------------------------------------------------------------------- sign --
# The Store re-signs MSIX packages with its own certificate, but the package we
# upload must already carry a valid signature. A self-signed cert is fine here
# (it only has to satisfy the package format); it would NOT be fine for the
# "EXE or MSI app" route, which demands a CA-issued certificate.
# The APPX signing API requires the signer certificate Subject to match
# Identity/Publisher exactly -- so the cert Subject is derived from -Publisher.
$certSubject = $Publisher
$cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object {
    $_.Subject -eq $certSubject -and $_.EnhancedKeyUsageList -match 'Code Signing'
} | Select-Object -First 1
if (-not $cert) {
    Write-Host "[msix] Creating self-signed packaging cert: $certSubject"
    $cert = New-SelfSignedCertificate -Subject $certSubject -Type CodeSigning `
        -CertStoreLocation Cert:\CurrentUser\My -KeyUsage DigitalSignature `
        -NotAfter (Get-Date).AddYears(5)
}
$pfx = Join-Path $target 'msix-packaging.pfx'
# 口令每次随机生成，不写进仓库 / 日志；导出的 pfx 用完立即删除。
# 兼容 PowerShell 5.1：用 GetBytes(byte[]) 而非 .NET 5+ 的 GetBytes(int)。
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
$passBytes = New-Object byte[] 24
$rng.GetBytes($passBytes)
$rng.Dispose()
$pfxPass = [Convert]::ToBase64String($passBytes)
if (Test-Path $pfx) { Remove-Item $pfx -Force }
try {
    Export-PfxCertificate -Cert $cert -FilePath $pfx -Password (ConvertTo-SecureString $pfxPass -AsPlainText -Force) | Out-Null

    Write-Host '[msix] Signing package (self-signed; the Store re-signs on submission)...'
    # Sign straight from the certificate store (thumbprint-pinned) -- more reliable than
    # the .pfx round-trip, which intermittently fails with "SignerSign() failed".
    $signed = $false
    $signVariants = @(
        @('/fd', 'SHA256', '/td', 'SHA256', '/tr', 'https://timestamp.digicert.com'),
        @('/fd', 'SHA256')
    )
    foreach ($signArgs in $signVariants) {
        & $signtool sign @signArgs /a /sha1 $cert.Thumbprint $msixPath
        if ($LASTEXITCODE -eq 0) { $signed = $true; break }
        Write-Host '[msix] Signing attempt failed -- trying the next variant...' -ForegroundColor Yellow
    }
    if (-not $signed) {
        # last resort: the exported .pfx
        & $signtool sign /fd SHA256 /f $pfx /p $pfxPass $msixPath
        if ($LASTEXITCODE -ne 0) { Fail "signtool failed (exit $LASTEXITCODE)" }
    }
} finally {
    # 含私钥的临时导出文件绝不留在构建目录（含中途失败路径）
    if (Test-Path $pfx) { Remove-Item $pfx -Force }
}

# ------------------------------------------------------------------ verify --
# NOTE: this SDK build of makeappx has no `validate` sub-command, so verification is
# done with signtool (signature chain + timestamp) plus a package content listing.
# makeappx pack already performed manifest schema validation and checked that every
# file referenced by the manifest exists.
Write-Host '[msix] Verifying signature...'
# signtool always walks the certificate chain, and the packaging cert is
# self-signed, so it reports "not trusted by the trust provider". That is
# EXPECTED here: the Store re-signs the package with its own Microsoft
# certificate on submission. Only a genuinely broken signature is a problem.
$prevEA = $ErrorActionPreference
$ErrorActionPreference = 'Continue'   # signtool writes diagnostics to stderr
$verifyOut = (& $signtool verify /v $msixPath 2>&1 | Out-String)
$verifyExit = $LASTEXITCODE
$ErrorActionPreference = $prevEA
$verifyOut -split "`r?`n" | Where-Object { $_ -match 'SignTool|warning|error|timestamped' } | ForEach-Object { Write-Host "         $_" }
if ($verifyExit -ne 0 -and $verifyOut -notmatch 'not trusted by the trust provider') {
    # 只有「自签根不受信任」是预期情况；其余失败说明签名本身坏了，不能只打警告
    Fail 'signature verification failed for a reason other than the untrusted self-signed root'
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($msixPath)
try {
    $entries = @($zip.Entries | ForEach-Object { $_.FullName })

    Write-Host '[msix] package content:'
    $entries | ForEach-Object { Write-Host "         $_" }

    # ---- 依赖替换验证 ①：必需项齐全 -----------------------------------------
    $depErrors = @()
    $required = @('AppxManifest.xml', 'AppxBlockMap.xml', '[Content_Types].xml', 'AppxSignature.p7x') + $allowedBinaries
    foreach ($need in $required) {
        if ($entries -notcontains $need) { $depErrors += "missing required entry: $need" }
    }

    # ---- 依赖替换验证 ②：包内二进制白名单（任何外部第三方库都会在此被拒） ----
    $forbiddenNames = @('ffmpeg.exe', 'ffprobe.exe', 'sacd_extract.exe', 'libffmpeg.so', 'avcodec.dll', 'ffmpeg.dll')
    foreach ($e in $entries) {
        $name = [IO.Path]::GetFileName($e)
        $ext = [IO.Path]::GetExtension($e).ToLowerInvariant()
        if ($e -match '(^|/)bin/') { $depErrors += "forbidden bin/ directory entry: $e" }
        if ($forbiddenNames -contains $name) { $depErrors += "third-party prebuilt binary: $e" }
        if ($ext -in @('.exe', '.dll', '.so', '.lib', '.def', '.a', '.dylib', '.pyd')) {
            if ($allowedBinaries -notcontains $e) { $depErrors += "binary outside self-built whitelist: $e" }
        }
    }

    # ---- 依赖替换验证 ③：包内 DLL 与自编译源逐字节 SHA256 一致 ---------------
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $dllReport = @()
    foreach ($dll in $ffmpegDlls) {
        $entry = $zip.Entries | Where-Object { $_.FullName -eq $dll } | Select-Object -First 1
        if (-not $entry) { continue }
        $stream = $entry.Open()
        try { $packed = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $stream.Dispose() }
        $source = (Get-FileHash -Path (Join-Path $ffmpegBin $dll) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($packed -ne $source) { $depErrors += "SHA256 mismatch (not the self-built binary): $dll" }
        $dllReport += [pscustomobject]@{
            name = $dll; sha256 = $packed; size = $entry.Length
            matchesSelfBuilt = ($packed -eq $source)
        }
    }
    $sha.Dispose()

    if ($depErrors.Count -gt 0) {
        foreach ($err in $depErrors) { Write-Host "[msix] DEPENDENCY ERROR: $err" -ForegroundColor Red }
        Fail 'MSIX dependency verification failed -- package is not self-built-only'
    }
    Write-Host "[msix] dependency check : PASS ($($ffmpegDlls.Count) DLLs byte-identical to self-built source, 0 third-party binaries)"

    # ---- 依赖审计清单（包外产物，供复核 / 存档 / CI 归档）--------------------
    $audit = [ordered]@{
        package = [IO.Path]::GetFileName($msixPath)
        version = $Version
        generatedAt = (Get-Date).ToString('o')
        ffmpeg = [ordered]@{
            source = $FfmpegDir
            version = $ffmpegVersion
            buildConfig = 'thirdparty/ffconfigure.sh (MSVC --enable-shared --disable-programs)'
            feature = 'ffmpeg-decode (Cargo default feature)'
            dlls = $dllReport
        }
        sacd = [ordered]@{
            implementation = 'pure Rust src/library/sacd.rs compiled into TPlayer.exe'
            dstDecoder = 'self-built libavcodec (in-process); no sacd_extract.exe'
        }
        excludedThirdPartyBinaries = @('bin/ffmpeg.exe', 'bin/ffprobe.exe', 'bin/sacd_extract.exe')
        binaryWhitelist = $allowedBinaries
        exeSha256 = (Get-FileHash -Path $appExe -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $auditPath = Join-Path $outDir ("TPlayer_{0}_x64.deps.json" -f $Version)
    [IO.File]::WriteAllText($auditPath, ($audit | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding($false)))
    Write-Host "[msix] dependency audit : $auditPath"
} finally { $zip.Dispose() }

# ---- 独立复核：PE 导入表 / 依赖闭环 / 白名单 / SHA256 -----------------------
# 上面的自检与打包在同一脚本里，这里再用独立脚本复核一次（可用作 CI 归档步骤），
# 任何自编译来源不符或第三方库混入都会让打包整体失败。
# -Smoke（解包启动进程）不在此处自动执行，发布前手动跑一次即可。
$verifyScript = Join-Path $PSScriptRoot 'verify-msix-deps.ps1'
if (Test-Path $verifyScript) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File $verifyScript -MsixPath $msixPath -FfmpegDir $FfmpegDir
    if ($LASTEXITCODE -ne 0) { Fail 'independent MSIX dependency verification failed' }
}

Write-Host ("[msix] package size     : {0} MB" -f [math]::Round((Get-Item $msixPath).Length / 1MB, 1))
Write-Host ("[msix] package          : {0}" -f $msixPath)

Write-Host '[msix] Syncing website release manifest...'
& node (Join-Path $root 'scripts\sync-website-releases.mjs')
if ($LASTEXITCODE -ne 0) { Fail 'website release manifest sync failed' }

Write-Host '[msix] Done.'

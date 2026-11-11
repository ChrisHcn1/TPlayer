<#
.SYNOPSIS
    验证 MSIX 包只含「自编译 FFmpeg + 编译进 exe 的 Rust SACD 解码」依赖，
    并在解包环境验证这些自编译 DLL 能被 TPlayer.exe 正常加载。

.DESCRIPTION
    独立复核（不依赖 build-msix.ps1 的自检），可用于 CI / 发布前归档：

      ① 包内容白名单：只允许 TPlayer.exe + 自编译 FFMPEG_DIR/bin 下的 DLL，
         任何其它 .exe/.dll/.so/.lib/.def、bin/ 目录、ffmpeg/ffprobe/sacd_extract
         等第三方预编译可执行文件都会导致失败。
      ② 来源一致性：包内每个 DLL 与自编译源目录逐字节 SHA256 比对。
      ③ PE 导入表：解析 TPlayer.exe 的 IMAGE_IMPORT_DESCRIPTOR，确认它链接的
         正是这批自编译 DLL（不是系统 PATH 里的其它 FFmpeg 版本）。
      ④ 依赖闭环：解析包内每个二进制的导入表，除 Windows/MSVC 运行时白名单外，
         不得引用任何不在包内的第三方解码库。
      ⑤ 可选 -Smoke：解包到临时目录后，先用 LoadLibraryExW 按包内布局逐个真实
         加载 7 个自编译 DLL（连带解析其导入表），再启动 TPlayer.exe 观察 5 秒，
         确认进程未因 DLL 加载失败而立即退出、自编译 DLL 进入进程模块列表。
         已有 TPlayer 实例运行时因单实例互斥体会跳过 GUI 检查并给出提示。

.PARAMETER MsixPath
    待验证的 .msix；留空时取 src-tauri/target/release/bundle/msix 下最新一个。

.PARAMETER FfmpegDir
    自编译 FFmpeg 安装根目录；留空时与 build-msix.ps1 一样读取
    src-tauri/.cargo/config.toml 的 FFMPEG_DIR（即链接期使用的同一份产物）。

.PARAMETER Smoke
    执行第 ⑤ 步运行时冒烟（会短暂启动应用窗口，随后自动结束进程）。

.EXAMPLE
    pwsh -NoProfile -File scripts/verify-msix-deps.ps1
    pwsh -NoProfile -File scripts/verify-msix-deps.ps1 -Smoke
#>
[CmdletBinding()]
param(
    [string]$MsixPath = '',
    [string]$FfmpegDir = '',
    [switch]$Smoke
)

$ErrorActionPreference = 'Stop'
$root     = Split-Path -Parent $PSScriptRoot
$srcTauri = Join-Path $root 'src-tauri'
$failures = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]

function Warn([string]$m) { $warnings.Add($m) | Out-Null }
function Fail([string]$m) { $failures.Add($m) | Out-Null }

# ------------------------------------------------------------- locate inputs --
if (-not $MsixPath) {
    $bundle = Join-Path $srcTauri 'target\release\bundle\msix'
    $latest = Get-ChildItem $bundle -Filter '*.msix' -File -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $latest) { throw "no MSIX found under $bundle" }
    $MsixPath = $latest.FullName
}
if (-not (Test-Path $MsixPath)) { throw "MSIX not found: $MsixPath" }
$MsixPath = (Resolve-Path $MsixPath).Path

if (-not $FfmpegDir) {
    $cfg = Join-Path $srcTauri '.cargo\config.toml'
    if (Test-Path $cfg) {
        $hit = Select-String -Path $cfg -Pattern '^\s*FFMPEG_DIR\s*=\s*"([^"]+)"' | Select-Object -First 1
        if ($hit) { $FfmpegDir = $hit.Matches[0].Groups[1].Value }
    }
}
if (-not $FfmpegDir) { $FfmpegDir = Join-Path $root 'thirdparty\ffmpeg-8.0.3-build' }
$FfmpegDir = [IO.Path]::GetFullPath($FfmpegDir)
$ffmpegBin = Join-Path $FfmpegDir 'bin'

# 白名单直接取自「自编译安装目录」本身：包里只能有这些 DLL，一个不多一个不少。
$srcDlls = @(Get-ChildItem $ffmpegBin -Filter '*.dll' -File -ErrorAction SilentlyContinue |
    Select-Object -ExpandProperty Name | Sort-Object)
if ($srcDlls.Count -eq 0) { throw "no self-built DLLs found in $ffmpegBin" }
$allowedBinaries = @('TPlayer.exe') + $srcDlls

Write-Host "[verify] MSIX          : $MsixPath"
Write-Host "[verify] self-built    : $FfmpegDir ($($srcDlls.Count) DLLs)"

# --------------------------------------------------------------- PE helpers --
function Read-U16([byte[]]$b, [int]$o) { [BitConverter]::ToUInt16($b, $o) }
function Read-U32([byte[]]$b, [int]$o) { [BitConverter]::ToUInt32($b, $o) }

function RvaToOffset([byte[]]$b, [int]$pe, [uint32]$rva) {
    # PE 布局：COFF File Header 起于 $pe+4（20 字节），NumberOfSections 在 +2，
    # SizeOfOptionalHeader 在 +16；Optional Header 起于 $pe+24。
    $numSec = Read-U16 $b ($pe + 4 + 2)
    $optSize = Read-U16 $b ($pe + 4 + 16)
    $secOff = $pe + 24 + $optSize
    for ($i = 0; $i -lt $numSec; $i++) {
        $s = $secOff + $i * 40
        if ($s + 40 -gt $b.Length) { break }
        $va = Read-U32 $b ($s + 12)
        $vs = Read-U32 $b ($s + 8)
        $rawSize = Read-U32 $b ($s + 16)
        $rawPtr = Read-U32 $b ($s + 20)
        $span = [Math]::Max($vs, $rawSize)
        if ($rva -ge $va -and $rva -lt ($va + $span)) {
            return [int]($rawPtr + ($rva - $va))
        }
    }
    return -1
}

function Get-PeImports([byte[]]$b) {
    if ($b.Length -lt 64 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { return @() }
    $pe = [int](Read-U32 $b 0x3C)
    if ($pe + 24 + 112 -gt $b.Length) { return @() }
    if ([Text.Encoding]::ASCII.GetString($b, $pe, 4) -ne "PE`0`0") { return @() }
    $magic = Read-U16 $b ($pe + 24)
    $ddOff = if ($magic -eq 0x20b) { $pe + 24 + 112 } else { $pe + 24 + 96 }
    $impRva = Read-U32 $b ($ddOff + 8)
    $impSize = Read-U32 $b ($ddOff + 12)
    if ($impRva -eq 0) { return @() }
    $off = RvaToOffset $b $pe $impRva
    if ($off -lt 0) { return @() }
    $names = New-Object System.Collections.Generic.List[string]
    $max = [Math]::Min(256, [int]($impSize / 20) + 1)
    for ($i = 0; $i -lt $max; $i++) {
        $d = $off + $i * 20
        if ($d + 20 -gt $b.Length) { break }
        $nameRva = Read-U32 $b ($d + 12)
        if ($nameRva -eq 0) { break }
        $nOff = RvaToOffset $b $pe $nameRva
        if ($nOff -lt 0 -or $nOff -ge $b.Length) { continue }
        $end = $nOff
        while ($end -lt $b.Length -and $b[$end] -ne 0) { $end++ }
        if ($end -gt $nOff) { $names.Add([Text.Encoding]::ASCII.GetString($b, $nOff, $end - $nOff)) }
    }
    return $names.ToArray()
}

# Windows / MSVC 运行时：属于平台组件，不是第三方解码库。
$systemDlls = @(
    'KERNEL32.dll', 'KERNELBASE.dll', 'USER32.dll', 'GDI32.dll', 'ADVAPI32.dll',
    'SHELL32.dll', 'SHLWAPI.dll', 'ole32.dll', 'OLEAUT32.dll', 'ntdll.dll',
    'msvcrt.dll', 'ucrtbase.dll', 'MSVCP140.dll', 'VCRUNTIME140.dll',
    'VCRUNTIME140_1.dll', 'bcrypt.dll', 'CRYPT32.dll', 'WINTRUST.dll',
    'WS2_32.dll', 'SECUR32.dll', 'RPCRT4.dll', 'COMDLG32.dll', 'VERSION.dll',
    'WINMM.dll', 'IMM32.dll', 'SETUPAPI.dll', 'POWRPROF.dll', 'IPHLPAPI.DLL',
    'PSAPI.DLL', 'dbghelp.dll', 'dwmapi.dll', 'UxTheme.dll', 'AVRT.dll',
    'd3d11.dll', 'dxgi.dll', 'dcomp.dll', 'MF.dll', 'MFPLAT.DLL', 'PROPSYS.dll',
    'OLEACC.dll', 'WTSAPI32.dll', 'USERENV.dll', 'NETAPI32.dll', 'WININET.dll',
    'urlmon.dll', 'Normaliz.dll', 'Cabinet.dll', 'MSIMG32.dll', 'WINSPOOL.DRV',
    'bcryptprimitives.dll', 'combase.dll', 'comctl32.dll'
)

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($MsixPath)
$stage = ''
try {
    $entries = @($zip.Entries)

    # ---- ① 包内容白名单 -----------------------------------------------------
    $names = @($entries | ForEach-Object { $_.FullName })
    foreach ($need in @('AppxManifest.xml', 'AppxBlockMap.xml', '[Content_Types].xml', 'AppxSignature.p7x')) {
        if ($names -notcontains $need) { Fail "missing package entry: $need" }
    }
    $forbiddenNames = @('ffmpeg.exe', 'ffprobe.exe', 'sacd_extract.exe', 'libffmpeg.so', 'ffmpeg.dll', 'avcodec.dll')
    foreach ($e in $names) {
        $file = [IO.Path]::GetFileName($e)
        $ext = [IO.Path]::GetExtension($e).ToLowerInvariant()
        if ($e -match '(^|/)bin/') { Fail "forbidden bin/ directory: $e" }
        if ($forbiddenNames -contains $file) { Fail "third-party prebuilt binary present: $e" }
        if ($ext -in @('.exe', '.dll', '.so', '.lib', '.def', '.a', '.dylib', '.pyd')) {
            if ($allowedBinaries -notcontains $e) { Fail "binary outside self-built whitelist: $e" }
        }
    }
    foreach ($dll in $srcDlls) {
        if ($names -notcontains $dll) { Fail "self-built DLL missing from package: $dll (not flat at package root?)" }
    }
    if ($names -notcontains 'TPlayer.exe') { Fail 'TPlayer.exe missing from package' }

    # ---- ② 逐字节 SHA256 与自编译源比对 ------------------------------------
    $sha = [Security.Cryptography.SHA256]::Create()
    foreach ($dll in $srcDlls) {
        $entry = $entries | Where-Object { $_.FullName -eq $dll } | Select-Object -First 1
        if (-not $entry) { continue }
        $s = $entry.Open()
        try { $packed = [BitConverter]::ToString($sha.ComputeHash($s)).Replace('-', '').ToLowerInvariant() }
        finally { $s.Dispose() }
        $orig = (Get-FileHash -Path (Join-Path $ffmpegBin $dll) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($packed -ne $orig) { Fail "SHA256 mismatch, not the self-built binary: $dll" }
    }
    $sha.Dispose()
    Write-Host "[verify] ①② content+hash : $($srcDlls.Count) DLLs checked"

    # ---- ③④ PE 导入表 / 依赖闭环 -------------------------------------------
    $exeEntry = $entries | Where-Object { $_.FullName -eq 'TPlayer.exe' } | Select-Object -First 1
    if ($exeEntry) {
        $s = $exeEntry.Open()
        $ms = New-Object IO.MemoryStream
        try { $s.CopyTo($ms); $exeBytes = $ms.ToArray() } finally { $s.Dispose(); $ms.Dispose() }
        $imports = @(Get-PeImports $exeBytes)
        if ($imports.Count -eq 0) { Fail 'cannot parse TPlayer.exe PE import table (self-built linkage unverified)' }
        # 链接器只会把「实际引用了符号」的库写入导入表：avfilter / swscale 等可能
        # 仅作为其它自编译 DLL 的传递依赖存在，不要求出现在 exe 的导入表里。
        # 因此判据是「至少链接了一个自编译 libav*，且所有 libav* 导入都在包内」，
        # 而不是「7 个 DLL 全部出现在 exe 导入表」。
        $linked = @($srcDlls | Where-Object { $imports -contains $_ })
        if ($linked.Count -eq 0) {
            Fail 'TPlayer.exe is not linked against any self-built FFmpeg DLL (rebuild with the default ffmpeg-decode feature)'
        }
        Write-Host "[verify] ③ exe imports  : $($imports.Count) DLLs, $($linked.Count) self-built linked: $($linked -join ', ')"
        $transitive = @($srcDlls | Where-Object { $imports -notcontains $_ })
        if ($transitive.Count -gt 0) {
            Write-Host "[verify]    shipped as transitive deps: $($transitive -join ', ')" -ForegroundColor DarkGray
        }

        foreach ($n in $imports) {
            if (($systemDlls -notcontains $n) -and ($allowedBinaries -notcontains $n) -and
                ($n -notlike 'api-ms-win-*') -and ($n -notlike 'ext-ms-win-*')) {
                # 第三方解码库名一律视为致命错误；其它未列出的 Windows 组件仅提示复核
                if ($n -match '^(av|sw|libav|libsw|ffmpeg|ffprobe|sacd|postproc|x264|x265|libx|libvpx)') {
                    Fail "TPlayer.exe imports a third-party decoder DLL not in the package: $n"
                } else {
                    Warn "TPlayer.exe imports non-whitelisted DLL (review if a platform component): $n"
                }
            }
        }
    }
    foreach ($dll in $srcDlls) {
        $entry = $entries | Where-Object { $_.FullName -eq $dll } | Select-Object -First 1
        if (-not $entry) { continue }
        $s = $entry.Open()
        $ms = New-Object IO.MemoryStream
        try { $s.CopyTo($ms); $bytes = $ms.ToArray() } finally { $s.Dispose(); $ms.Dispose() }
        $imports = @(Get-PeImports $bytes)
        foreach ($imp in $imports) {
            if (($systemDlls -notcontains $imp) -and
                ($allowedBinaries -notcontains $imp) -and
                ($imp -notlike 'api-ms-win-*') -and ($imp -notlike 'ext-ms-win-*')) {
                Warn "$dll imports non-whitelisted DLL: $imp"
            }
        }
    }
    Write-Host '[verify] ④ dependency closure checked'
} finally {
    $zip.Dispose()
}

# ---- ⑤ 运行时冒烟：解包后加载自编译 DLL，并尝试启动应用 ------------------------
if ($Smoke -and $failures.Count -eq 0) {
    $stage = Join-Path $env:TEMP ('tplayer-msix-smoke-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    $proc = $null
    try {
        [IO.Compression.ZipFile]::ExtractToDirectory($MsixPath, $stage)
        $exe = Join-Path $stage 'TPlayer.exe'
        if (-not (Test-Path $exe)) { Fail 'TPlayer.exe missing after extraction' }
        else {
            # ⑤a 真实加载测试：以包内布局（DLL 与 exe 同级）LoadLibraryExW 每个
            # 自编译 DLL，连带解析其导入表。缺任一 DLL / 依赖错位都会返回 NULL。
            # 这一步不依赖 GUI 进程，因而不受「单实例互斥体」影响。
            Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TPlayerMsixSmoke {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool FreeLibrary(IntPtr module);
}
'@
            # LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            $flags = [uint32](0x100 -bor 0x1000)
            $loadedOk = 0
            foreach ($dll in $srcDlls) {
                $h = [TPlayerMsixSmoke]::LoadLibraryExW((Join-Path $stage $dll), [IntPtr]::Zero, $flags)
                if ($h -eq [IntPtr]::Zero) {
                    $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
                    Fail "cannot load self-built $dll from package layout (Win32 error $code)"
                } else {
                    [void][TPlayerMsixSmoke]::FreeLibrary($h)
                    $loadedOk++
                }
            }
            Write-Host "[verify] ⑤a load test   : $loadedOk/$($srcDlls.Count) self-built DLLs loaded from package layout"

            # ⑤b 应用启动冒烟。TPlayer 使用全局单实例互斥体；若用户已开着播放器，
            # 第二个进程会「聚焦旧窗口后立即退出」，这是设计行为而非 DLL 加载失败。
            # 此时跳过 GUI 检查并给出可操作提示，避免误报。
            $others = @(Get-Process -Name 'TPlayer' -ErrorAction SilentlyContinue)
            if ($others.Count -gt 0) {
                Warn "another TPlayer instance is running (PID $($others.Id -join ', ')); single-instance mutex makes a second process exit immediately, GUI smoke skipped. Close other instances and re-run -Smoke for the full check."
            } else {
                $proc = Start-Process -FilePath $exe -WorkingDirectory $stage -PassThru
                Start-Sleep -Seconds 5
                $proc.Refresh()
                if ($proc.HasExited) {
                    Fail "TPlayer.exe exited immediately (exit=$($proc.ExitCode)) -- a DLL failed to load"
                } else {
                    $loaded = @($proc.Modules | ForEach-Object { $_.ModuleName })
                    $linked = @($srcDlls | Where-Object { $loaded -contains $_ })
                    if ($linked.Count -eq 0) {
                        Fail 'TPlayer.exe started but no self-built FFmpeg DLL is in its module list'
                    }
                    Write-Host "[verify] ⑤b gui smoke   : process alive, $($linked.Count) self-built DLLs in module list"
                }
            }
        }
    } catch {
        Fail "smoke test error: $($_.Exception.Message)"
    } finally {
        if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# ------------------------------------------------------------------- report --
foreach ($w in $warnings) { Write-Host "[verify] WARN: $w" -ForegroundColor Yellow }
foreach ($f in $failures) { Write-Host "[verify] FAIL: $f" -ForegroundColor Red }
if ($failures.Count -gt 0) {
    Write-Host "[verify] RESULT: FAIL ($($failures.Count) errors)" -ForegroundColor Red
    exit 1
}
Write-Host "[verify] RESULT: PASS -- self-built-only dependencies, $($warnings.Count) warnings" -ForegroundColor Green
exit 0

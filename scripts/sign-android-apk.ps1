<#
  给 Tauri/Gradle 产出的 release APK 签名，生成可直接安装的 TPlayer.apk。

  背景：tauri android build 在未配置 signingConfig 时，Gradle 只会产出
  *-release-unsigned.apk。Android 拒绝安装未签名 APK，表现为「应用未安装 /
  解析软件包时出现问题」。debug 包由 Gradle 用 debug.keystore 自动签名所以能装，
  release 包没有签名 → 这正是「release 装不上、debug 能装」的原因。

  用法：
    pwsh scripts/sign-android-apk.ps1                      # 自动找 unsigned APK
    pwsh scripts/sign-android-apk.ps1 -ShowDebug          # 同时打印 apksigner 详细输出
    pwsh scripts/sign-android-apk.ps1 -Keystore <path> -StorePassword <pwd> `
        -KeyAlias <alias> -KeyPassword <pwd>              # 正式签名

  正式发布请用环境变量提供密钥（脚本不把密码写进仓库）：
    TPLAYER_KEYSTORE / TPLAYER_KEYSTORE_PASSWORD / TPLAYER_KEY_ALIAS / TPLAYER_KEY_PASSWORD
  未配置时回退到 ~/.android/debug.keystore（仅用于本地自测/侧载，禁止上架）。
#>
param(
    [string]$Apk = '',
    [string]$Output = '',
    [string]$Keystore = '',
    [string]$StorePassword = '',
    [string]$KeyAlias = '',
    [string]$KeyPassword = '',
    [switch]$ShowDebug
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

# ---- 1. 定位 unsigned APK -------------------------------------------------
$releaseDir = Join-Path $root 'src-tauri/gen/android/app/build/outputs/apk/universal/release'
if (-not $Apk) {
    if (-not (Test-Path $releaseDir)) {
        throw "找不到 release 产物目录：$releaseDir`n请先运行 scripts/build-android.ps1"
    }
    $candidates = @(Get-ChildItem $releaseDir -Filter '*-release-unsigned.apk' -ErrorAction SilentlyContinue)
    if ($candidates.Count -eq 0) {
        throw "目录中没有 *-release-unsigned.apk：$releaseDir"
    }
    # 优先 universal 包（含全部 ABI），其次取第一个
    $pick = $candidates | Where-Object { $_.Name -like '*universal*' } | Select-Object -First 1
    if (-not $pick) { $pick = $candidates[0] }
    $Apk = $pick.FullName
}
if (-not (Test-Path $Apk)) { throw "APK 不存在：$Apk" }

if (-not $Output) {
    # 持久化产物名：无论构建环境如何，最终签名包始终为 TPlayer.apk
    $Output = Join-Path (Split-Path $Apk -Parent) 'TPlayer.apk'
}

# ---- 2. 定位 build-tools（zipalign / apksigner）---------------------------
$sdk = $env:ANDROID_HOME
if (-not $sdk) { $sdk = $env:ANDROID_SDK_ROOT }
if (-not $sdk) { $sdk = Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
$btRoot = Join-Path $sdk 'build-tools'
if (-not (Test-Path $btRoot)) { throw "找不到 Android build-tools：$btRoot" }
$bt = Get-ChildItem $btRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
$apksigner = Join-Path $bt.FullName 'apksigner.bat'
$zipalign = Join-Path $bt.FullName 'zipalign.exe'
if (-not (Test-Path $apksigner)) { throw "缺少 apksigner：$apksigner" }
if (-not (Test-Path $zipalign)) { throw "缺少 zipalign：$zipalign" }
Write-Host "build-tools: $($bt.Name)"

# ---- 3. keystore：环境变量 > 参数 > debug.keystore -----------------------
if (-not $Keystore) { $Keystore = $env:TPLAYER_KEYSTORE }
if (-not $StorePassword) { $StorePassword = $env:TPLAYER_KEYSTORE_PASSWORD }
if (-not $KeyAlias) { $KeyAlias = $env:TPLAYER_KEY_ALIAS }
if (-not $KeyPassword) { $KeyPassword = $env:TPLAYER_KEY_PASSWORD }

$usingDebugKey = $false
if (-not $Keystore) {
    $Keystore = Join-Path $env:USERPROFILE '.android/debug.keystore'
    $usingDebugKey = $true
}
if (-not (Test-Path $Keystore)) { throw "keystore 不存在：$Keystore" }
if (-not $StorePassword) {
    if ($usingDebugKey) { $StorePassword = 'android' }
    else { throw '未设置密钥库密码（用 -StorePassword 或 TPLAYER_KEYSTORE_PASSWORD）' }
}
if (-not $KeyAlias) {
    if ($usingDebugKey) { $KeyAlias = 'androiddebugkey' }
    else { throw '未设置密钥别名（用 -KeyAlias 或 TPLAYER_KEY_ALIAS）' }
}
if (-not $KeyPassword) { $KeyPassword = $StorePassword }

if ($usingDebugKey) {
    Write-Warning '使用 Android debug.keystore 签名：仅供本地自测 / 侧载，不可用于应用商店发布。'
    Write-Warning '与车机上已安装的 debug 版签名一致，可直接覆盖安装（不会报签名冲突）。'
}

# ---- 4. zipalign（必须在 apksigner 之前）----------------------------------
# Windows PowerShell 5.1 在 $ErrorActionPreference='Stop' 时会把原生命令写到 stderr 的
# 警告也当成终止错误。Java 25 下的 apksigner 会输出 native-access 警告，签名其实成功，
# 但脚本会误判失败。这里只在调用原生工具期间放宽错误偏好，随后仍以退出码为准。
function Invoke-NativeWithWarnings {
    param([scriptblock]$Command)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Command }
    finally { $ErrorActionPreference = $previous }
    return $LASTEXITCODE
}

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("tplayer-aligned-{0}.apk" -f ([guid]::NewGuid().ToString('N')))
try {
    $exitCode = Invoke-NativeWithWarnings {
        & $zipalign -f -p 4 $Apk $temp 2>&1 | ForEach-Object { if ($ShowDebug) { Write-Host $_ } }
    }
    if ($exitCode -ne 0) { throw "zipalign 失败（exit $exitCode）" }
    if (-not (Test-Path $temp)) { throw 'zipalign 未生成输出文件' }

    # ---- 5. apksigner 签名（以 v2 为主、关闭 v3）----------------------------
    # 车机安装失败的根因：默认方案会优先使用 APK Signature Scheme v3，而不少定制车机
    # ROM 的 v3 校验实现有缺陷，只认 v1(JAR)/v2，表现为「解析软件包时出现问题」。
    # 这里关闭 v3、以 v2 为主。v1 在 EC 密钥（如 debug.keystore）下会被 apksigner
    # 自动忽略（JAR 签名不支持 EC），不影响结果；正式 RSA 密钥下 v1 也会一并生成。
    # 不改变 APK manifest 里声明的 minSdk（仍为 28）。
    $signArgs = @(
        'sign',
        '--ks', $Keystore,
        '--ks-key-alias', $KeyAlias,
        '--ks-pass', "pass:$StorePassword",
        '--key-pass', "pass:$KeyPassword",
        '--min-sdk-version', '21',
        '--v1-signing-enabled', 'true',
        '--v2-signing-enabled', 'true',
        '--v3-signing-enabled', 'false',
        '--out', $Output
    )
    $exitCode = Invoke-NativeWithWarnings {
        & $apksigner @signArgs $temp 2>&1 | ForEach-Object { Write-Host $_ }
    }
    if ($exitCode -ne 0) { throw "apksigner 签名失败（exit $exitCode）" }

    # ---- 6. 校验签名 ------------------------------------------------------
    $exitCode = Invoke-NativeWithWarnings {
        & $apksigner verify --verbose --print-certs $Output 2>&1 | ForEach-Object { Write-Host $_ }
    }
    if ($exitCode -ne 0) { throw "签名校验失败（exit $exitCode）" }
}
finally {
    if (Test-Path $temp) { Remove-Item $temp -Force -ErrorAction SilentlyContinue }
}

$f = Get-Item $Output
Write-Host ''
Write-Host "已签名 APK：$($f.FullName)"
Write-Host ("大小：{0:N1} MB" -f ($f.Length / 1MB))

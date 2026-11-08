# Syncs versioned Android sources into the gitignored Tauri `gen/android` project.
# Run this after every `cargo tauri android init`, before `cargo tauri android build`.
# Usage: pwsh -NoProfile -File scripts/sync-android-sources.ps1
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$androidApp = Join-Path $root 'src-tauri/gen/android/app/src/main'

if (-not (Test-Path $androidApp)) {
    throw 'Android project not found. Run "cargo tauri android init" first.'
}

# 1. SAF plugin Kotlin source
$safSrc = Join-Path $root 'src-tauri/android/saf/SafPlugin.kt'
$safDestDir = Join-Path $androidApp 'java/com/tplayer/saf'
New-Item -ItemType Directory -Path $safDestDir -Force | Out-Null
Copy-Item $safSrc (Join-Path $safDestDir 'SafPlugin.kt') -Force
Write-Host 'synced SafPlugin.kt'

# 1b. Window insets plugin Kotlin source (status bar / gesture bar avoidance)
$insetsSrc = Join-Path $root 'src-tauri/android/insets/InsetsPlugin.kt'
$insetsDestDir = Join-Path $androidApp 'java/com/tplayer/insets'
New-Item -ItemType Directory -Path $insetsDestDir -Force | Out-Null
Copy-Item $insetsSrc (Join-Path $insetsDestDir 'InsetsPlugin.kt') -Force
Write-Host 'synced InsetsPlugin.kt'

# 1c. edge-to-edge Activity (gen/ is gitignored, keep this source versioned)
$activitySrc = Join-Path $root 'src-tauri/android/MainActivity.kt'
Copy-Item $activitySrc (Join-Path $androidApp 'java/com/tplayer/MainActivity.kt') -Force
Write-Host 'synced MainActivity.kt'

# 1d. MediaSession controller + foreground service (bluetooth / headset / lock-screen controls)
$mediaSrcDir = Join-Path $root 'src-tauri/android/media'
$mediaDestDir = Join-Path $androidApp 'java/com/tplayer/media'
New-Item -ItemType Directory -Path $mediaDestDir -Force | Out-Null
foreach ($name in @('MediaSessionController.kt', 'MediaPlaybackService.kt')) {
    Copy-Item (Join-Path $mediaSrcDir $name) (Join-Path $mediaDestDir $name) -Force
    Write-Host "synced $name"
}

# 2. Manifest permissions (idempotent). SAF itself needs no storage permission,
#    but MediaStore fallback and media notifications do.
$manifest = Join-Path $androidApp 'AndroidManifest.xml'
$text = Get-Content $manifest -Raw
if ($text -notmatch 'READ_MEDIA_AUDIO') {
    $anchor = '<uses-permission android:name="android.permission.INTERNET" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.READ_MEDIA_AUDIO" />',
        '    <uses-permission android:name="android.permission.READ_EXTERNAL_STORAGE" android:maxSdkVersion="32" />',
        '    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />',
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />',
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added Android manifest permissions'
} else {
    Write-Host 'Android manifest permissions already present'
}

# 2b. Foreground media-playback service declaration (idempotent).
#     Android 14+ (targetSdk 34+) requires foregroundServiceType="mediaPlayback".
if ($text -notmatch 'MediaPlaybackService') {
    $serviceAnchor = '    </application>'
    $declaration = @(
        '        <service',
        '            android:name=".MediaPlaybackService"',
        '            android:exported="false"',
        '            android:foregroundServiceType="mediaPlayback" />',
        $serviceAnchor
    ) -join "`r`n"
    if (-not $text.Contains($serviceAnchor)) { throw "Manifest service anchor not found" }
    $text = $text.Replace($serviceAnchor, $declaration)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added MediaPlaybackService manifest declaration'
} else {
    Write-Host 'MediaPlaybackService manifest declaration already present'
}

# 2c. Legacy manifests created before foreground service support still need the
#     two permissions even though READ_MEDIA_AUDIO was already injected above.
if ($text -notmatch 'FOREGROUND_SERVICE_MEDIA_PLAYBACK') {
    $permAnchor = '    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />'
    $permExtra = @(
        $permAnchor,
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />',
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    ) -join "`r`n"
    if (-not $text.Contains($permAnchor)) { throw "Manifest permission anchor not found" }
    $text = $text.Replace($permAnchor, $permExtra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added foreground service permissions'
}

# 3. Launcher icons from the project master icon
& (Join-Path $PSScriptRoot 'generate-android-icons.ps1')

# 4. Debug APK must NOT be flagged debuggable. Some OEM ROMs (HONOR/HUAWEI
#    "Pure mode" etc.) block or immediately kill debuggable apps, which shows up
#    as "installs fine but crashes on launch" on a real device while the emulator
#    works. Keep this idempotent so re-generated projects stay compatible.
$gradle = Join-Path $root 'src-tauri/gen/android/app/build.gradle.kts'
if (Test-Path $gradle) {
    $gradleText = Get-Content $gradle -Raw
    $updated = $gradleText
    $updated = $updated.Replace('isDebuggable = true', 'isDebuggable = false')
    $updated = $updated.Replace('isJniDebuggable = true', 'isJniDebuggable = false')
    if ($updated -ne $gradleText) {
        [System.IO.File]::WriteAllText($gradle, $updated, [System.Text.UTF8Encoding]::new($false))
        Write-Host 'disabled debuggable flag for OEM compatibility'
    } else {
        Write-Host 'debuggable flag already disabled'
    }
} else {
    Write-Host 'app/build.gradle.kts not found; skipped debuggable check'
}

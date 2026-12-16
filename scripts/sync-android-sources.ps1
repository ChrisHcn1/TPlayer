# Syncs versioned Android sources into the gitignored Tauri `gen/android` project.
# Run this after every `cargo tauri android init`, before `cargo tauri android build`.
# Usage: pwsh -NoProfile -File scripts/sync-android-sources.ps1
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$androidApp = Join-Path $root 'src-tauri/gen/android/app/src/main'

if (-not (Test-Path $androidApp)) {
    throw 'Android project not found. Run "cargo tauri android init" first.'
}

# 内容哈希复制：Copy-Item -Force 每次刷新时间戳，会让 Kotlin 增量编译判定为
# 全量改动，每次构建都重编所有插件源码。内容一致时跳过写入，只在真正变化时复制。
function Copy-IfChanged {
    param([string]$Source, [string]$Destination)
    if (-not (Test-Path $Source)) { return $false }
    if (Test-Path $Destination) {
        $srcHash = (Get-FileHash $Source -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash $Destination -Algorithm SHA256).Hash
        if ($srcHash -eq $dstHash) { return $false }
    }
    $destDir = Split-Path $Destination -Parent
    if (-not (Test-Path $destDir)) { New-Item -ItemType Directory -Path $destDir -Force | Out-Null }
    Copy-Item $Source $Destination -Force
    return $true
}

# 1. SAF plugin Kotlin source
$safSrc = Join-Path $root 'src-tauri/android/saf/SafPlugin.kt'
$safDestDir = Join-Path $androidApp 'java/com/tplayer/saf'
if (Copy-IfChanged $safSrc (Join-Path $safDestDir 'SafPlugin.kt')) { Write-Host 'synced SafPlugin.kt' }

# 1b. Window insets plugin Kotlin source (status bar / gesture bar avoidance)
$insetsSrc = Join-Path $root 'src-tauri/android/insets/InsetsPlugin.kt'
$insetsDestDir = Join-Path $androidApp 'java/com/tplayer/insets'
if (Copy-IfChanged $insetsSrc (Join-Path $insetsDestDir 'InsetsPlugin.kt')) { Write-Host 'synced InsetsPlugin.kt' }

# 1c. edge-to-edge Activity (gen/ is gitignored, keep this source versioned)
$activitySrc = Join-Path $root 'src-tauri/android/MainActivity.kt'
if (Copy-IfChanged $activitySrc (Join-Path $androidApp 'java/com/tplayer/MainActivity.kt')) { Write-Host 'synced MainActivity.kt' }
$usbAudioSrc = Join-Path $root 'src-tauri/android/UsbAudioDirect.kt'
if (Test-Path $usbAudioSrc) {
    if (Copy-IfChanged $usbAudioSrc (Join-Path $androidApp 'java/com/tplayer/UsbAudioDirect.kt')) { Write-Host 'synced UsbAudioDirect.kt' }
}

# 1d. MediaSession controller + foreground service (bluetooth / headset / lock-screen controls)
$mediaSrcDir = Join-Path $root 'src-tauri/android/media'
$mediaDestDir = Join-Path $androidApp 'java/com/tplayer/media'
New-Item -ItemType Directory -Path $mediaDestDir -Force | Out-Null
foreach ($name in @(
    'MediaSessionController.kt',
    'MediaPlaybackService.kt',
    'MediaBrowserController.kt'
    # A-09：Media3LibraryService.kt 实验残留已删除（动态 enable 从未实现），
    # 车机浏览统一走 MediaBrowserController（A-07 白名单）。
)) {
    if (Copy-IfChanged (Join-Path $mediaSrcDir $name) (Join-Path $mediaDestDir $name)) { Write-Host "synced $name" }
}

# 1e. Android home-screen widget + boot autoplay receiver
$widgetSrcDir = Join-Path $root 'src-tauri/android/widget'
$widgetDestDir = Join-Path $androidApp 'java/com/tplayer/widget'
if (Test-Path $widgetSrcDir) {
    New-Item -ItemType Directory -Path $widgetDestDir -Force | Out-Null
    foreach ($file in Get-ChildItem $widgetSrcDir -Filter '*.kt') {
        if (Copy-IfChanged $file.FullName (Join-Path $widgetDestDir $file.Name)) { Write-Host "synced widget/$($file.Name)" }
    }
}
$bootSrcDir = Join-Path $root 'src-tauri/android/boot'
$bootDestDir = Join-Path $androidApp 'java/com/tplayer/boot'
if (Test-Path $bootSrcDir) {
    New-Item -ItemType Directory -Path $bootDestDir -Force | Out-Null
    foreach ($file in Get-ChildItem $bootSrcDir -Filter '*.kt') {
        if (Copy-IfChanged $file.FullName (Join-Path $bootDestDir $file.Name)) { Write-Host "synced boot/$($file.Name)" }
    }
}

# 1e-2. Native floating lyrics overlay (system-level WindowManager overlay)
$floatingSrcDir = Join-Path $root 'src-tauri/android/floating'
$floatingDestDir = Join-Path $androidApp 'java/com/tplayer/floating'
New-Item -ItemType Directory -Path $floatingDestDir -Force | Out-Null
foreach ($name in @('FloatingLyricsController.kt')) {
    if (Copy-IfChanged (Join-Path $floatingSrcDir $name) (Join-Path $floatingDestDir $name)) { Write-Host "synced $name" }
}

# 2. Manifest permissions (idempotent). SAF itself needs no storage permission,
#    but MediaStore fallback and media notifications do.
$manifest = Join-Path $androidApp 'AndroidManifest.xml'
$text = Get-Content $manifest -Raw
# targetSdk 36 下 requestLegacyExternalStorage 已完全失效（Android 11+ 忽略），
# 保留只会误导权限模型判断与商店合规审查，生成工程里一律移除。
if ($text.Contains('requestLegacyExternalStorage')) {
    $text = [regex]::Replace($text, '\s*android:requestLegacyExternalStorage="true"', '')
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'removed obsolete requestLegacyExternalStorage from manifest'
}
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

# 2-perm-boot. 车机开机自动续播：接收系统启动广播（含常见 QuickBoot 变体）。
if ($text -notmatch 'RECEIVE_BOOT_COMPLETED') {
    $anchor = '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.RECEIVE_BOOT_COMPLETED" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added RECEIVE_BOOT_COMPLETED permission'
}

# 2a. SYSTEM_ALERT_WINDOW: required by the native floating lyrics WindowManager overlay.
if ($text -notmatch 'SYSTEM_ALERT_WINDOW') {
    $anchor = '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.SYSTEM_ALERT_WINDOW" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added SYSTEM_ALERT_WINDOW permission'
} else {
    Write-Host 'SYSTEM_ALERT_WINDOW permission already present'
}

# 2a-2. WAKE_LOCK: 防止 Doze/Deep Sleep 冻结 native Rust CPU 线程（progress-clock tick
# 在 Android 低功耗模式下仍需持续运行以检测曲末、驱动自动换曲；无 wake lock 时
# 系统会拉长 native 线程的 sleep，导致曲末判定窗口被错过 → 曲目播完卡住不跳下一首）。
if ($text -notmatch 'WAKE_LOCK') {
    $anchor = '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.WAKE_LOCK" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added WAKE_LOCK permission (prevents Doze from freezing native audio thread)'
} else {
    Write-Host 'WAKE_LOCK permission already present'
}

# 2a-3. MODIFY_AUDIO_SETTINGS: 车机插拔音频线 / 切换蓝牙输出源时，AudioManager 的
# setMode / setSpeakerphoneOn / setVolumeControlStream 等 API 需要此权限才能生效。
# 没它时 MediaSessionController 的 AudioDeviceCallback 虽然能监听到路由变化，
# 但 AAudio 路由不会自动跟随系统切换——拔耳机后车机扬声器不出声就是这个原因。
if ($text -notmatch 'MODIFY_AUDIO_SETTINGS') {
    $anchor = '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.MODIFY_AUDIO_SETTINGS" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added MODIFY_AUDIO_SETTINGS permission (car audio route switching)'
} else {
    Write-Host 'MODIFY_AUDIO_SETTINGS permission already present'
}

# 2b-2. MANAGE_EXTERNAL_STORAGE + tools 命名空间。
#       车机/精简 ROM 没有 DocumentsUI 时，应用改用 MediaStore + 存储卷直读来建立曲库；
#       声明该权限后，若用户在系统设置（或车机已预授权）授予「所有文件访问」，
#       即可直接读取 U 盘/移动硬盘上的非媒体文件（ISO/CUE）。tools:ignore 仅压制
#       ScopedStorage 的 lint 告警，不影响编译与功能。
if ($text -notmatch 'MANAGE_EXTERNAL_STORAGE') {
    $anchor = '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PLAYBACK" />'
    $extra = @(
        $anchor,
        '    <uses-permission android:name="android.permission.MANAGE_EXTERNAL_STORAGE" tools:ignore="ScopedStorage" />'
    ) -join "`r`n"
    if (-not $text.Contains($anchor)) { throw "Manifest anchor not found: $anchor" }
    $text = $text.Replace($anchor, $extra)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added MANAGE_EXTERNAL_STORAGE permission'
}
if ($text -notmatch 'xmlns:tools') {
    $text = $text.Replace(
        '<manifest xmlns:android="http://schemas.android.com/apk/res/android">',
        '<manifest xmlns:android="http://schemas.android.com/apk/res/android" xmlns:tools="http://schemas.android.com/tools">'
    )
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added tools namespace to manifest'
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

# 2b-2. Android home-screen widget + boot receiver (idempotent).
if ($text -notmatch 'TPlayerWidgetProvider') {
    $receiverAnchor = '    </application>'
    $receiverDeclaration = @(
        '        <receiver',
        '            android:name=".widget.TPlayerWidgetProvider"',
        '            android:exported="false"',
        '            android:label="TPlayer">',
        '            <intent-filter>',
        '                <action android:name="android.appwidget.action.APPWIDGET_UPDATE" />',
        '            </intent-filter>',
        '            <meta-data',
        '                android:name="android.appwidget.provider"',
        '                android:resource="@xml/tplayer_widget_info" />',
        '        </receiver>',
        $receiverAnchor
    ) -join "`r`n"
    if (-not $text.Contains($receiverAnchor)) { throw "Manifest receiver anchor not found" }
    $text = $text.Replace($receiverAnchor, $receiverDeclaration)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added TPlayerWidgetProvider manifest declaration'
}
if ($text -notmatch 'boot.BootReceiver') {
    $receiverAnchor = '    </application>'
    $receiverDeclaration = @(
        '        <receiver',
        '            android:name=".boot.BootReceiver"',
        '            android:enabled="true"',
        '            android:exported="true"',
        '            android:permission="android.permission.RECEIVE_BOOT_COMPLETED">',
        '            <intent-filter>',
        '                <action android:name="android.intent.action.BOOT_COMPLETED" />',
        '                <action android:name="android.intent.action.QUICKBOOT_POWERON" />',
        '            </intent-filter>',
        '        </receiver>',
        $receiverAnchor
    ) -join "`r`n"
    if (-not $text.Contains($receiverAnchor)) { throw "Manifest receiver anchor not found" }
    $text = $text.Replace($receiverAnchor, $receiverDeclaration)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added BootReceiver manifest declaration'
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

# 2d. CarLife / Android Auto media browser service (platform API, no extra Gradle deps).
#     The intent-filter is how car head units discover the app as a media source.
if ($text -notmatch 'MediaBrowserController') {
    $browserAnchor = '    </application>'
    $browserDeclaration = @(
        '        <service',
        '            android:name=".MediaBrowserController"',
        '            android:exported="true">',
        '            <intent-filter>',
        '                <action android:name="android.media.browse.MediaBrowserService" />',
        '            </intent-filter>',
        '        </service>',
        $browserAnchor
    ) -join "`r`n"
    if (-not $text.Contains($browserAnchor)) { throw "Manifest browser service anchor not found" }
    $text = $text.Replace($browserAnchor, $browserDeclaration)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added MediaBrowserController manifest declaration'
} else {
    Write-Host 'MediaBrowserController manifest declaration already present'
}

# 2d-2. 车机媒体能力声明（AAOS / Android Auto）。
#       仅注册 MediaBrowserService 不足以让车机把应用列为媒体来源：车机系统只会
#       读取 application 下指向 automotive_app_desc.xml 的 meta-data，看到
#       <uses name="media" /> 才在车内媒体列表 / 语音控制中展示本应用。
#       本工程是手机 + 车机共用的通用 APK，两条声明都保留（各平台只读自己认识的
#       那一条）；若将来拆出独立 automotive 模块，手机模块才保留 gms 那一条。
if ($text -notmatch 'com\.android\.automotive') {
    $carMetaAnchor = '    </application>'
    $carMetaBlock = @(
        '        <meta-data android:name="com.android.automotive" android:resource="@xml/automotive_app_desc" />',
        '        <meta-data android:name="com.google.android.gms.car.application" android:resource="@xml/automotive_app_desc" />',
        $carMetaAnchor
    ) -join "`r`n"
    if (-not $text.Contains($carMetaAnchor)) { throw "Manifest car meta-data anchor not found" }
    $text = $text.Replace($carMetaAnchor, $carMetaBlock)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added automotive media meta-data (AAOS / Android Auto)'
} else {
    Write-Host 'automotive media meta-data already present'
}

# 2e. Tablet split-screen / multi-window: declare the Activity resizable so OEMs
#     do not force it into a fixed-size window when the user splits the screen.
#     configChanges in the generated Manifest already covers screenSize|smallestScreenSize.
if ($text -notmatch 'android:resizeableActivity') {
    if ($text -notmatch '<application') { throw 'Manifest application tag not found' }
    $text = $text.Replace('<application', '<application android:resizeableActivity="true"')
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'enabled resizeableActivity for split-screen'
} else {
    Write-Host 'resizeableActivity already present'
}

# 2e-1. AAOS 媒体应用分类：让车机启动器把本应用归入「音频」类别。
#       仅对车机启动器生效，手机桌面不受影响。
if ($text -notmatch 'android:appCategory') {
    if ($text -notmatch '<application') { throw 'Manifest application tag not found' }
    $text = $text.Replace('<application', '<application android:appCategory="audio"')
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'declared appCategory=audio for car launchers'
} else {
    Write-Host 'appCategory already present'
}

# 2e-2. Android 11+ (targetSdk 30+) package visibility: without <queries>,
#       ACTION_VIEW with an http/https URL cannot be resolved to an external
#       browser, so the "open official website" button silently does nothing.
if ($text -notmatch '<queries>') {
    $queriesAnchor = '    <application'
    $queriesDeclaration = @(
        '    <queries>',
        '        <intent>',
        '            <action android:name="android.intent.action.VIEW" />',
        '            <category android:name="android.intent.category.BROWSABLE" />',
        '            <data android:scheme="https" />',
        '        </intent>',
        '        <intent>',
        '            <action android:name="android.intent.action.VIEW" />',
        '            <category android:name="android.intent.category.BROWSABLE" />',
        '            <data android:scheme="http" />',
        '        </intent>',
        '    </queries>',
        '',
        $queriesAnchor
    ) -join "`r`n"
    if (-not $text.Contains($queriesAnchor)) { throw 'Manifest queries anchor not found' }
    $text = $text.Replace($queriesAnchor, $queriesDeclaration)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added browser ACTION_VIEW <queries> declaration'
} else {
    Write-Host 'browser <queries> already present'
}

# 2e-3. 车机 / TV 兼容：部分车机没有触摸屏（方向盘按键 / 旋钮 / 触控板操作），
#       声明触摸屏非必需，避免应用商店按硬件特性把这类设备过滤掉；
#       有触摸屏的手机 / 平板 / 车机不受影响。
if ($text -notmatch 'android\.hardware\.touchscreen') {
    $featureAnchor = '<uses-feature android:name="android.software.leanback" android:required="false" />'
    if ($text.Contains($featureAnchor)) {
        $featureBlock = @(
            $featureAnchor,
            '    <uses-feature android:name="android.hardware.touchscreen" android:required="false" />'
        ) -join "`r`n"
        $text = $text.Replace($featureAnchor, $featureBlock)
        [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
        Write-Host 'declared touchscreen not required (car / TV compatibility)'
    } else {
        Write-Host 'leanback feature anchor not found; skipped touchscreen declaration'
    }
} else {
    Write-Host 'touchscreen feature declaration already present'
}

# 2e-4. Android Automotive OS 特性声明：required=false 让同一个通用 APK 既能安装
#       在手机 / 平板，也能被 AAOS 车机识别为可安装的媒体应用（不会过滤手机）。
if ($text -notmatch 'android\.hardware\.type\.automotive') {
    $autoFeatureAnchor = '    <uses-feature android:name="android.hardware.touchscreen" android:required="false" />'
    if ($text.Contains($autoFeatureAnchor)) {
        $autoFeatureBlock = @(
            $autoFeatureAnchor,
            '    <uses-feature android:name="android.hardware.type.automotive" android:required="false" />'
        ) -join "`r`n"
        $text = $text.Replace($autoFeatureAnchor, $autoFeatureBlock)
        [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
        Write-Host 'declared automotive feature not required'
    } else {
        Write-Host 'touchscreen anchor not found; skipped automotive feature declaration'
    }
} else {
    Write-Host 'automotive feature declaration already present'
}

# 2e-5. USB DAC Host mode + AAOS automotive meta-data.
#       USB_HOST_PERMISSION 让 UsbManager 枚举 USB 设备（DAC 独占必需）；
#       车机媒体浏览由框架版 MediaBrowserController 承担（A-07 调用方白名单）。
#       A-09：Media3LibraryService 实验残留已删除（动态 enable 从未实现、
#       服务永远 enabled=false），勿再注入其 manifest 条目与 media3 依赖。
if ($text -notmatch 'android.hardware.usb.host') {
    $usbPermAnchor = '    <uses-permission android:name="android.permission.MANAGE_EXTERNAL_STORAGE" tools:ignore="ScopedStorage" />'
    $usbPermBlock = @(
        $usbPermAnchor,
        '    <uses-permission android:name="android.permission.USB_PERMISSION" />',
        '    <uses-feature android:name="android.hardware.usb.host" android:required="false" />'
    ) -join "`r`n"
    if (-not $text.Contains($usbPermAnchor)) { throw 'Manifest USB permission anchor not found' }
    $text = $text.Replace($usbPermAnchor, $usbPermBlock)
    [System.IO.File]::WriteAllText($manifest, $text, [System.Text.UTF8Encoding]::new($false))
    Write-Host 'added USB Host permission + usb.host feature'
} else {
    Write-Host 'USB Host permission already present'
}

# 2f. Localized CarLife / car-head-unit media browser labels + floating lyrics
#     accessibility strings. Kept as standalone resource files so the generated
#     strings.xml is never overwritten.
$carResSrc = Join-Path $root 'src-tauri/android/res'
$carResDest = Join-Path $androidApp 'res'
foreach ($qualifier in @('values', 'values-zh-rCN')) {
    $srcDir = Join-Path $carResSrc $qualifier
    $destDir = Join-Path $carResDest $qualifier
    New-Item -ItemType Directory -Path $destDir -Force | Out-Null
    if (Test-Path $srcDir) {
        foreach ($file in Get-ChildItem $srcDir -Filter '*.xml') {
            if (Copy-IfChanged $file.FullName (Join-Path $destDir $file.Name)) {
                Write-Host "synced $qualifier/$($file.Name)"
            }
        }
    }
}

# 2f-2. 车机能力描述文件（res/xml/automotive_app_desc.xml）。
#       清单中的 meta-data 按资源名引用它，缺失会导致车机读取不到媒体能力声明。
$carXmlSrc = Join-Path $carResSrc 'xml'
$carXmlDest = Join-Path $carResDest 'xml'
if (Test-Path $carXmlSrc) {
    New-Item -ItemType Directory -Path $carXmlDest -Force | Out-Null
    foreach ($file in Get-ChildItem $carXmlSrc -Filter '*.xml') {
        if (Copy-IfChanged $file.FullName (Join-Path $carXmlDest $file.Name)) {
            Write-Host "synced res/xml/$($file.Name)"
        }
    }
}

# 2f-3. AppWidget RemoteViews 布局（Res/layout）
$carLayoutSrc = Join-Path $carResSrc 'layout'
$carLayoutDest = Join-Path $carResDest 'layout'
if (Test-Path $carLayoutSrc) {
    New-Item -ItemType Directory -Path $carLayoutDest -Force | Out-Null
    foreach ($file in Get-ChildItem $carLayoutSrc -Filter '*.xml') {
        if (Copy-IfChanged $file.FullName (Join-Path $carLayoutDest $file.Name)) {
            Write-Host "synced res/layout/$($file.Name)"
        }
    }
}

# 2g. HONOR (荣耀) 应用市场上架要求：mcs-services.json 必须随 APK 分发。
#     两处都要放，原因不同：
#      - app/src/main/assets/：Android Gradle 会把该目录原样打进 APK 的 assets/，
#        荣耀平台扫描 APK 内容时能检测到（这是「打包进去」的判定位置）。
#      - app/ 模块根目录：荣耀官方 SDK / MCS asplugin 在编译期从此处读取配置；
#        该位置的文件默认不会进 APK，仅为后续接入荣耀推送等 SDK 时预留。
#     源文件放在版本化的 src-tauri/android/assets/，gen/android 被 .gitignore，
#     每次构建前由本脚本重新注入；不在此处写死 app_id / developer_id。
$mcsSrc = Join-Path $root 'src-tauri/android/assets/mcs-services.json'
$mcsAssetsDir = Join-Path $androidApp 'assets'
# 清理历史残留：早期误复制到 assets 的 Windows 自编译 DLL/.lib（约 10MB）会被
# AGP 原样打进 APK，既增大包体又含无用 PE 二进制。Android 用 ffmpeg-prebuilt 的
# .so（jniLibs），这些 Windows 产物与本平台无关，每次同步都清掉（gen 为生成目录）。
if (Test-Path $mcsAssetsDir) {
    $stale = @(Get-ChildItem -Path $mcsAssetsDir -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Extension -in '.dll', '.lib' })
    if ($stale.Count -gt 0) {
        $stale | ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
        Write-Host ("removed {0} stale Windows DLL/.lib from Android assets" -f $stale.Count)
    }
}
if (Test-Path $mcsSrc) {
    New-Item -ItemType Directory -Path $mcsAssetsDir -Force | Out-Null
    if (Copy-IfChanged $mcsSrc (Join-Path $mcsAssetsDir 'mcs-services.json')) {
        Write-Host 'synced mcs-services.json -> app/src/main/assets/ (inside APK)'
    }

    # $androidApp = .../app/src/main -> 上溯两级即 app/ 模块根目录
    $mcsModuleDir = Split-Path (Split-Path $androidApp -Parent) -Parent
    if (Copy-IfChanged $mcsSrc (Join-Path $mcsModuleDir 'mcs-services.json')) {
        Write-Host 'synced mcs-services.json -> app/ (HONOR MCS plugin)'
    }
} else {
    Write-Host 'mcs-services.json not found in src-tauri/android/assets/; skipped HONOR config'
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

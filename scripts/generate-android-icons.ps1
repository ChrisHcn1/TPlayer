# Regenerates Android launcher icons from the project master icon.
# src-tauri/gen is gitignored, so this must be run after every `tauri android init`.
# Usage: pwsh -File scripts/generate-android-icons.ps1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$srcPath = Join-Path $root 'src-tauri/icons/icon.png'
$resDir = Join-Path $root 'src-tauri/gen/android/app/src/main/res'

if (-not (Test-Path $srcPath)) { throw "Master icon not found: $srcPath" }
if (-not (Test-Path $resDir)) { throw "Android res dir not found. Run 'cargo tauri android init' first." }

# Incremental guard: regenerating 15 PNGs + 3 XMLs on every Android build refreshes
# their timestamps and forces a full Android resource recompile. Skip when the master
# icon and this script's output format are unchanged (stamp = version:sha256).
$iconStamp = 'v1:' + (Get-FileHash $srcPath -Algorithm SHA256).Hash
$stampFile = Join-Path $resDir '.tplayer-icon-stamp'
$targets = @(
    'mipmap-mdpi/ic_launcher.png', 'mipmap-hdpi/ic_launcher.png', 'mipmap-xhdpi/ic_launcher.png',
    'mipmap-xxhdpi/ic_launcher.png', 'mipmap-xxxhdpi/ic_launcher.png',
    'mipmap-mdpi/ic_launcher_round.png', 'mipmap-hdpi/ic_launcher_round.png', 'mipmap-xhdpi/ic_launcher_round.png',
    'mipmap-xxhdpi/ic_launcher_round.png', 'mipmap-xxxhdpi/ic_launcher_round.png',
    'mipmap-mdpi/ic_launcher_foreground.png', 'mipmap-hdpi/ic_launcher_foreground.png', 'mipmap-xhdpi/ic_launcher_foreground.png',
    'mipmap-xxhdpi/ic_launcher_foreground.png', 'mipmap-xxxhdpi/ic_launcher_foreground.png',
    'drawable/ic_launcher_background.xml', 'drawable-v24/ic_launcher_foreground.xml', 'drawable/ic_stat_music.xml'
)
$allPresent = $true
foreach ($rel in $targets) {
    if (-not (Test-Path (Join-Path $resDir $rel))) { $allPresent = $false; break }
}
if ($allPresent -and (Test-Path $stampFile) -and ((Get-Content $stampFile -Raw).Trim() -eq $iconStamp)) {
    Write-Host 'Android launcher icons up-to-date; skipped regeneration'
    exit 0
}

$master = [System.Drawing.Image]::FromFile($srcPath)

function New-IconBitmap {
    param([int]$Size, [double]$Scale, [switch]$Round)

    $bmp = [System.Drawing.Bitmap]::new($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality

    if ($Round) {
        $clip = [System.Drawing.Drawing2D.GraphicsPath]::new()
        $clip.AddEllipse(0, 0, $Size, $Size)
        $g.SetClip($clip)
        $clip.Dispose()
    }

    $draw = [int][Math]::Round($Size * $Scale)
    $pad = [int][Math]::Floor(($Size - $draw) / 2.0)
    $g.DrawImage($master, $pad, $pad, $draw, $draw)
    $g.Dispose()
    return $bmp
}

$densities = @(
    @{ Dir = 'mipmap-mdpi'; Icon = 48; Fg = 108 },
    @{ Dir = 'mipmap-hdpi'; Icon = 72; Fg = 162 },
    @{ Dir = 'mipmap-xhdpi'; Icon = 96; Fg = 216 },
    @{ Dir = 'mipmap-xxhdpi'; Icon = 144; Fg = 324 },
    @{ Dir = 'mipmap-xxxhdpi'; Icon = 192; Fg = 432 }
)

foreach ($d in $densities) {
    $dir = Join-Path $resDir $d.Dir
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }

    $plain = New-IconBitmap -Size $d.Icon -Scale 1.0
    $plain.Save((Join-Path $dir 'ic_launcher.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    $plain.Dispose()

    $round = New-IconBitmap -Size $d.Icon -Scale 1.0 -Round
    $round.Save((Join-Path $dir 'ic_launcher_round.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    $round.Dispose()

    # Adaptive-icon foreground: keep the glyph inside the 66/108dp safe zone.
    $fg = New-IconBitmap -Size $d.Fg -Scale 0.62
    $fg.Save((Join-Path $dir 'ic_launcher_foreground.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    $fg.Dispose()

    Write-Host "generated $($d.Dir)"
}
$master.Dispose()

$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

# Replace the stock Android green grid with the project brand colour.
$bgXml = @'
<?xml version="1.0" encoding="utf-8"?>
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp"
    android:height="108dp"
    android:viewportWidth="108"
    android:viewportHeight="108">
    <path
        android:fillColor="#2F6FEB"
        android:pathData="M0,0h108v108h-108z" />
</vector>
'@
[System.IO.File]::WriteAllText((Join-Path $resDir 'drawable/ic_launcher_background.xml'), $bgXml, $utf8NoBom)

# Replace the stock Android robot with the project's three-bar waveform.
$fgXml = @'
<?xml version="1.0" encoding="utf-8"?>
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp"
    android:height="108dp"
    android:viewportWidth="108"
    android:viewportHeight="108">
    <path
        android:fillColor="#FFFFFFFF"
        android:fillType="nonZero"
        android:pathData="M21.9,45.5 a8.5,8.5 0 0 1 17,0 v17 a8.5,8.5 0 0 1 -17,0 z M45.5,35.5 a8.5,8.5 0 0 1 17,0 v37 a8.5,8.5 0 0 1 -17,0 z M69.2,45.5 a8.5,8.5 0 0 1 17,0 v17 a8.5,8.5 0 0 1 -17,0 z" />
</vector>
'@
[System.IO.File]::WriteAllText((Join-Path $resDir 'drawable-v24/ic_launcher_foreground.xml'), $fgXml, $utf8NoBom)

# Status-bar small icon for the playback notification. It must be a 24dp pure-white
# alpha glyph; reusing the 108dp adaptive-icon foreground makes some OEM ROMs fail
# to inflate the notification during startForeground().
$statXml = @'
<?xml version="1.0" encoding="utf-8"?>
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="24dp"
    android:height="24dp"
    android:viewportWidth="24"
    android:viewportHeight="24">
    <path
        android:fillColor="#FFFFFFFF"
        android:pathData="M4,9h3v6H4z M10.5,5h3v14h-3z M17,8h3v8h-3z" />
</vector>
'@
[System.IO.File]::WriteAllText((Join-Path $resDir 'drawable/ic_stat_music.xml'), $statXml, $utf8NoBom)

[System.IO.File]::WriteAllText($stampFile, $iconStamp, [System.Text.UTF8Encoding]::new($false))
Write-Host 'Android launcher icons updated from src-tauri/icons/icon.png'

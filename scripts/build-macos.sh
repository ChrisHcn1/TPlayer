#!/usr/bin/env bash
# =============================================================================
# TPlayer —— macOS 打包（.app / .dmg）
#
# 运行位置：GitHub Actions 的 macos-latest（Apple Silicon / arm64）。
# Windows 无法原生打包 macOS（需要 Xcode 工具链、codesign、hdiutil）。
#
# 为什么需要单独处理构建环境：
#   src-tauri/.cargo/config.toml 的 [env] 固化了 Windows 的 FFMPEG_DIR 与
#   LIBCLANG_PATH。Cargo [env] 默认 force=false，显式 export 即可覆盖；
#   其中 LIBCLANG_PATH 必须先修好，否则 coreaudio-sys 与 ffmpeg-sys 的
#   bindgen 都会因找不到 libclang.dylib 而中止（现有 ci-build 的真实失败点）。
#
#   ffmpeg 走 ffmpeg-the-third/build：由 ffmpeg-sys 自行下载并静态编译
#   ffmpeg 8.0.x（与 Windows 版同一版本系列），该分支优先于 FFMPEG_DIR
#   （见 vendor/ffmpeg-sys-the-third/build.rs 的 include_paths 判定），
#   因此写死的 Windows FFMPEG_DIR 被自然忽略，且静态链接使 .app 自包含，
#   不需要再拷贝 libav*.dylib 或改写 install_name。
#
#   tauri.conf.json 的 bundle.targets 含 nsis、bundle.resources 指向 Windows
#   自编译 DLL 目录。这里只在构建工作区内临时改写，不提交，
#   Windows / Linux 发布链路零影响。
#
# 可选签名/公证：由 Tauri bundler 读取以下环境变量（未配置则产出未签名包）：
#   APPLE_CERTIFICATE / APPLE_CERTIFICATE_PASSWORD / APPLE_ID /
#   APPLE_PASSWORD / APPLE_TEAM_ID
# =============================================================================

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: this script must run on macOS" >&2
  exit 1
fi

# ---- 1. 构建依赖：libclang（bindgen）+ ffmpeg 源码编译工具链 -----------------
echo "==> [1/5] 安装构建依赖"
brew install llvm pkg-config nasm >/dev/null
export LIBCLANG_PATH="$(brew --prefix llvm)/lib"
if [ ! -f "$LIBCLANG_PATH/libclang.dylib" ]; then
  echo "error: libclang.dylib not found in $LIBCLANG_PATH" >&2
  exit 1
fi
echo "    LIBCLANG_PATH=$LIBCLANG_PATH"
# 用 Homebrew clang 编译 ffmpeg 源码，避免 Xcode CLT 与 configure 的探测差异
export CC="$(brew --prefix llvm)/bin/clang"
export PKG_CONFIG_PATH="$(brew --prefix)/lib/pkgconfig:${PKG_CONFIG_PATH:-}"

# ---- 2. 临时改写 bundle 配置（仅本次构建工作区，不提交）--------------------
echo "==> [2/5] 生成 macOS bundle 配置"
node <<'NODE'
const fs = require('fs');
const file = 'src-tauri/tauri.conf.json';
const cfg = JSON.parse(fs.readFileSync(file, 'utf8'));
cfg.bundle.targets = ['app', 'dmg'];
// Windows 自编译 DLL 目录在 macOS 上不存在，且 PE DLL 不能进 .app
delete cfg.bundle.resources;
fs.writeFileSync(file, JSON.stringify(cfg, null, 2) + '\n');
NODE

# ---- 3. 前端依赖 ------------------------------------------------------------
echo "==> [3/5] 安装前端依赖"
npm ci --no-audit --no-fund

# ---- 4. 构建（beforeBuildCommand 会自动执行 npm run build）------------------
echo "==> [4/5] 构建 TPlayer.app / .dmg（静态 ffmpeg 8.0.x）"
npx tauri build --bundles app,dmg --features "ffmpeg-decode,ffmpeg-the-third/build"

# ---- 5. 产物 ----------------------------------------------------------------
echo "==> [5/5] 产物清单"
MACOS_DIR="$ROOT/src-tauri/target/release/bundle/macos"
DMG_DIR="$ROOT/src-tauri/target/release/bundle/dmg"
[ -d "$DMG_DIR" ] || { echo "error: dmg 目录不存在，构建可能失败" >&2; exit 1; }
# 额外提供 .app 压缩包，便于不下 dmg 直接取应用本体
if [ -d "$MACOS_DIR/TPlayer.app" ]; then
  tar -czf "$MACOS_DIR/TPlayer.app.tar.gz" -C "$MACOS_DIR" TPlayer.app
fi
ls -lh "$DMG_DIR"/*.dmg
ls -lh "$MACOS_DIR"/TPlayer.app.tar.gz 2>/dev/null || true

#!/usr/bin/env bash
# =============================================================================
# TPlayer —— Linux DEB 打包（GitHub Actions ubuntu-latest / amd64）
#
# 运行位置：ubuntu-latest。Windows 本机无 WSL 发行版 / Docker / dpkg-deb，
# 无法原生打 DEB，必须走 CI。
#
# 与 macOS 版同理：src-tauri/.cargo/config.toml 的 [env] 固化了 Windows 的
# FFMPEG_DIR 与 LIBCLANG_PATH（Cargo [env] 默认 force=false，显式 export 覆盖）。
# ffmpeg 走 ffmpeg-the-third/build：由 ffmpeg-sys 自行下载并静态编译
# ffmpeg 8.0.x，该分支优先于 FFMPEG_DIR，静态链接让二进制自包含。
#
# DEB 不携带任何 ffmpeg/ffprobe/sacd_extract 可执行文件，control 也不声明系统
# ffmpeg 依赖：Rust 侧解码完全由静态链接的自编译 libav* 提供（与 Windows MSIX 一致）。
# 本机开发可改用 scripts/build-ffmpeg-linux.sh 预编译静态库 + FFMPEG_LIB_DIR。
# =============================================================================

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ "$(uname -s)" != "Linux" ]; then
  echo "error: this script must run on Linux" >&2
  exit 1
fi

# ---- 1. 系统依赖 -------------------------------------------------------------
echo "==> [1/3] 安装系统依赖"
sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends \
  libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev \
  librsvg2-dev libasound2-dev patchelf file dpkg-dev \
  clang libclang-dev llvm-dev nasm pkg-config make gcc

# 覆盖 config.toml 里写死的 C:/Program Files/LLVM/bin。
# llvm 各版本目录里不一定都有 libclang.so，按实际文件定位。
LIBCLANG_SO="$(find /usr/lib -name 'libclang.so' -print -quit 2>/dev/null || true)"
if [ -z "$LIBCLANG_SO" ]; then
  echo "error: libclang.so not found under /usr/lib" >&2
  exit 1
fi
export LIBCLANG_PATH="$(dirname "$LIBCLANG_SO")"

# build-deb.sh 用 cargo build --features "$TAURI_FEATURES" 编译原生二进制；
# 追加 ffmpeg-the-third/build 以静态自编译 ffmpeg 8.0.x（与桌面版同版本系列）。
export TAURI_FEATURES="tauri/custom-protocol,ffmpeg-the-third/build"
export FFMPEG_LIB_DIR=""   # CI 由 build feature 自行编译源码，禁用本机预编译库探测
export RUN_LINTIAN=0

echo "    LIBCLANG_PATH  = $LIBCLANG_PATH"
echo "    TAURI_FEATURES = $TAURI_FEATURES"

# ---- 2. 打包 -----------------------------------------------------------------
echo "==> [2/3] 构建 DEB（scripts/build-deb.sh）"
bash scripts/build-deb.sh

# ---- 3. 产物 -----------------------------------------------------------------
echo "==> [3/3] 产物清单"
ls -lh "$ROOT/dist/linux"/*.deb "$ROOT/dist/linux/SHA256SUMS"
cat "$ROOT/dist/linux/SHA256SUMS"

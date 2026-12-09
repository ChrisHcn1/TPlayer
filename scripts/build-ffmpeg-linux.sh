#!/usr/bin/env bash
# =============================================================================
# TPlayer —— 在 Linux 上自编译 FFmpeg 静态库（供 ffmpeg-decode 进程内解码）
# =============================================================================
#
# 对应 Windows 侧 thirdparty/ffconfigure.sh + build-make.bat + build-install.bat：
# 从同一份 ffmpeg 8.0.3 源码编译出 libav* 库 + 头文件，产物布局与 Windows 版一致
# （<prefix>/lib/*.a、<prefix>/include/libav*/、<prefix>/lib/pkgconfig/*.pc），
# 供 ffmpeg-sys-the-third 的 FFMPEG_DIR 分支链接。
#
# 与 Windows 的差异：
#   - 用 gcc 而非 msvc；--disable-x86asm 免去 nasm 依赖；
#   - --enable-static --disable-shared + --enable-pic：libav* 静态链接进
#     /usr/bin/tplayer，DEB 内不需要任何 .so，也不需要 ffmpeg/ffprobe CLI；
#   - --disable-everything + 显式白名单：只编入播放需要的解码器/解复用器，
#     控制二进制体积，并保证 DSD/DST/APE/TTA/TAK 等无损格式与 SACD(DSF/DFF) 可用。
#
# 解码器白名单必须包含 4 个 dsd_* 与 dst、解复用器必须包含 dsf 与 iff(DFF)，
# 否则 SACD ISO 纯 Rust 导出 DSF/DFF 后进程内解码会报 "Decoder not found"。
# 组件名写错会被 configure 静默忽略，故脚本末尾逐项断言。
#
# 可参数化项（环境变量）：
#   FFMPEG_SRC     源码目录（默认 thirdparty/ffmpeg-8.0.3）
#   FFMPEG_PREFIX  产物 prefix（默认 build/ffmpeg-linux-dist；即 FFMPEG_DIR）
#   FFMPEG_WORK    干净源码副本（默认 build/ffmpeg-linux-src）
#   CLEAN=1        强制重建源码副本与完全重新编译
#   JOBS           并行度（默认 nproc）
#
# 用法：
#   ./scripts/build-ffmpeg-linux.sh
#   然后由 scripts/build-deb.sh 自动读取产物并设置 FFMPEG_DIR。
# =============================================================================

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SRC="${FFMPEG_SRC:-$ROOT/thirdparty/ffmpeg-8.0.3}"
PREFIX="${FFMPEG_PREFIX:-$ROOT/build/ffmpeg-linux-dist}"
WORK="${FFMPEG_WORK:-$ROOT/build/ffmpeg-linux-src}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

for tool in gcc make pkg-config; do
  command -v "$tool" >/dev/null 2>&1 || { echo "错误：缺少 $tool" >&2; exit 1; }
done
[ -f "$SRC/configure" ] || { echo "错误：找不到 ffmpeg 源码 configure：$SRC" >&2; exit 1; }

echo "========================================================="
echo " TPlayer · 自编译 FFmpeg 静态库（Linux）"
echo "   源码   : $SRC"
echo "   工作区 : $WORK"
echo "   产物   : $PREFIX"
echo "   并行度 : $JOBS"
echo "========================================================="

# ---- 1. 准备干净源码副本 ---------------------------------------------------
# 仓库里的 ffmpeg-8.0.3 带 Windows(msvc) configure 残留（config.h / 438 个 .o），
# 直接在上面编译会链接到 PE 格式对象；复制一份并剔除所有构建产物，同时不影响
# Windows 侧继续使用该源码树。
if [ "${CLEAN:-0}" = "1" ] || [ ! -f "$WORK/.tplayer-prepared" ]; then
  echo "[1/4] 准备干净源码副本…"
  rm -rf "$WORK"
  mkdir -p "$WORK"
  cp -a "$SRC/." "$WORK/"
  find "$WORK" \( -name '*.o' -o -name '*.a' -o -name '*.d' -o -name '*.lo' \
                  -o -name '*.la' -o -name '*.so' -o -name '*.so.*' \) -delete
  rm -f "$WORK/config.h" "$WORK/config_components.h" "$WORK/config.asm" \
        "$WORK/ffbuild/config.mak" "$WORK/ffbuild/config.sh"
  touch "$WORK/.tplayer-prepared"
else
  echo "[1/4] 复用已有源码副本：$WORK（CLEAN=1 可强制重建）"
fi

# ---- 2. configure ----------------------------------------------------------
echo "[2/4] configure…"
DECODERS='flac,alac,ape,wavpack,tta,tak,dsd_lsbf,dsd_msbf,dsd_lsbf_planar,dsd_msbf_planar,dst,mp3*,aac*,vorbis,opus,pcm_*,mlp,dca,truehd,shorten,musepack,adpcm_*'
PARSERS='flac,aac,opus,vorbis,mlp,dca,ape,tak,tta,wavpack,alac'
# mov 是 FFmpeg 里 ISO-BMFF 容器族（mov/mp4/m4a/3gp/…）解复用器的真实组件名；
# mov_mp4 / m4a / mp4 都不是组件名，configure 会静默忽略，导致 .m4a(ALAC/AAC) 打不开。
# 本播放器只取音频流，不启用任何视频解码器。
DEMUXERS='flac,mp3,aac,wav,ogg,ape,wv,tta,tak,matroska,mov,ac3,eac3,truehd,mlp,dts,dtshd,opus,caf,au,aiff,w64,xwma,rm,dsf,iff'

(
  cd "$WORK"
  ./configure \
    --prefix="$PREFIX" \
    --cc=gcc \
    --enable-static --disable-shared --enable-pic \
    --disable-programs --disable-doc --disable-network \
    --disable-autodetect --disable-x86asm \
    --disable-everything \
    --enable-decoder="$DECODERS" \
    --enable-parser="$PARSERS" \
    --enable-demuxer="$DEMUXERS" \
    --enable-protocol=file \
    > "$ROOT/build/ffmpeg-configure.log" 2>&1
) || {
  echo "错误：configure 失败，日志：build/ffmpeg-configure.log" >&2
  tail -30 "$ROOT/build/ffmpeg-configure.log" >&2
  exit 1
}

# ---- 3. 编译 + 安装 --------------------------------------------------------
echo "[3/4] make -j$JOBS && make install…"
make -C "$WORK" -j"$JOBS" > "$ROOT/build/ffmpeg-make.log" 2>&1 || {
  echo "错误：make 失败，日志：build/ffmpeg-make.log" >&2
  tail -30 "$ROOT/build/ffmpeg-make.log" >&2
  exit 1
}
rm -rf "$PREFIX"
make -C "$WORK" install > "$ROOT/build/ffmpeg-install.log" 2>&1 || {
  echo "错误：make install 失败，日志：build/ffmpeg-install.log" >&2
  tail -30 "$ROOT/build/ffmpeg-install.log" >&2
  exit 1
}

# ---- 4. 校验产物 -----------------------------------------------------------
echo "[4/4] 校验静态库与关键解码组件…"
for lib in avcodec avformat avutil avdevice avfilter swresample swscale; do
  [ -f "$PREFIX/lib/lib${lib}.a" ] || {
    echo "错误：缺少静态库 $PREFIX/lib/lib${lib}.a" >&2; exit 1; }
done
[ -f "$PREFIX/include/libavutil/ffversion.h" ] || {
  echo "错误：缺少头文件 $PREFIX/include/libavutil/ffversion.h" >&2; exit 1; }

# 组件名写错会被 configure 静默忽略，必须逐项断言（曾误写 dsd 导致 DSD 全灭，
# 误写 mov_mp4/m4a/mp4 导致 CONFIG_MOV_DEMUXER=0、.m4a/ALAC 打不开）
for component in \
  CONFIG_DST_DECODER CONFIG_DSD_LSBF_DECODER CONFIG_DSD_MSBF_DECODER \
  CONFIG_FLAC_DECODER CONFIG_ALAC_DECODER CONFIG_APE_DECODER \
  CONFIG_WAVPACK_DECODER CONFIG_TTA_DECODER CONFIG_TAK_DECODER \
  CONFIG_DCA_DECODER CONFIG_DSF_DEMUXER CONFIG_IFF_DEMUXER \
  CONFIG_FLAC_DEMUXER CONFIG_APE_DEMUXER CONFIG_WV_DEMUXER CONFIG_MOV_DEMUXER
do
  grep -q "^#define ${component} 1" "$WORK/config_components.h" || {
    echo "错误：FFmpeg 未启用关键组件 $component（检查 configure 白名单）" >&2
    exit 1
  }
done

echo ""
echo "========================================================="
echo " 自编译 FFmpeg 完成"
echo "   FFMPEG_DIR = $PREFIX"
echo "   静态库     : $(find "$PREFIX/lib" -maxdepth 1 -name '*.a' | wc -l) 个"
echo "   版本       : $(grep -m1 'FFMPEG_VERSION' "$PREFIX/include/libavutil/ffversion.h" | sed 's/.*"\(.*\)"/\1/')"
echo "========================================================="

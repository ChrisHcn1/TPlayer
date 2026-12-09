// Tauri beforeBuildCommand：把 ffmpeg DLL 从 target/release/ 复制到
// src-tauri/ 根目录（flatten）。bundle.resources 只写文件名，
// NSIS oname = "avcodec-62.dll"（和 EXE 同目录，Windows DLL 搜索需要）。
//
// 为什么不能放子目录：Tauri 会把 resources path 原样映射成 oname，
// 导致 DLL 落到 $INSTDIR\子目录\ —— EXE 运行时找不到。

const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..');
const srcDir = path.join(root, 'target', 'release');

const DLLS = [
  'avcodec-62.dll',
  'avdevice-62.dll',
  'avfilter-11.dll',
  'avformat-62.dll',
  'avutil-60.dll',
  'swresample-6.dll',
  'swscale-9.dll',
];

let copied = 0;
let missing = [];
for (const dll of DLLS) {
  const src = path.join(srcDir, dll);
  const dst = path.join(root, dll);   // 直接放 src-tauri/ 根目录
  if (fs.existsSync(src)) {
    fs.copyFileSync(src, dst);
    copied++;
  } else {
    missing.push(dll);
  }
}

if (copied > 0) console.log(`[ffmpeg-dll] copied ${copied}/${DLLS.length} to src-tauri/ root`);
if (missing.length > 0) console.warn(`[ffmpeg-dll] missing (skip): ${missing.join(', ')}`);

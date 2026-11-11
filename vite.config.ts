import { defineConfig, type Plugin } from 'vite'
import vue from '@vitejs/plugin-vue'
import { fileURLToPath, URL } from 'node:url'

// Windows 上 chokidar 扫描悬空符号链接（Android 的 jniLibs/*.so 软链指向
// 可能已不存在的 target 目录）会 stat 失败并抛出 **未处理的 'error' 事件**，
// Node 直接终止 Vite 进程，连带 beforeDevCommand 非零退出、tauri dev 起不来。
// 这里给 watcher 兜底：文件监听错误只记录不崩溃（监听失败不影响热更新主体）。
function watcherErrorGuard(): Plugin {
  return {
    name: 'tplayer-watcher-error-guard',
    configureServer(server) {
      server.watcher.on('error', (err: unknown) => {
        const e = err as NodeJS.ErrnoException
        console.warn(
          `[vite] 文件监听错误已忽略: ${e?.code ?? 'UNKNOWN'} ${e?.path ?? ''}`,
        )
      })
    },
  }
}

// TPlayer — 前端构建配置
// 约定：base 使用相对路径以适配 Tauri 打包后的本地加载
export default defineConfig({
  plugins: [vue(), watcherErrorGuard()],
  base: './',
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  build: {
    outDir: 'dist',
    // 车机 / 老设备兼容：定制 Android 车机的 System WebView 常年不更新（常见
    // Chrome 7x~8x），target 设 es2021 时 esbuild 会保留 `?.` / `??` 等 ES2020
    // 语法，老 WebView 解析整个 bundle 直接 SyntaxError → Vue 不挂载 → 纯黑屏。
    // 降到 es2019 让 esbuild 把可选链 / 空值合并等语法全部转译掉；现代浏览器
    // 与 WebView2 行为不变，仅产物略大。cssTarget 同步下调，避免新 CSS 语法。
    target: 'es2019',
    cssTarget: 'chrome70',
    // 生产构建：强制压缩（esbuild 最小化处理），关闭 sourcemap 以避免暴露源码与调试信息
    minify: 'esbuild',
    sourcemap: false,
    // 强制剔除生产包中的 console / debugger 调用，关闭调试日志输出
    esbuild: {
      drop: ['console', 'debugger'],
    },
    // 多入口：主窗口 + 悬浮歌词独立窗口（各自加载独立 HTML 与精简引导）
    rollupOptions: {
      input: {
        main: fileURLToPath(new URL('./index.html', import.meta.url)),
        floating: fileURLToPath(new URL('./floating-lyrics.html', import.meta.url)),
      },
    },
  },
  server: {
    port: 3101,
    strictPort: true,
    // Rust 侧（含 target/ 与 gen/android）文件极多，且 gen/android 的
    // jniLibs/*.so 是可能悬空的符号链接，Windows stat 会报 UNKNOWN(-4094)。
    // 前端热更新只需监听 src/，整个 src-tauri 交给 Tauri CLI 自行监听重编译。
    watch: {
      ignored: [
        '**/src-tauri/**',
        '**/target/**',
        '**/dist/**',
        '**/node_modules/**',
        '**/.git/**',
      ],
    },
  },
  // Tauri 侧包在浏览器预览中虽不会真正执行，但动态 import 首次被发现时
  // Vite 会重新预构建并整页 reload；启动时统一预打包，避免会话中刷新打断状态。
  optimizeDeps: {
    include: [
      '@tauri-apps/api',
      '@tauri-apps/plugin-dialog',
      '@tauri-apps/plugin-fs',
    ],
  },
  clearScreen: false,
  // Vitest 单元测试配置（共享 Vite 的 alias / resolve）
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./vitest.setup.ts'],
    css: true,
    include: ['src/**/*.{test,spec}.{ts,tsx,vue}'],
  },
})

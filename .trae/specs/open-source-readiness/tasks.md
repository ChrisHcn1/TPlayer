# 任务拆分：开源化就绪

- [x] T1 获取 GPL-3.0 官方全文并写入 `/LICENSE`
- [x] T2 更新 `package.json`、`src-tauri/Cargo.toml` 许可字段
- [x] T3 新增根目录公开 `ROADMAP.md`，并修正 `README.md` 文档索引与许可段
- [x] T4 `docs/ROADMAP.md` 顶部加公开路线图指引
- [x] T5 后端：`library/db.rs` 暴露「上次异常退出 / 曲库回退」只读状态 + 单测
- [x] T6 后端：`commands/diagnostics.rs` 新增 `diagnostics_health / diagnostics_read_log / diagnostics_open_log_dir / diagnostics_reset_perf` + 日志名白名单校验与单测
- [x] T7 后端：`lib.rs` 注册 4 个新命令
- [x] T8 前端：`features/diagnostics.ts` 新增 Health 类型与调用；`services/diagnostics.ts` 补充 `lastStarvationAgoMs`
- [x] T9 前端：新增 `views/DiagnosticsView.vue`，`SettingsView.vue` 增加 `diagnostics` 页签与渲染分支，`icons.ts` 增加 `activity`
- [x] T10 i18n：`public/locales/zh-CN.json`、`en.json` 增加 `settings.diagnostics` 与 `diagnostics.*`
- [x] T11 验证：`npm run typecheck`、`cargo check`（独立 target 目录）、新增 Rust 单测通过

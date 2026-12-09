# 验收清单：开源化就绪

- [x] `/LICENSE` 为 GNU GPL v3 官方全文（674 行，未删节）
- [x] `package.json` / `src-tauri/Cargo.toml` 许可字段为 `GPL-3.0-only`
- [x] `README.md` 许可段与徽章更新，`ISC` 无残留
- [x] 根目录 `ROADMAP.md` 为公开版本；`README.md` 文档索引链接全部有效
- [x] `docs/ROADMAP.md` 标注内部台账定位并指向公开路线图
- [x] 设置页新增「诊断与基准」页签，`/settings/diagnostics` 可直达
- [x] 崩溃状态来自 `.run` 标记 + 回退结果，日志目录与文件列表来自真实枚举
- [x] 性能指标全部来自引擎原子计数；Web 预览显示空态而非假数据
- [x] `diagnostics_read_log` 有文件名白名单校验（拒绝路径分隔符 / `..` / 非 `.log`）
- [x] `npm run typecheck` 通过
- [x] `cargo check`（`target-check-tmp`）通过，无新增告警
- [x] `cargo test --lib`：214 passed / 0 failed / 2 ignored
- [x] 未提交 git，未修改版本号

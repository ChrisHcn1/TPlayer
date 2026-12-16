//! 曲库相关命令
//!
//! 安全约定：凡接收路径参数的命令都必须校验——白名单登记走
//! `security::validate_library_path`，文件访问走 `compat_fs::ensure_library_path`。
//! 路径来自 dialog / 拖放并不代表可信：webview 内任何脚本都能调用 Tauri 命令。

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::cover;
use crate::error::{AppError, AppResult};
use crate::security;
use crate::library::models::{
    disc_key, Playlist, RecentEntry, ScanProgress, ScanStage, Track,
};
use crate::library::scan::{self, collect_import_tracks, list_cue_files, parse_track, scan_directory};
use crate::library::verify;
use crate::library::sacd::{pre_export_sacd_dsf, SacdDisc};
use crate::library::cue::{parse_cue, parse_cue_light};
use crate::AppState;

/// 启动一次曲库扫描（增量）
///
/// `force = true` 时忽略「未变更则跳过」优化，强制重新遍历 + 解析（用于用户
/// 改了标签却未触碰目录 mtime 等需要强制刷新的场景）；默认 `false` 走智能跳过。
#[tauri::command]
pub async fn library_scan(app: AppHandle, force: bool) -> AppResult<()> {
    // 扫描是重活（遍历整个曲库树 + 全库去重 SQL + 写库），必须放到阻塞线程池，
    // 绝不能跑在主线程上——否则大曲库 / 网络盘扫描会把整个界面拖成「未响应」。
    tauri::async_runtime::spawn_blocking(move || scan_library_sync(&app, force))
        .await
        .map_err(|e| AppError::Library(format!("扫描任务执行失败: {e}")))?
}

/// `library_scan` 的实际同步实现（在阻塞线程池上运行）。
fn scan_library_sync(app: &AppHandle, force: bool) -> AppResult<()> {
    let state = app.state::<AppState>();
    let roots: Vec<PathBuf> = {
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config
            .library_dirs
            .iter()
            .map(PathBuf::from)
            .collect()
    };
    if roots.is_empty() {
        return Err(AppError::Library("未配置曲库目录，请先在设置中添加".into()));
    }

    // 扫描前先校验每个根目录是否可达：网络盘未挂载 / 路径非法（如
    // SMB 共享未使用 UNC 格式，或写成相对路径）。
    //
    // ——— 静默策略（与播放阶段对齐）———
    // 网络路径不可达 → 加入 net_guard 黑名单 + 跳过，扫描只处理可达的本地
    // 根目录，**不整体报错**。用户拔掉 NAS 后，下次扫描自动跳过不可达
    // 共享，恢复插入时由 net_guard 看门狗自动解除黑名单。
    // 本地路径不可达（盘损坏/删除）仍报错，提示用户检查。
    //
    // 不可达网络根目录计数通过 progress.error 的 __TPLAYER_NETWORK_ROOTS_SKIPPED__
    // 机器码上报，前端决定是否轻提示（目前前端 resolveScanError 会解析）。
    let mut skipped_network_roots = 0usize;
    let mut local_inaccessible = Vec::new();
    let mut active_roots: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in &roots {
        let is_net = crate::player::net_guard::is_network_path(
            root.to_string_lossy().as_ref(),
        );
        let stage = std::time::Instant::now();
        let reachable = if is_net {
            // 网络路径走 preflight（带超时 TCP 探测，最多 ~1.6s），
            // 失败即拉黑，后续曲目零等待跳过。
            match crate::player::net_guard::preflight(
                root.to_string_lossy().as_ref(),
            ) {
                Ok(_) => true,
                Err(_) => {
                    crate::player::trace::log(format!(
                        "[library] 网络根目录不可达，已拉黑并跳过: {}",
                        root.display()
                    ));
                    false
                }
            }
        } else {
            std::fs::metadata(root).is_ok()
        };
        let reach_ms = stage.elapsed().as_millis();
        if reach_ms >= 500 {
            crate::player::trace::log(format!(
                "[library] 根目录可达性检查耗时 {reach_ms}ms: {}",
                root.display()
            ));
        }
        if reachable {
            active_roots.push(root.clone());
        } else if is_net {
            skipped_network_roots += 1;
        } else {
            local_inaccessible.push(root.to_string_lossy().to_string());
        }
    }
    if !local_inaccessible.is_empty() {
        // 本地盘不可达才是真问题（盘损坏/路径被删），提示用户
        let message = format!(
            "以下曲库目录无法访问（路径非法 / 已删除 / 无读取权限）：{}",
            local_inaccessible.join("；")
        );
        return Err(AppError::Library(message));
    }
    if active_roots.is_empty() {
        // 全部根目录都是不可达的网络盘 → 静默跳过的网络根可能被之前的扫描已入库，
        // 不整体报错，让 DB 里已有曲目继续可用；但首次启动就无可扫目录时，
        // 返回一个可解释的错误（不是"加载失败"，引导用户检查 NAS）
        if skipped_network_roots > 0 {
            crate::player::trace::log(format!(
                "[library] 全部 {} 个根目录均为不可达的网络共享，跳过扫描，保留已入库曲目",
                skipped_network_roots
            ));
            // 直接从 DB 装载已有曲目到播放器，用户看到的是「上次扫描的快照」
            let tracks = {
                let g = state.library.lock().unwrap_or_else(|e| e.into_inner());
                g.tracks().unwrap_or_default()
            };
            state
                .player
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_tracks(tracks);
            return Ok(());
        }
        return Err(AppError::Library("未配置可达的曲库目录".into()));
    }

    // 计算各根目录的「目录树指纹」：递归收集每一层子目录的 mtime。
    // 只 stat 根目录自身是错的——目录 mtime 仅在**直接子项**增删 / 改名时变化，
    // `Root/Artist/Album/新歌.flac` 这类深层增删改完全不会体现，会让新歌永不入库、
    // 已删的歌一直显示。指纹只遍历目录项、不读取音频内容，仍远快于完整扫描。
    let cur_roots: Vec<(String, i64)> = active_roots
        .iter()
        .map(|r| {
            let fingerprint = scan::tree_fingerprint(r).unwrap_or_else(|| {
                // 遍历失败（网络盘掉线 / 子目录权限不足）：用一个必然与上次不同的
                // 哨兵值强制走完整扫描，绝不能把「没看到」当成「没有变化」。
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos() as i64)
                    .unwrap_or(i64::MAX)
            });
            (r.to_string_lossy().to_string(), fingerprint)
        })
        .collect();

    // —— 未变更则跳过扫描（直接复用曲库 DB 已缓存的解析 / 解码结果）——
    // 指纹覆盖任意深度的子目录增删；指纹不一致、任一根遍历失败、根目录配置
    // 变化或无历史记录时，一律走完整增量扫描（前端的手动扫描也走这里）。
    if !force {
        let prev = {
            let g = state.library.lock().unwrap_or_else(|e| e.into_inner());
            g.load_scan_roots()
        };
        let all_stable = match &prev {
            Some(p) => {
                p.len() == cur_roots.len()
                    && p.iter().all(|(path, mtime)| {
                        cur_roots
                            .iter()
                            .any(|(cp, cm)| cp == path && cm == mtime && *cm != 0)
                    })
            }
            None => false,
        };
        if all_stable {
            // 直接复用：从 DB 装载曲目到播放器（与上次一致），不发任何扫描进度，
            // 前端因此不进入「扫描中」态——用户无感知地即时可用，免去等候。
            let tracks = {
                let g = state.library.lock().unwrap_or_else(|e| e.into_inner());
                g.tracks()?
            };
            // 调试期曾在此按根目录统计曲目并打印完整路径；正式构建既不该外泄
            // 曲库结构，也不必为「未变更直接复用」这条快路径做 O(曲目×根目录) 遍历。
            state
                .player
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_tracks(tracks);
            // 仅当确有未完成的 SACD 占位（如首次扫描中途被中断、ISO 尚未拆轨）
            // 才补跑一次解析；曲库未变且已解析完时完全跳过，**避免每次启动都无谓地
            // 触发 SACD 解析线程 —— 这是「曲库没变就不浪费系统资源」的关键一环。
            let has_pending_sacd = {
                let g = state.library.lock().unwrap_or_else(|e| e.into_inner());
                g.pending_tracks()?.iter().any(|t| t.iso_placeholder)
            };
            if has_pending_sacd {
                spawn_sacd_resolve(app);
            }
            return Ok(());
        }
    }

    // 一次性全量解析：目录遍历 + 逐文件元数据/时长(lofty/ffprobe) + CUE 精确拆分，
    // 一次完成、时长全部正确。整段在 `library_scan` 的 spawn_blocking 里跑（不阻塞
    // 主线程 / UI），进度经 `library://scan-progress` 上报；封面与 SACD 拆轨留按需。
    state.scan_cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    // force = 真正的全量重解析（传标志，基线仍保留）：逐文件 mtime 跳过全部失效，
    // 否则 lab 开关切换后的强扫不会重新解析未变更文件，增强解析与入队都不生效。
    // 基线保留 → 删除检测照常；ISO 的 unchanged 仍按 mtime 判定 → 不触发重复拆轨。
    let snapshot = state
        .library
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scan_snapshot()?;
    let result = scan_directory(&active_roots, &snapshot, app, force, &state.scan_cancel);
    let changed = result.changed_count;

    let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library.apply_scan(&result.upserts, &result.removed_ids)?;

    // 刷新播放器曲目缓存（占位轨道同样进入缓存，列表立即可渲染）。
    // 先取曲目并释放曲库锁，让 UI 尽快可用；磁盘密集的快照 / 指纹写入放到后面。
    let tracks = library.tracks()?;
    drop(library);
    state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .set_tracks(tracks);
    {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        // 本次扫描成功提交 → 记为「好状态」快照（崩溃回退的还原点，内部 5 分钟节流）
        library.commit_good_snapshot();
        // 记录根目录指纹，供下次扫描判断「是否未变更可跳过」
        let _ = library.save_scan_roots(&cur_roots);
    }

    // 变更/删除曲目封面内存缓存失效（磁盘缓存保留，文件恢复后仍可复用）
    if changed > 0 || !result.removed_ids.is_empty() {
        cover_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    // 实验室·元数据增强：扫描期入队的本地拆分候选 → 后台批量在线校验并回写
    verify::drain_and_spawn(app);

    // 不再常驻后台补解析普通曲目（那会把界面卡成「未响应」）。但 SACD ISO 拆轨
    // 很慢（sacd_extract 逐轨），放扫描里会拖住加载，故扫描后用一个**只处理 SACD**
    // 的后台线程按需拆：ISO 通常很少，逐个解析、让出 CPU、只短暂持库锁，
    // 不阻塞主加载与界面；结果经 library://tracks-resolved 增量更新前端。
    spawn_sacd_resolve(app);
    Ok(())
}

/// 扫描后按需拆解 SACD ISO 占位（虚拟分轨）并**预导出每轨 DSF 到缓存**。
///
/// 仅处理 `iso_placeholder` 条目（数量少），解析慢但逐个来、每轮让出 CPU，写库只短暂持锁，
/// 不阻塞主加载与界面；结果经 `library://tracks-resolved` 增量更新前端。拆轨后的 ISO 不再是
/// 占位，下次扫描自动跳过，幂等。
///
/// 健壮性：单碟坏数据（坏 ISO / 解析 panic）用 `catch_unwind` 隔离，不会把整条后台线程带崩
/// （否则排在后面的 ISO 全部漏解析）；单轨导出失败只记日志，不影响其余轨与整体拆轨。
/// 进度经 `library://scan-progress`（stage = `backfilling`）上报，前端据此显示「后台解析 x/y」。
pub(crate) fn spawn_sacd_resolve(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        let isos: Vec<Track> = {
            let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            match library.pending_tracks() {
                Ok(list) => list.into_iter().filter(|t| t.iso_placeholder).collect(),
                Err(e) => {
                    eprintln!("[sacd] 读取占位曲目失败: {e}");
                    Vec::new()
                }
            }
        };
        let total = isos.len() as u32;
        let mut done = 0u32;
        for iso in &isos {
            // 单碟坏数据不能带崩整条后台线程：panic 隔离 + 记日志，后续 ISO 仍照常拆轨
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                resolve_sacd_iso(iso)
            }));
            match outcome {
                Ok(Some(o)) => {
                    if !o.upserts.is_empty() || !o.removed.is_empty() {
                        flush_resolved(
                            state.inner(),
                            &handle,
                            o.upserts.clone(),
                            o.upserts,
                            o.removed,
                            o.remap,
                        );
                    }
                }
                Ok(None) => {
                    eprintln!(
                        "[library] SACD 拆轨无结果（可能非 SACD 镜像）：{}",
                        iso.file_path
                    );
                }
                Err(e) => {
                    eprintln!(
                        "[library] SACD 拆轨线程 panic（{}）：{:?}",
                        iso.file_path, e
                    );
                }
            }
            done += 1;
            // 上报进度：复用 backfilling 阶段，前端据此显示「后台解析 x/y」（含 SACD 拆轨）
            emit_backfill_progress(&handle, done, total, Some(iso.file_path.clone()));
            // 让出：ISO 拆轨慢，避免长时间占用 CPU / IO
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        // 收尾：SACD 拆轨完成回到 Done（仅在有 SACD 时才发，避免无谓事件）
        if total > 0 {
            emit_scan_stage(&handle, ScanStage::Done, done, total, None);
        }
    });
}

/// 拆一个 SACD ISO 占位为虚拟分轨，并在扫描期**预导出每轨 DSF 到缓存**，
/// 使后续播放无需再花长时间拆轨 / 解码。返回待写库的解析产物；解析失败返回 `None`。
///
/// 与 `resolve_placeholder` 的 SACD 分支等价（建虚拟轨 + 占位→分轨重映射），额外在写库前
/// 预导出每轨 DSF：播放链路 `spawn_sacd_decoder` 看到缓存命中即跳过导出，起播更快。
fn resolve_sacd_iso(iso: &Track) -> Option<ResolveOutcome> {
    let path = Path::new(&iso.file_path);
    let mut disc = SacdDisc::open(path)?;
    disc.probe_durations();
    let tracks = disc.to_tracks();
    if tracks.is_empty() {
        return None;
    }
    // 预导出每轨 DSF（即使个别轨失败也不影响其余轨与整体拆轨）。
    // Android 内部存储有限，整碟批量导出可达数 GB：跳过预导出，改由播放时
    // engine::export_sacd_dsf_native 按需导出单轨并复用缓存，避免扫描期撑爆存储。
    if !cfg!(target_os = "android") {
        for t in &tracks {
            let idx = t.sacd_track_index as usize;
            if let Err(e) = pre_export_sacd_dsf(path, &disc, idx) {
                eprintln!(
                    "[library] SACD 预导出失败（{} 轨 {}）：{}",
                    iso.file_path, idx, e
                );
            }
        }
    }
    let mut remap = HashMap::new();
    remap.insert(iso.id.clone(), tracks.iter().map(|t| t.id.clone()).collect());
    Some(ResolveOutcome {
        upserts: tracks,
        removed: vec![iso.id.clone()],
        existing: Vec::new(),
        remap,
    })
}

/// 两阶段懒加载 - 阶段二「后台补解析」（异步线程，不阻塞 UI）。
///
/// **按本地 / 网络分流**（用户明确要求区分两类路径）：
///  - 本地磁盘：**深度解析**——元数据 + CUE 分轨 + SACD 虚拟分轨一次到位，
///    用户在播放列表里立刻能看到分轨（不必等到点播放）；
///  - 网络共享：**浅解析**——只读文件头取标签 / 时长（lofty / ffprobe 头部），
///    CUE 分轨与 SACD 虚拟分轨需要读取整碟数据，留待播放时按需解析，
///    避免一次把共享带宽打满。
///
/// 解析结果按批写库，并通过 `library://tracks-resolved` 推送前端增量更新
/// （带 `removedIds`：整碟镜像被分轨取代时，占位条目需同步移除）；
/// 进度经 `library://scan-progress`（stage = `backfilling`）上报，
/// 前端据此显示「后台解析中 x/y」。
///
/// 单趟处理全部待解析条目（本地在前、网络在后）；解析失败的文件保留占位，
/// 下次扫描 / 播放时再试。`cancel` 由 `library_cancel_scan` 置位，用户主动
/// 取消时立即中止，已写入的批次保留，剩余条目留待下次扫描 / 启动继续。
#[allow(dead_code)]
pub(crate) fn spawn_lazy_backfill(
    app: &AppHandle,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let Some(app_state) = handle.try_state::<AppState>() else {
            return;
        };

        // 待解析条目：本地优先（让用户尽快看到 CUE / SACD 分轨），网络随后
        let pending = match app_state.library.lock() {
            Ok(g) => match g.pending_tracks() {
                Ok(list) => list,
                Err(e) => {
                    eprintln!("[library] 读取待解析曲目失败: {e}");
                    return;
                }
            },
            Err(_) => return,
        };
        if pending.is_empty() {
            return;
        }
        let (local, remote): (Vec<Track>, Vec<Track>) = pending
            .into_iter()
            .partition(|t| !is_network_path(&t.file_path));

        let total = (local.len() + remote.len()) as u32;
        let mut processed = 0u32;
        // 库内已入库的 CUE 分轨（增量局部发现时用于清理失效分轨）
        let known_cue_tracks = {
            let library = app_state.library.lock().unwrap_or_else(|e| e.into_inner());
            match library.cue_tracks() {
                Ok(list) => list,
                Err(e) => {
                    eprintln!("[library] 读取 CUE 分轨失败: {e}");
                    return;
                }
            }
        };
        let mut ctx = ResolveContext::new(known_cue_tracks, true);

        for (batch, depth) in [(local, ResolveDepth::Deep), (remote, ResolveDepth::Shallow)] {
            let mut upserts: Vec<Track> = Vec::new();
            let mut resolved: Vec<Track> = Vec::new();
            let mut removed: Vec<String> = Vec::new();
            let mut remaps: HashMap<String, Vec<String>> = HashMap::new();
            for placeholder in batch {
                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                // 单条坏数据（坏 ISO / 坏 CUE）不能把整条后台线程带崩，
                // 否则排在后面的曲目（含 CUE 分轨）会全部漏解析。
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    resolve_placeholder(&placeholder, depth, &mut ctx)
                }));
                let outcome = match outcome {
                    Ok(o) => o,
                    Err(_) => {
                        eprintln!(
                            "[library] 解析占位时 panic，跳过该条目: {}",
                            placeholder.file_path
                        );
                        ResolveOutcome::empty()
                    }
                };
                if !outcome.upserts.is_empty() {
                    upserts.extend(outcome.upserts.iter().cloned());
                    resolved.extend(outcome.upserts.iter().cloned());
                }
                removed.extend(outcome.removed.iter().cloned());
                for (k, v) in outcome.remap {
                    remaps.insert(k, v);
                }
                processed += 1;

                // 进度：每 8 条上报一次（避免事件洪泛）
                if processed % 8 == 0 || processed == total {
                    emit_backfill_progress(
                        &handle,
                        processed,
                        total,
                        Some(placeholder.file_path.clone()),
                    );
                }
                // 每 32 条提交一批，避免长时间占用库锁
                if upserts.len() >= 32 {
                    flush_resolved(
                        app_state.inner(),
                        &handle,
                        std::mem::take(&mut upserts),
                        std::mem::take(&mut resolved),
                        std::mem::take(&mut removed),
                        std::mem::take(&mut remaps),
                    );
                    // 让出 CPU / IO：后台解析是低优先级任务，主动歇一下，
                    // 避免把机器跑满、影响正在进行的音频解码与 UI 交互。
                    std::thread::sleep(std::time::Duration::from_millis(12));
                }
                // 每条之间也让出时间片，进一步降低与播放线程的争抢
                std::thread::yield_now();
            }
            flush_resolved(
                app_state.inner(),
                &handle,
                upserts,
                resolved,
                removed,
                remaps,
            );
        }

        // 收尾：进度回到 done（前端把「后台解析」指示器收起）
        emit_scan_stage(&handle, ScanStage::Done, processed, total, None);
    });
}

/// 后台补解析的深度策略：本地与网络走完全不同的解析路径。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResolveDepth {
    /// 深度解析（本地磁盘）：元数据 + CUE 分轨 + SACD 虚拟分轨。
    Deep,
    /// 浅解析（网络共享）：只读文件头取标签 / 时长；虚拟分轨留待播放时按需解析。
    Shallow,
}

/// 单个占位轨道的解析产物。
struct ResolveOutcome {
    /// 本次解析产出、需要写入曲库的曲目
    upserts: Vec<Track>,
    /// 需要从曲库移除的占位 id（整碟镜像被 CUE 分轨取代时）
    removed: Vec<String>,
    /// 分轨此前已入库（无需重复写入）；播放路径直接复用这一份
    existing: Vec<Track>,
    /// 重映射：被替换的占位 id → 新分轨 id（CUE / SACD 场景）。
    /// 用于同步播放队列，使后台解析不打断正在进行的播放。
    remap: HashMap<String, Vec<String>>,
}

impl ResolveOutcome {
    fn empty() -> Self {
        Self {
            upserts: Vec::new(),
            removed: Vec::new(),
            existing: Vec::new(),
            remap: HashMap::new(),
        }
    }
}

/// 解析上下文：持有「整碟键 → CUE 分轨」索引与「库内已入库分轨」索引，
/// 供 `resolve_placeholder` 判定一个占位轨道应被拆成哪些 CUE 分轨。
///
/// 索引采用**增量局部发现**：`ensure_cue_for(audio_path)` 只扫该音频文件所在目录
/// 及有限层父目录（已扫目录缓存，整库每个目录至多扫一次），**绝不递归整棵曲库树**。
/// 因此：
/// - 点播时按需解析只扫相关几个目录，瞬时返回，不再阻塞 UI / 播放控制线程；
/// - 后台补解析线程复用同一逻辑，覆盖度与旧版一致（镜像与 CUE 不必同级，
///   只要 CUE 位于音频文件的祖先目录内即可），同时把 CUE 发现的 IO 成本摊到
///   各占位解析上，而非启动时一次性全树扫描。
struct ResolveContext {
    /// 整碟键 → CUE 分轨（按需增量填充）
    cue_by_disc: HashMap<(String, String), Vec<Track>>,
    /// 库内已入库的 CUE 分轨（按整碟键索引），用于清理「CUE 已删 / 改名」后
    /// 残留的失效分轨（避免列表里留下重复条目）。
    known_discs: HashMap<(String, String), Vec<Track>>,
    /// 已扫描过 CUE 的目录（非递归列举 + 解析），避免重复扫描
    scanned_dirs: HashSet<PathBuf>,
    /// 廉价模式：后台线程只做「CUE 文本分轨检测」，**不探测音频 / 不读封面 /
    /// 不解析 SACD**——这些昂贵工作全部改为按需（滚动 / 播放时才做）。
    /// 点播路径 `resolve_one` 用全量模式（probe 精确时长）。
    cheap: bool,
}

impl ResolveContext {
    /// 以「库内已入库的 CUE 分轨」构建上下文（不扫描文件系统）。
    /// `cheap=true` 为后台廉价检测模式（只见 CUE 文本，不碰音频）。
    fn new(known_cue_tracks: Vec<Track>, cheap: bool) -> Self {
        // 库内已入库分轨：按整碟键索引（清理失效分轨用）
        let mut known_discs: HashMap<(String, String), Vec<Track>> = HashMap::new();
        for t in known_cue_tracks {
            if let Some(key) = disc_key(&t.file_path) {
                known_discs.entry(key).or_default().push(t);
            }
        }
        Self {
            cue_by_disc: HashMap::new(),
            known_discs,
            scanned_dirs: HashSet::new(),
            cheap,
        }
    }

    /// 确保 `audio_path` 所在目录及**全部祖先目录**内的 `.cue` 已解析并入索引。
    ///
    /// 只在尚未扫描过的目录上做「非递归列举 .cue + 解析」，整库每个目录至多扫一次。
    /// 沿音频文件的祖先链向上扫到根（不递归整棵子树），因此：
    /// - 覆盖度与旧版全树扫描一致——CUE 位于镜像任意上级目录都能命中
    ///   （如 `Album.cue` 在根、`FILE "sub/CDImage.flac"`）；
    /// - 开销极小：每个相关目录只扫一次；廉价模式只读 .cue 文本、不探测音频。
    fn ensure_cue_for(&mut self, audio_path: &str) {
        let mut dir = Path::new(audio_path).parent().map(|p| p.to_path_buf());
        while let Some(d) = dir {
            if !self.scanned_dirs.contains(&d) {
                self.scanned_dirs.insert(d.clone());
                for cue in list_cue_files(&d) {
                    let parsed = if self.cheap {
                        parse_cue_light(&cue)
                    } else {
                        parse_cue(&cue)
                    };
                    for track in parsed {
                        if let Some(key) = disc_key(&track.file_path) {
                            self.cue_by_disc.entry(key).or_default().push(track);
                        }
                    }
                }
            }
            // 向上一层；根目录的 parent 指向自身，需判等防死循环
            match d.parent() {
                Some(p) if p != d => dir = Some(p.to_path_buf()),
                _ => break,
            }
        }
    }
}

/// 解析一个占位轨道（**不写库**），返回待入库曲目与待移除的占位 id。
///
/// - 普通音频占位：解析完整元数据；若所在目录的 CUE 引用了它（整碟镜像），
///   则产出 CUE 分轨并移除镜像占位；
/// - SACD ISO 占位（iso_placeholder）：`SacdDisc::open` 完整解析，产出虚拟
///   分轨并移除占位；解析失败保留占位（前端提示暂不可解析）；
/// - 网络共享（`ResolveDepth::Shallow`）：只取元数据，虚拟分轨留待播放时解析。
fn resolve_placeholder(
    placeholder: &Track,
    depth: ResolveDepth,
    ctx: &mut ResolveContext,
) -> ResolveOutcome {
    let path = Path::new(&placeholder.file_path);

    // SACD ISO 占位：拆虚拟分轨要读整张镜像——本地深度解析，
    // 网络共享留待播放时按需解析（否则一次就把共享带宽打满）。
    // 廉价（后台检测）模式：跳过，留待播放时按需解析。
    if placeholder.iso_placeholder {
        if depth == ResolveDepth::Shallow || ctx.cheap {
            return ResolveOutcome::empty();
        }
        let Some(mut disc) = SacdDisc::open(path) else {
            return ResolveOutcome::empty();
        };
        disc.probe_durations();
        let tracks = disc.to_tracks();
        if tracks.is_empty() {
            return ResolveOutcome::empty();
        }
        let mut remap = HashMap::new();
        remap.insert(
            placeholder.id.clone(),
            tracks.iter().map(|t| t.id.clone()).collect(),
        );
        return ResolveOutcome {
            upserts: tracks,
            removed: vec![placeholder.id.clone()],
            existing: Vec::new(),
            remap,
        };
    }

    // CUE 分轨（仅本地深度解析）。
    // 分轨的标题 / 专辑 / 时长全部来自 CUE 本身，不依赖镜像能否解析出元数据，
    // 故这一步排在 parse_track 之前（整碟镜像的元数据常为空）。
    //
    // 匹配基于「整碟键」（目录 + 基名），与镜像 / CUE 是否同级无关——只要 CUE
    // 引用的音频文件就是库内这个镜像即可（复刻旧版 scan_directory 的覆盖度）。
    if depth == ResolveDepth::Deep {
        // 增量局部发现：只扫本曲目所在目录及有限层父目录的 .cue（已扫目录缓存），
        // 不递归整棵曲库树——点播路径只扫相关几个目录、瞬时返回，不阻塞 UI；
        // 后台补解析线程复用同一逻辑，把 CUE 发现的 IO 成本摊到各占位解析上。
        // 网络共享走 Shallow 分支，不在此触发任何 CUE 发现（避免打满带宽）。
        ctx.ensure_cue_for(&placeholder.file_path);
        if let Some(key) = disc_key(&placeholder.file_path) {
            // 情况一：某个 CUE 引用了该镜像 → 用分轨取代整碟占位
            if let Some(matching) = ctx.cue_by_disc.get(&key) {
                let matching = matching.clone();
                // 旧分轨（cue 改名 / 改内容后 id 变化的那些）需清理；
                // 注意**不能**删除本轮即将写入的同 id 分轨——apply_scan 先 upsert
                // 后 remove，同 id 会把自己删掉。
                let matching_ids: std::collections::HashSet<String> =
                    matching.iter().map(|t| t.id.clone()).collect();
                let mut removed: Vec<String> = ctx
                    .known_discs
                    .get(&key)
                    .map(|tracks| tracks.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| !matching_ids.contains(id))
                    .collect();
                removed.push(placeholder.id.clone());
                let mut remap = HashMap::new();
                remap.insert(
                    placeholder.id.clone(),
                    matching.iter().map(|t| t.id.clone()).collect(),
                );
                return ResolveOutcome {
                    upserts: matching,
                    removed,
                    existing: Vec::new(),
                    remap,
                };
            }
            // 情况二：该整碟已不被任何 CUE 引用（cue 被删 / 改名）→ 退回普通单曲，
            // 同时清掉失效的旧分轨，避免列表里留下重复条目。
            // 注意：占位 id **不能**进本分支的「去重」移除——普通单曲用同一个 id
            // （upsert 覆盖占位），同 id 先 upsert 后 remove 会把自己删掉。
            if let Some(stale) = ctx.known_discs.get(&key) {
                let mut removed: Vec<String> = stale.iter().map(|t| t.id.clone()).collect();
                let Some(mut full) = parse_track(path) else {
                    // 解析失败：保留占位（含失效旧分轨），交由播放时按需解析
                    return ResolveOutcome {
                        upserts: Vec::new(),
                        removed,
                        existing: Vec::new(),
                        remap: HashMap::new(),
                    };
                };
                full.id = placeholder.id.clone();
                removed.push(placeholder.id.clone());
                return ResolveOutcome {
                    upserts: vec![full],
                    removed,
                    existing: Vec::new(),
                    remap: HashMap::new(),
                };
            }
        }
    }

    // 普通单曲：同 id 覆盖占位。
    // 注意**不能**同时把该 id 放进 removed——`apply_scan` 先 upsert 后 remove，
    // 同 id 会把自己删掉（历史 bug：解析完成的曲目在库里凭空消失）。
    //
    // 廉价（后台检测）模式：跳过音频标签解析——普通曲目元数据改为按需
    // （滚动可见 / 播放时才解析），避免后台把整库音频读一遍拖垮性能。
    if ctx.cheap {
        return ResolveOutcome::empty();
    }
    let Some(mut full) = parse_track(path) else {
        // 解析失败：保留占位，交由播放时按需解析
        return ResolveOutcome::empty();
    };
    full.id = placeholder.id.clone();
    ResolveOutcome {
        upserts: vec![full],
        removed: Vec::new(),
        existing: Vec::new(),
        remap: HashMap::new(),
    }
}

/// 提交一批解析结果到曲库，并推送前端增量事件。
#[allow(dead_code)]
fn flush_resolved(
    app_state: &AppState,
    handle: &AppHandle,
    upserts: Vec<Track>,
    resolved: Vec<Track>,
    removed: Vec<String>,
    remaps: HashMap<String, Vec<String>>,
) {
    if upserts.is_empty() && removed.is_empty() {
        return;
    }
    // 防御：`apply_scan` 先 upsert 后 remove，同 id 会把自己删掉。
    // 移除清单里与本批待写入曲目同 id 的条目（历史 bug：解析完成的曲目凭空消失）。
    let upsert_ids: std::collections::HashSet<&str> =
        upserts.iter().map(|t| t.id.as_str()).collect();
    let removed: Vec<String> = removed
        .into_iter()
        .filter(|id| !upsert_ids.contains(id.as_str()))
        .collect();
    let mut committed = true;
    {
        let Ok(mut library) = app_state.library.lock() else {
            return;
        };
        if let Err(e) = library.apply_scan(&upserts, &removed) {
            eprintln!("[library] 后台补解析写库失败: {e}");
            committed = false;
        }
        // 注意：不在此调用 library.tracks()。全库去重 SQL 在大曲库下开销可观，
        // 每批（约 32 条）都跑一遍会在持锁期间长时间拖住主线程，造成「未响应」。
        // 改为增量维护播放器缓存（只增删本批变更），library 锁在此尽快释放。
        drop(library);
        // 写库失败时不更新播放器缓存、也不广播成功事件：否则前端显示的新曲目
        // 其实没落库，重启后又变回旧数据，且错误被完全掩盖。
        if committed {
            let mut player = app_state
                .player
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            player.apply_track_changes(&upserts, &removed);
            player.remap_context(&remaps);
        }
    }
    if committed && (!resolved.is_empty() || !removed.is_empty()) {
        let _ = handle.emit(
            "library://tracks-resolved",
            serde_json::json!({ "tracks": &resolved, "removedIds": &removed }),
        );
    }
}

/// 后台补解析进度上报（stage = backfilling）。
#[allow(dead_code)]
fn emit_backfill_progress(
    app: &AppHandle,
    processed: u32,
    total: u32,
    current_path: Option<String>,
) {
    emit_scan_stage(
        app,
        ScanStage::Backfilling,
        processed,
        total,
        current_path,
    );
}

/// 扫描 / 补解析进度事件上报。
#[allow(dead_code)]
fn emit_scan_stage(
    app: &AppHandle,
    stage: ScanStage,
    processed: u32,
    total: u32,
    current_path: Option<String>,
) {
    let _ = app.emit(
        "library://scan-progress",
        ScanProgress {
            stage,
            processed,
            total,
            current_path,
            error: None,
        },
    );
}

/// 判断路径是否为网络共享路径。
///
/// - UNC：`\\host\share` 或 `//host/share`；
/// - Windows 映射盘符（`Y:\music` 实际指向网络共享）——按 `GetDriveTypeW`
///   返回 `DRIVE_REMOTE` 判定，否则「把共享映射成盘符」的用户会被当成本地盘，
///   后台补解析会逐文件走网络 IO，重新引入卡顿；
/// - Linux：`/mnt/`、`/run/media/` 等非常驻挂载前缀。
#[allow(dead_code)]
fn is_network_path(path: &str) -> bool {
    // 各平台分支一律「显式 return」，避免多 cfg 块位于尾表达式位置时的类型歧义。
    #[cfg(target_os = "linux")]
    {
        return path.starts_with("//") || path.starts_with("/mnt/") || path.starts_with("/run/media/");
    }
    #[cfg(target_os = "windows")]
    {
        if path.starts_with("\\\\") || path.starts_with("//") {
            return true;
        }
        return is_windows_remote_drive(path);
    }
    // macOS：仅 UNC / SMB 风格路径（`//host/share`）算网络路径；
    // 不可调用仅 Windows 存在的 `is_windows_remote_drive`，否则 macOS 构建失败。
    #[cfg(target_os = "macos")]
    {
        return path.starts_with("//");
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        return path.starts_with("//");
    }
}

/// Windows：路径带盘符且该盘是「网络驱动器」时为 true。
#[allow(dead_code)]
#[cfg(target_os = "windows")]
fn is_windows_remote_drive(path: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;

    let bytes = path.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let root: Vec<u16> = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase())
        .encode_utf16()
        .collect();
    // Windows 常量：DRIVE_FIXED = 3，DRIVE_REMOTE = 4。此前误写成 3 会把本地盘
    // 误判为网络盘（进而被后台补解析跳过，本地条目长期停在 0:00），此处修正为 4。
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 4 }
}

/// 两阶段懒加载 - 阶段二「播放时按需解析」。
///
/// 播放某曲目（或显式点击 SACD/CUE 条目）前调用：把占位轨道解析为完整轨道
/// （含元数据 / 封面 / CUE 分轨 / SACD 分轨），解析结果写入曲库并通过
/// `library://tracks-resolved` 事件推送前端增量更新。
/// 已解析曲目若文本元数据仍为未知占位，也会在此按同一套规则重读文件头补全。
///
/// 与后台补解析（`spawn_lazy_backfill`）共用同一套解析逻辑
/// （`resolve_placeholder`），区别只有两点：
///  - 一律按**深度**解析（本地 / 网络一视同仁——用户已经明确点开这首了）；
///  - 解析结果直接返回给调用方（播放流程需要拿到真实曲目才能起播）。
///
/// 返回解析后的完整曲目列表（前端可据此渲染 / 播放）。
#[tauri::command]
pub async fn library_resolve_track(
    state: State<'_, AppState>,
    app: AppHandle,
    track_id: String,
) -> AppResult<Vec<Track>> {
    let initial = state
        .library
        .lock()
        .unwrap()
        .get_track(&track_id)
        .ok_or_else(|| AppError::Library(format!("曲目不存在: {}", track_id)))?;

    // 已完成解析：直接返回（含占位解析失败等场景的幂等路径）。
    // 例外：文本元数据仍未知时，后台重读文件头补全（媒体播放 / 预加载入口）。
    if !initial.metadata_pending && !scan::needs_metadata_refresh(&initial) {
        return Ok(vec![initial]);
    }

    // 解析可能耗时（网络文件 / SACD ISO / CUE probe），放到阻塞池异步执行。
    // 注意：State 是函数级借用，不能跨 spawn_blocking；闭包内从 owned AppHandle 取状态。
    let handle = app.clone();
    let id = initial.id.clone();
    let resolve_id = id.clone();

    // 解析可能耗时（网络文件 / SACD ISO / CUE probe），放到阻塞池异步执行
    let resolved: Vec<Track> = tauri::async_runtime::spawn_blocking(move || {
        let app_state = handle.state::<AppState>().inner();
        resolve_one(app_state, &resolve_id)
    })
    .await
    .unwrap_or_else(|_| vec![initial.clone()]);

    // 占位被分轨取代时，前端需同步移除旧占位（避免幽灵条目）
    let replaced = !resolved.iter().any(|t| t.id == id);
    let _ = app.emit(
        "library://tracks-resolved",
        serde_json::json!({
            "tracks": &resolved,
            "removedIds": if replaced { vec![id.as_str()] } else { Vec::<&str>::new() },
        }),
    );
    Ok(resolved)
}

/// 按需批量解析（滚动可见项 / 预播放加载调用）：补**普通占位**的音频标签 / 时长；
/// 已解析但文本元数据仍未知的曲目也会重读文件头（标签 → 附属文件 → 文件名拆分）。
/// **不拆 CUE、不碰 SACD / ISO**——那些由后台廉价检测或播放时按需处理，
/// 避免滚动时触发重活。网络文件同样只读所需标签。结果写库 + 增量推前端。
#[tauri::command]
pub async fn library_resolve_tracks(app: AppHandle, ids: Vec<String>) -> AppResult<Vec<Track>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut upserts: Vec<Track> = Vec::new();
        // 一次性持锁批量取出所有目标曲目，避免逐 ID 的 N+1 查询与锁竞争
        let tracks = state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_tracks_batch(&ids);
        for id in &ids {
            let Some(track) = tracks.get(id) else {
                continue;
            };
            // 已解析曲目：仅当文本元数据仍为未知占位时重读文件头（预加载 / 滚动可见）；
            // CUE 分轨（已有标题）/ ISO·SACD 占位另按需处理
            if !track.metadata_pending {
                if let Some(refreshed) = scan::refresh_metadata_from_header(track) {
                    upserts.push(refreshed);
                }
                continue;
            }
            if track.is_cue || track.iso_placeholder {
                continue;
            }
            if let Some(mut full) = parse_track(Path::new(&track.file_path)) {
                full.id = track.id.clone();
                upserts.push(full);
            }
        }
        if upserts.is_empty() {
            return Ok(Vec::new());
        }
        {
            let Ok(mut library) = state.library.lock() else {
                return Ok(upserts);
            };
            let _ = library.apply_scan(&upserts, &[]);
            drop(library);
            state.player.lock().unwrap_or_else(|e| e.into_inner()).apply_track_changes(&upserts, &[]);
        }
        // 不在此发事件：结果由调用方（前端 store.resolveTracks）直接增量合并，
        // 避免与合帧监听重复应用。播放路径的 resolve_one 仍走事件（前端未直接合并）。
        // 实验室·元数据增强：懒解析期入队的拆分候选 → 后台在线校验
        verify::drain_and_spawn(&app);
        Ok(upserts)
    })
    .await
    .map_err(|e| AppError::Library(format!("批量解析任务执行失败: {e}")))?
}
///
/// 返回可播放的曲目列表：解析失败时返回原占位（前端提示暂不可解析）。
fn resolve_one(app_state: &AppState, id: &str) -> Vec<Track> {
    let (placeholder, known_cue_tracks) = {
        let library = app_state.library.lock().unwrap_or_else(|e| e.into_inner());
        let cue = match library.cue_tracks() {
            Ok(list) => list,
            Err(e) => {
                eprintln!("[library] 读取 CUE 分轨失败: {e}");
                Vec::new()
            }
        };
        (library.get_track(id), cue)
    };
    let Some(placeholder) = placeholder else {
        return Vec::new();
    };
    // 媒体播放 / 预播放加载：已解析曲目若文本元数据仍为未知占位，按与扫描相同的
    // 规则重读一次文件头（标签 → 附属文件 → 文件名拆分），有变化才写库并推事件。
    if !placeholder.metadata_pending {
        let Some(refreshed) = scan::refresh_metadata_from_header(&placeholder) else {
            return vec![placeholder];
        };
        {
            let Ok(mut library) = app_state.library.lock() else {
                return vec![refreshed];
            };
            let _ = library.apply_scan(std::slice::from_ref(&refreshed), &[]);
            drop(library);
            app_state
                .player
                .lock()
                .unwrap()
                .apply_track_changes(std::slice::from_ref(&refreshed), &[]);
        }
        return vec![refreshed];
    }
    // 增量局部发现：只扫本曲目附近目录的 CUE，点播路径不阻塞、瞬时返回
    let mut ctx = ResolveContext::new(known_cue_tracks, false);
    let outcome = resolve_placeholder(&placeholder, ResolveDepth::Deep, &mut ctx);
    if outcome.upserts.is_empty() && outcome.existing.is_empty() {
        // 解析失败：保留占位，交由前端提示
        return vec![placeholder];
    }
    let tracks = if outcome.upserts.is_empty() {
        // 分轨此前已入库：直接复用，不重复写库
        outcome.existing.clone()
    } else {
        outcome.upserts.clone()
    };
    {
        let Ok(mut library) = app_state.library.lock() else {
            return tracks;
        };
        let _ = library.apply_scan(&outcome.upserts, &outcome.removed);
        drop(library);
        // 增量更新播放器曲目缓存（避免每次点播都全库去重 + 整表克隆，大库下会拖慢点播）；
        // 若占位被 CUE/SACD 分轨取代，平滑迁移播放队列引用，不打断播放。
        let mut player = app_state.player.lock().unwrap_or_else(|e| e.into_inner());
        player.apply_track_changes(&outcome.upserts, &outcome.removed);
        player.remap_context(&outcome.remap);
    }
    tracks
}

/// 请求取消当前扫描：置位取消标志，快扫占位循环与后台补解析随即中止
/// （已写入的批次保留，剩余文件保持占位，下次扫描/播放时再处理）。
#[tauri::command]
pub fn library_cancel_scan(state: State<'_, AppState>) -> AppResult<()> {
    state
        .scan_cancel
        .store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// 全文搜索；limit 默认 200，上限 500。
///
/// # match_mode
/// - `"fuzzy"`（默认 / None）：FTS5 trigram，中文子串 + 英文片段都覆盖；短于 3 字符退 LIKE
/// - `"exact"`：精确子串 LIKE COLLATE NOCASE，title 命中优先排序
#[tauri::command]
pub async fn library_search(
    app: AppHandle,
    query: String,
    limit: Option<usize>,
    match_mode: Option<String>,
) -> AppResult<Vec<Track>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        Ok(state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .search(&query, limit.unwrap_or(200), match_mode.as_deref().unwrap_or("fuzzy")))
    })
    .await
    .map_err(|e| AppError::Library(format!("全文搜索任务失败: {e}")))?
}

#[tauri::command]
pub async fn library_tracks(app: AppHandle) -> AppResult<Vec<Track>> {
    // 重查询放到阻塞线程池，避免加载期间阻塞主线程 / 事件循环导致界面卡住
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state.library.lock().unwrap_or_else(|e| e.into_inner()).tracks()
    })
    .await
    .map_err(|e| AppError::Library(format!("查询曲目失败: {e}")))?
}

// ---- 封面（内嵌 → 同名边车 → 在线 → 前端默认图） ------------------------

/// 单曲封面内存缓存上限：超限按先进先出淘汰最旧条目，避免大曲库下内存无界增长。
const COVER_CACHE_MAX_ENTRIES: usize = 1500;
/// 分组（专辑/艺术家）封面内存缓存上限。
const GROUP_COVER_CACHE_MAX_ENTRIES: usize = 300;

/// 带条目上限的 FIFO 缓存：插入已存在 key 只更新值（不调整顺序），
/// 超限时从队首淘汰最旧条目。够用即可，避免引入 linked-list 开销。
struct LruMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    max_entries: usize,
}

impl<K: Eq + std::hash::Hash + Clone, V> LruMap<K, V> {
    fn new(max_entries: usize) -> Self {
        Self {
            map: HashMap::with_capacity(max_entries),
            order: VecDeque::with_capacity(max_entries),
            max_entries,
        }
    }

    fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + std::hash::Hash + ?Sized,
    {
        self.map.get(key)
    }

    fn insert(&mut self, key: K, value: V) {
        if self.map.contains_key(&key) {
            self.map.insert(key, value);
            return;
        }
        while self.map.len() >= self.max_entries {
            if let Some(old_key) = self.order.pop_front() {
                self.map.remove(&old_key);
            } else {
                break;
            }
        }
        self.map.insert(key.clone(), value);
        self.order.push_back(key);
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// 内存封面缓存：track_id → data URL/磁盘路径；值为 None 表示本会话已确认无封面（负缓存）。
/// 超 COVER_CACHE_MAX_ENTRIES 条目时按先进先出淘汰。
fn cover_cache() -> &'static Mutex<LruMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<LruMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LruMap::new(COVER_CACHE_MAX_ENTRIES)))
}

/// W-05：封面解析 singleflight——同一 key 的并发 miss 只允许一个调用方真正
/// 走回落链解析，其余等锁后直接读缓存。没有它时，歌曲列表一屏几百行、
/// 同专辑曲目各自 miss，会并发触发 N 次「内嵌 → 边车 → 目录图 → 在线」
/// 重复解码，表现为 CPU 火焰式尖峰。
fn cover_inflight() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 获取 key 的飞行锁（进入昂贵解析前调用）
fn cover_flight_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = cover_inflight().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 解析结束（Drop，含早退与 panic 展开）后移除飞行锁条目，
/// 避免 map 随曲目数无界增长。
struct CoverFlightGuard {
    key: String,
}

impl CoverFlightGuard {
    fn new(key: &str) -> Self {
        Self { key: key.to_string() }
    }
}

impl Drop for CoverFlightGuard {
    fn drop(&mut self) {
        let mut map = cover_inflight().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&self.key);
    }
}

/// 磁盘缓存可能出现的扩展名（与 cover::resolve_cover 嗅探结果对齐）
const CACHE_EXTS: &[&str] = &["jpg", "png", "webp", "gif", "bmp"];

/// track_id / group key → 磁盘缓存文件名（sha256 十六进制，避免非法路径字符）。
/// 尺寸后缀让不同 coverMaxSize 的缩略图互不覆盖：用户调小后不会继续命中旧的大图。
fn cache_stem(cache_key: &str, thumb_max: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(cache_key.as_bytes());
    format!("{:x}-t{}", hasher.finalize(), thumb_max)
}

/// 当前配置里的封面缩略图上限（已归一化，脏值不会进入解码/缓存路径）。
fn cover_thumb_max(state: &State<'_, AppState>) -> u32 {
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cover_max_size
}

/// 配置变化时清空内存封面缓存；磁盘缓存按尺寸后缀天然隔离，无需删除。
pub fn clear_cover_caches() {
    cover_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    group_cover_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 写磁盘缓存（内嵌/边车/在线任一来源成功后都落盘，下次启动免解析免联网）
///
/// 缓存是纯优化：写失败（目录不可写 / 磁盘满）不影响本次取封面，但会打印一行诊断日志，
/// 便于定位「封面文件缺失」类问题（历史上曾因缓存目录换名而 asset scope 未同步放行）。
fn write_disk_cache(
    cache_dir: &std::path::Path,
    track_id: &str,
    mime: &str,
    data: &[u8],
    thumb_max: u32,
) {
    if let Err(e) = std::fs::create_dir_all(cache_dir) {
        eprintln!("[cover] 创建封面缓存目录失败 {}: {e}", cache_dir.display());
        return;
    }
    let path = cache_dir.join(format!(
        "{}.{}",
        cache_stem(track_id, thumb_max),
        cover::ext_for_mime(mime)
    ));
    if let Err(e) = std::fs::write(&path, data) {
        eprintln!("[cover] 写入封面缓存失败 {}: {e}", path.display());
    } else {
        // 增量失效：磁盘缓存超过上限时，按文件修改时间淘汰最旧条目，避免目录无限增长。
        if let Err(e) = prune_disk_cache(cache_dir) {
            eprintln!("[cover] 清理封面磁盘缓存失败 {}: {e}", cache_dir.display());
        }
    }
}

/// 磁盘封面缓存条目上限：超过后按文件修改时间（最旧优先）删除。
const COVER_DISK_CACHE_MAX_ENTRIES: usize = 2000;

/// 按修改时间淘汰最旧的封面缓存文件，使目录条目不超过上限。
/// 仅删除常见图片扩展名的文件，避免误删目录中非缓存文件。
fn prune_disk_cache(cache_dir: &std::path::Path) -> std::io::Result<()> {
    let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = Vec::new();
    for entry in std::fs::read_dir(cache_dir)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if !metadata.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !CACHE_EXTS.contains(&ext) {
            continue;
        }
        let modified = metadata.modified()?;
        files.push((path, modified));
    }
    if files.len() <= COVER_DISK_CACHE_MAX_ENTRIES {
        return Ok(());
    }
    // 按修改时间升序：最旧的在前，优先删除。
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let remove_count = files.len() - COVER_DISK_CACHE_MAX_ENTRIES;
    for (path, _) in files.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(&path);
    }
    Ok(())
}

///
 /// 读取曲目封面（以**专辑**为主，减少每曲目重复抽取/存储）：
///  - 若曲目属于专辑（album_id 存在），优先复用专辑级封面缓存（`load_group_cover_path`
///    已做内存/磁盘缓存与缩略化落盘），同专辑各曲目共享同一份封面；
///  - 无专辑或专辑未命中时，回退为曲目自身封面（仍缩略化后落盘到曲目键）。
 ///
 /// 放大查看等需要原图的场景可走 `library_cover_full`（不缩放）。
 #[tauri::command]
 pub async fn library_cover(
     state: State<'_, AppState>,
     track_id: String,
 ) -> AppResult<Option<String>> {
     // 1) 内存命中
     {
         let cache = cover_cache().lock().unwrap_or_else(|e| e.into_inner());
         if let Some(hit) = cache.get(&track_id) {
             return Ok(hit.clone());
         }
     }

     // W-05 singleflight：同曲目并发 miss 只解析一次；等锁期间别人可能已完成，
     // 拿到锁后必须双重检查缓存再继续。CoverFlightGuard 保证任意退出路径都清理。
     let flight = cover_flight_lock(&track_id);
     let _flight_guard = flight.lock().await;
     let _cleanup = CoverFlightGuard::new(&track_id);
     {
         let cache = cover_cache().lock().unwrap_or_else(|e| e.into_inner());
         if let Some(hit) = cache.get(&track_id) {
             return Ok(hit.clone());
         }
     }
 
     let cache_dir = cover_cache_dir(&state);
 
     // 2) 取曲目信息与专辑候选（尽快释放库锁，不跨 await 持锁）
     let (track_opt, album_id, album_tracks, online_enabled) = {
         let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
         let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
         let online_enabled = config.online.enabled
             && !config.online.provider.is_empty()
             && config.online.provider != "none";
         let track = library.get_track(&track_id);
         let (album_id, album_tracks) = if let Some(ref t) = track {
             if let Some(ref aid) = t.album_id {
                 (Some(aid.clone()), library.cover_candidates_of_album(aid, 30)?)
             } else {
                 (None, Vec::new())
             }
         } else {
             (None, Vec::new())
         };
         (track, album_id, album_tracks, online_enabled)
     };
 
     let Some(track) = track_opt else {
         cover_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(track_id, None);
         return Ok(None);
     };
 
     // 3) 专辑维度优先：复用/解析专辑封面，同专辑曲目共享同一份（不按曲目重复抽取）。
     //    返回**磁盘缓存文件路径**（前端经 convertFileSrc 以 asset 协议加载），
     //    因此同专辑各曲目在内存里也引用同一个 URL 字符串，不再各自持有 base64。
     if let Some(aid) = album_id {
         if let Ok(Some(path)) = load_group_cover_path(&state, &aid, album_tracks, online_enabled).await
         {
             cover_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(track_id, Some(path.clone()));
             return Ok(Some(path));
         }
     }

     // 4) 曲目级磁盘缓存（无专辑或专辑未命中时的回退，同样走 asset 协议）
     let tm = cover_thumb_max(&state);
     if let Some(path) = find_disk_cache_path(&cache_dir, &track_id, tm) {
         let p = path.to_string_lossy().to_string();
         cover_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(track_id, Some(p.clone()));
         return Ok(Some(p));
     }

     // 5) 回退：解析该曲目自身封面，缩略化后落盘（仅无专辑归属的单曲会走到此处），
     //    再以路径形式返回，保持 asset 协议统一。
     let result = cover::resolve_cover(&track, online_enabled).await;
     let url = match result {
         Some((mime, data)) => {
             let (mime, data) = cover::to_thumbnail(&data, mime, cover_thumb_max(&state));
             write_disk_cache(&cache_dir, &track_id, &mime, &data, cover_thumb_max(&state));
             find_disk_cache_path(&cache_dir, &track_id, cover_thumb_max(&state)).map(|p| p.to_string_lossy().to_string())
         }
         None => None,
     };

     cover_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(track_id, url.clone());
     Ok(url)
     }
 
 /// 全尺寸封面（用于放大查看等场景）：不做缩略化，优先专辑级缓存，缺失时解析原图。
 #[tauri::command]
 pub async fn library_cover_full(
     state: State<'_, AppState>,
     track_id: String,
 ) -> AppResult<Option<String>> {
     let (track_opt, online_enabled) = {
         let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
         let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
         let online_enabled = config.online.enabled
             && !config.online.provider.is_empty()
             && config.online.provider != "none";
         (library.get_track(&track_id), online_enabled)
     };
     let Some(track) = track_opt else {
         return Ok(None);
     };
     let result = cover::resolve_cover(&track, online_enabled).await;
     Ok(result.map(|(mime, data)| cover::to_data_url(mime, &data)))
 }

/// 封面磁盘缓存目录：%APPDATA%/com.tplayer/cover-cache-v3
///
/// v3：封面以「专辑 / 艺术家」维度为主并统一缩略化（见 cover::COVER_THUMB_MAX），
/// 不再为每个曲目单独抽取与存储，避免同专辑重复占用内存/磁盘；旧版本缓存目录隔离。
fn cover_cache_dir(state: &State<'_, AppState>) -> PathBuf {
    state
        .config_path
        .parent()
        .map(|dir| dir.join("cover-cache-v3"))
        .unwrap_or_else(|| PathBuf::from("cover-cache-v3"))
}

/// R-08：删除历史版本遗留的旧封面缓存目录 `cover-cache`（v1）与 `cover-cache-v2`。
///
/// v3 重构后只有 `cover-cache-v3` 会被读写，旧目录（历史实测合计约 1 GB）既不再
/// 被命中，也没有任何清理逻辑覆盖，只会一直占盘。启动时在后台线程调用一次：
/// 目录名精确匹配才删（绝不递归到数据根之外），幂等，失败只记日志不阻断启动。
pub(crate) fn cleanup_legacy_cover_caches(data_dir: &std::path::Path) {
    for name in ["cover-cache", "cover-cache-v2"] {
        let dir = data_dir.join(name);
        if !dir.is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => eprintln!("[cover] 已清理旧封面缓存 {}", dir.display()),
            Err(e) => eprintln!("[cover] 清理旧封面缓存 {} 失败: {e}", dir.display()),
        }
    }
}

/// 分组封面路径内存缓存（含负缓存）；分组封面走 asset 文件 URL，不占 base64 内存。
/// 超 GROUP_COVER_CACHE_MAX_ENTRIES 条目时按先进先出淘汰。
fn group_cover_cache() -> &'static Mutex<LruMap<String, Option<PathBuf>>> {
    static CACHE: OnceLock<Mutex<LruMap<String, Option<PathBuf>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LruMap::new(GROUP_COVER_CACHE_MAX_ENTRIES)))
}

/// 找到分组/单曲键对应的磁盘缓存文件路径（按扩展名探测）
fn find_disk_cache_path(
    cache_dir: &std::path::Path,
    cache_key: &str,
    thumb_max: u32,
) -> Option<PathBuf> {
    let stem = cache_stem(cache_key, thumb_max);
    CACHE_EXTS
        .iter()
        .map(|ext| cache_dir.join(format!("{}.{}", stem, ext)))
        .find(|path| path.is_file())
}

///
/// 分组（专辑/艺术家）封面加载，返回**磁盘缓存文件绝对路径**（前端经 convertFileSrc
/// 以 asset 协议加载，避免 base64 data URL 长驻 JS 内存）：
///   内存缓存（含负缓存）→ 分组磁盘缓存 → 成员曲目磁盘缓存（复制一份到分组键）
///   → 重新解析（候选已由 SQL 按内嵌封面优先、音轨号升序取前 30 首；
///     至多一次在线匹配）→ 落盘。
///
/// 负缓存仅存内存：下次启动自动重试（用户可能补了 folder.jpg 或开启在线）。
async fn load_group_cover_path(
    state: &State<'_, AppState>,
    group_key: &str,
    tracks: Vec<Track>,
    online_enabled: bool,
) -> AppResult<Option<String>> {
    // 1. 内存缓存
    {
        let cache = group_cover_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(group_key) {
            return Ok(hit.clone().map(|path| path.to_string_lossy().to_string()));
        }
    }

    // W-05 singleflight：同分组（专辑/艺术家）并发 miss 只解析一次——
    // 歌曲列表同专辑多曲目同时 miss 时，等第一个解析完，其余直接读缓存。
    let flight = cover_flight_lock(group_key);
    let _flight_guard = flight.lock().await;
    let _cleanup = CoverFlightGuard::new(group_key);
    {
        let cache = group_cover_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(group_key) {
            return Ok(hit.clone().map(|path| path.to_string_lossy().to_string()));
        }
    }

    let cache_dir = cover_cache_dir(state);
    let tm = cover_thumb_max(state);

    // 2. 分组磁盘缓存（上一次启动已落盘）
    if let Some(path) = find_disk_cache_path(&cache_dir, group_key, tm) {
        group_cover_cache()
            .lock()
            .unwrap()
            .insert(group_key.to_string(), Some(path.clone()));
        return Ok(Some(path.to_string_lossy().to_string()));
    }

    if tracks.is_empty() {
        group_cover_cache()
            .lock()
            .unwrap()
            .insert(group_key.to_string(), None);
        return Ok(None);
    }

    // 3. 成员曲目磁盘缓存：单曲播放/查看时已解析过（可能来自在线），复制镜像到分组键
    for track in tracks.iter().take(30) {
        if let Some(src) = find_disk_cache_path(&cache_dir, &track.id, tm) {
            if let Some(ext) = src.extension().and_then(|ext| ext.to_str()) {
                let dest = cache_dir.join(format!("{}.{}", cache_stem(group_key, tm), ext));
                if std::fs::copy(&src, &dest).is_ok() {
                    group_cover_cache()
                        .lock()
                        .unwrap()
                        .insert(group_key.to_string(), Some(dest.clone()));
                    return Ok(Some(dest.to_string_lossy().to_string()));
                }
            }
        }
    }

    // 4. 完整解析（逐曲目本地链 + 至多一次在线匹配）
    let resolved = cover::resolve_group_cover(&tracks, online_enabled).await;
    let path = match resolved {
        Some((mime, data)) => {
            // 落盘前缩略化（与单曲封面一致），覆盖专辑/艺术家聚合封面
            let (mime, data) = cover::to_thumbnail(&data, mime, cover_thumb_max(state));
            write_disk_cache(&cache_dir, group_key, &mime, &data, cover_thumb_max(state));
            let path = find_disk_cache_path(&cache_dir, group_key, cover_thumb_max(state));
            if path.is_none() {
                // 落盘后仍找不到文件：多为目录不可写或扩展名映射不一致，打印以便定位
                eprintln!(
                    "[cover] 分组封面落盘后未找到缓存文件（group={group_key}, mime={mime}, dir={}）",
                    cache_dir.display()
                );
            }
            path
        }
        None => None,
    };

    group_cover_cache()
        .lock()
        .unwrap()
        .insert(group_key.to_string(), path.clone());
    Ok(path.map(|path| path.to_string_lossy().to_string()))
}

/// 专辑封面（含 CUE 分轨专辑）：组内任一曲目有封面即共用。
/// 返回缓存文件绝对路径（前端 convertFileSrc 为 asset URL）；无封面返回 null。
#[tauri::command]
pub async fn library_album_cover(
    state: State<'_, AppState>,
    album_id: String,
) -> AppResult<Option<String>> {
    let (tracks, online_enabled) = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = config.online.enabled
            && !config.online.provider.is_empty()
            && config.online.provider != "none";
        (library.cover_candidates_of_album(&album_id, 30)?, enabled)
    };
    load_group_cover_path(&state, &album_id, tracks, online_enabled).await
}

/// 艺术家封面：候选曲目（任一阵位艺术家匹配）的专辑封面为代表
#[tauri::command]
pub async fn library_artist_cover(
    state: State<'_, AppState>,
    artist: String,
) -> AppResult<Option<String>> {
    let (tracks, online_enabled) = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = config.online.enabled
            && !config.online.provider.is_empty()
            && config.online.provider != "none";
        (library.cover_candidates_of_artist(&artist, 30)?, enabled)
    };
    load_group_cover_path(&state, &format!("artist:{artist}"), tracks, online_enabled).await
}

/// 聚合查询：一次返回专辑 / CUE 专辑 / SACD 专辑 / 艺术家 / 统计，
/// 前端 `refreshAggregates()` 改为调用此单一命令，避免 5 次独立 IPC
/// 在大曲库下重复执行相似去重 SQL，减少主线程与数据库压力。
#[tauri::command]
pub async fn library_aggregates(app: AppHandle) -> AppResult<crate::library::store::LibraryAggregates> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state.library.lock().unwrap_or_else(|e| e.into_inner()).aggregates()
    })
    .await
    .map_err(|e| AppError::Library(format!("查询聚合失败: {e}")))?
}

/// 首屏在曲库渲染后立即调用；目录监控 / SACD 校正可能长时间持有 `library` 锁。
/// 同步命令会在 WebView 主线程等锁并冻结窗口，必须走阻塞池。
#[tauri::command]
pub async fn library_favorite_ids(app: AppHandle) -> AppResult<Vec<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().inner().library.lock().unwrap_or_else(|e| e.into_inner()).favorite_ids()
    })
    .await
    .map_err(|e| AppError::Library(format!("读取收藏任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_set_favorite(
    app: AppHandle,
    track_id: String,
    favorite: bool,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .inner()
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_favorite(&track_id, favorite)
    })
    .await
    .map_err(|e| AppError::Library(format!("设置收藏任务执行失败: {e}")))?
}

/// 设置用户星级评分（0~5；传 None 清除）。仅写 DB，扫描重扫不会覆盖用户评分。
#[tauri::command]
pub async fn library_set_rating(
    app: AppHandle,
    track_id: String,
    rating: Option<u8>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .inner()
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_rating(&track_id, rating)
    })
    .await
    .map_err(|e| AppError::Library(format!("设置评分任务执行失败: {e}")))?
}

/// 批量收藏/取消收藏（多选场景一次 IPC 完成，避免 N 次串行调用冻结 UI）
#[tauri::command]
pub async fn library_set_favorites(
    app: AppHandle,
    track_ids: Vec<String>,
    favorite: bool,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .inner()
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_favorites(&track_ids, favorite)
    })
    .await
    .map_err(|e| AppError::Library(format!("批量设置收藏任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_recent(app: AppHandle) -> AppResult<Vec<RecentEntry>> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().inner().library.lock().unwrap_or_else(|e| e.into_inner()).recent()
    })
    .await
    .map_err(|e| AppError::Library(format!("读取最近播放任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_record_played(app: AppHandle, track_id: String) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<AppState>().inner();
        let mut library = library.library.lock().unwrap_or_else(|e| e.into_inner());
        // 自动记录，失败（如曲目刚被删除导致外键不匹配）不应打断播放流程
        let _ = library.record_played(&track_id);
    })
    .await
    .map_err(|e| AppError::Library(format!("记录播放任务执行失败: {e}")))?;
    Ok(())
}

#[tauri::command]
pub async fn library_remove_tracks(app: AppHandle, ids: Vec<String>) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.remove_tracks(&ids)
    })
    .await
    .map_err(|e| AppError::Library(format!("移除曲目任务执行失败: {e}")))?
}

/// 把目录加入曲库白名单
#[tauri::command]
pub async fn library_add_dir(app: AppHandle, path: String) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        // 必须校验：空串 / 根盘进入白名单会让 compat_fs 的前缀比较退化成全盘放行。
        let normalized = security::validate_library_path(&path)?;
        let key = security::normalize_library_root(&normalized);
        let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        if config
            .library_dirs
            .iter()
            .any(|p| security::normalize_library_root(p) == key)
        {
            return Ok(());
        }
        let mut next = config.clone();
        next.library_dirs.push(normalized);
        // 先落盘再改内存，避免保存失败后内存与磁盘不一致
        next.save(&state.config_path)?;
        *config = next;
        Ok(())
    })
    .await
    .map_err(|e| AppError::Library(format!("添加曲库目录任务执行失败: {e}")))?
}

/// 从曲库白名单移除目录
#[tauri::command]
pub async fn library_remove_dir(app: AppHandle, path: String) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        // 只允许移除已登记的目录：前端传空串 / 根盘 / 库外路径曾经能级联清空
        // 整库曲目、收藏、最近播放与歌单引用，且不可撤销。
        let normalized = security::validate_library_path(&path)?;
        let key = security::normalize_library_root(&normalized);
        let registered = {
            let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            config
                .library_dirs
                .iter()
                .find(|p| security::normalize_library_root(p) == key)
                .cloned()
        };
        let Some(registered) = registered else {
            return Err(AppError::PathNotAllowed(
                "LIBRARY_ROOT_NOT_REGISTERED".into(),
            ));
        };

        // 先落盘配置再删库：配置保存失败时白名单不会被留成指向已清空目录的脏状态。
        {
            let mut config = state.config.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = config.clone();
            next.library_dirs
                .retain(|p| security::normalize_library_root(p) != key);
            next.save(&state.config_path)?;
            *config = next;
        }
        {
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.remove_tracks_under_dir(&registered)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Library(format!("移除曲库目录任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_list_playlists(app: AppHandle) -> AppResult<Vec<Playlist>> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().inner().library.lock().unwrap_or_else(|e| e.into_inner()).playlists()
    })
    .await
    .map_err(|e| AppError::Library(format!("读取歌单任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_create_playlist(app: AppHandle, name: String) -> AppResult<Playlist> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state.library.lock().unwrap_or_else(|e| e.into_inner()).create_playlist(name)
    })
    .await
    .map_err(|e| AppError::Library(format!("创建歌单任务执行失败: {e}")))?
}

/// 创建智能歌单：规则 JSON 由前端构建，曲目由前端求值后 setPlaylistTracks 落库
#[tauri::command]
pub async fn library_create_smart_playlist(
    app: AppHandle,
    name: String,
    rule_json: String,
) -> AppResult<Playlist> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .create_smart_playlist(name, rule_json)
    })
    .await
    .map_err(|e| AppError::Library(format!("创建智能歌单任务执行失败: {e}")))?
}

/// 更新歌单规则（rule_json=None 退回普通歌单）
#[tauri::command]
pub async fn library_set_playlist_rule(
    app: AppHandle,
    id: String,
    rule_json: Option<String>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_playlist_rule(&id, rule_json)
    })
    .await
    .map_err(|e| AppError::Library(format!("更新歌单规则任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_rename_playlist(
    app: AppHandle,
    id: String,
    name: String,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state.library.lock().unwrap_or_else(|e| e.into_inner()).rename_playlist(&id, name)
    })
    .await
    .map_err(|e| AppError::Library(format!("重命名歌单任务执行失败: {e}")))?
}

/// 删除歌单
#[tauri::command]
pub async fn library_delete_playlist(app: AppHandle, id: String) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state.library.lock().unwrap_or_else(|e| e.into_inner()).delete_playlist(&id)
    })
    .await
    .map_err(|e| AppError::Library(format!("删除歌单任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_set_playlist_tracks(
    app: AppHandle,
    id: String,
    track_ids: Vec<String>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_playlist_tracks(&id, track_ids)
    })
    .await
    .map_err(|e| AppError::Library(format!("保存歌单曲目任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_add_tracks_to_playlist(
    app: AppHandle,
    id: String,
    track_ids: Vec<String>,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.add_tracks_to_playlist(&id, track_ids)
    })
    .await
    .map_err(|e| AppError::Library(format!("添加歌单曲目任务执行失败: {e}")))?
}

#[tauri::command]
pub async fn library_remove_track_from_playlist(
    app: AppHandle,
    id: String,
    track_id: String,
) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>().inner();
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.remove_track_from_playlist(&id, &track_id)
    })
    .await
    .map_err(|e| AppError::Library(format!("移除歌单曲目任务执行失败: {e}")))?
}

/// 拖拽导入：将给定路径（文件或目录）中的音频文件直接解析入库，
/// 绕过白名单目录扫描（等价于用户显式把文件"放入"曲库）。
///
/// 安全约定：路径虽来自 Tauri 拖放事件，但 webview 内任何脚本都能调用本命令，
/// 因此仍逐项拒绝 `..`、相对路径与文件系统根，并限制批量数量，避免把整个盘
/// 递归扫进曲库（入库后的路径又会被 compat 层放行读取）。
/// 返回成功入库的曲目 ID 列表；无可识别音频时返回空列表。
#[tauri::command]
pub async fn library_import_files(app: AppHandle, paths: Vec<String>) -> AppResult<Vec<String>> {
    // 整条链（路径校验 + 递归发现 + 逐文件元数据探测 + 写库 + 全表克隆 +
    // 播放器刷新 + 缓存清理）都是重活，全部放阻塞线程池，绝不占 WebView 主线程。
    tauri::async_runtime::spawn_blocking(move || {
        const MAX_IMPORT_PATHS: usize = 256;
        if paths.len() > MAX_IMPORT_PATHS {
            return Err(AppError::PathNotAllowed("TOO_MANY_IMPORT_PATHS".into()));
        }
        let mut path_bufs: Vec<PathBuf> = Vec::with_capacity(paths.len());
        for raw in &paths {
            let normalized = security::validate_library_path(raw)?;
            path_bufs.push(PathBuf::from(normalized));
        }
        let upserts = collect_import_tracks(&path_bufs);
        if upserts.is_empty() {
            return Ok(Vec::new());
        }

        let state = app.state::<AppState>().inner();
        // 写入曲库并刷新播放器曲目缓存（与 library_scan 同构）
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.apply_scan(&upserts, &[])?;
        let tracks = library.tracks()?;
        drop(library);
        state
            .player
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_tracks(tracks);

        // 新导入曲目可能带来新封面，失效内存封面缓存（磁盘缓存保留）
        cover_cache().lock().unwrap_or_else(|e| e.into_inner()).clear();

        // 实验室·元数据增强：导入期入队的拆分候选 → 后台在线校验
        verify::drain_and_spawn(&app);

        Ok(upserts.into_iter().map(|t| t.id).collect())
    })
    .await
    .map_err(|e| AppError::Library(format!("导入曲目任务执行失败: {e}")))?
}

/// 元数据增强·批量在线校验状态（实验室页展示后台任务是否在跑）
#[tauri::command]
pub fn library_meta_verify_status() -> AppResult<serde_json::Value> {
    Ok(serde_json::json!({ "running": verify::is_running() }))
}

/// 元数据增强·单曲重试：只重新识别 `track_id` 指定的这一首曲目
/// （重新解析文件名 + 联网查找），不影响其他曲目；结果追加进重试日志。
#[tauri::command]
pub async fn library_meta_verify_retry_track(
    app: AppHandle,
    track_id: String,
) -> AppResult<verify::RetryRecord> {
    verify::retry_track(&app, &track_id)
        .await
        .map_err(AppError::Library)
}

/// 元数据增强·重试操作日志（完整历史，前端据此展示「已重试」标记与排查）
#[tauri::command]
pub fn library_meta_verify_log(app: AppHandle) -> AppResult<Vec<verify::RetryRecord>> {
    Ok(verify::retry_log(&app))
}

// ---------------- 曲目详情（track_info） ----------------

/// 曲目详情返回模型：面向前端 TrackInfoPanel 的全量元数据聚合。
/// 所有字段均 Option 化，lofty 读不到、文件缺失、解码失败一律降级为 None，
/// 严禁因单个字段缺失让整个接口报错导致前端崩溃。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TrackInfo {
    // ---- 基础信息 ----
    pub title: String,
    #[serde(rename = "artists")]
    pub artists: Vec<String>,
    pub album: String,
    #[serde(rename = "trackNumber")]
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    /// 用户星级评分（0~5）
    pub rating: Option<u8>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    #[serde(rename = "discNumber")]
    pub disc_number: Option<u32>,
    /// 时长（秒），时长探测失败时为 0
    pub duration: f64,

    // ---- 技术信息 ----
    /// 音频格式（小写扩展名）
    pub format: String,
    /// 比特率（bps）
    pub bitrate: Option<u32>,
    /// 采样率（Hz）
    #[serde(rename = "sampleRate")]
    pub sample_rate: Option<u32>,
    /// 位深（bit）
    #[serde(rename = "bitDepth")]
    pub bit_depth: Option<u8>,
    /// 声道数
    pub channels: Option<u8>,

    // ---- 存储信息 ----
    #[serde(rename = "filePath")]
    pub file_path: String,
    #[serde(rename = "fileSize")]
    pub file_size: u64,
    #[serde(rename = "modifiedAt")]
    pub modified_at: i64,
    #[serde(rename = "addedAt")]
    pub added_at: i64,

    // ---- 封面（data URL，与 library_cover 同链路；无封面为 None）----
    pub cover: Option<String>,

    // ---- 内嵌歌词（纯文本；无歌词为 None）----
    #[serde(rename = "embeddedLyrics")]
    pub embedded_lyrics: Option<String>,

    // ---- ReplayGain ----
    #[serde(rename = "replaygainDb")]
    pub replaygain_db: Option<f32>,
    #[serde(rename = "replaygainPeak")]
    pub replaygain_peak: Option<f32>,
}

/// 读音频内嵌歌词（lofty Lyrics 标签）；失败或空文本一律返回 None
fn read_embedded_lyrics(path: &std::path::Path) -> Option<String> {
    use lofty::file::TaggedFileExt;
    use lofty::tag::ItemKey;
    let tagged = lofty::read_from_path(path).ok()?;
    let mut tags: Vec<&lofty::tag::Tag> = Vec::new();
    if let Some(primary) = tagged.primary_tag() {
        tags.push(primary);
    }
    tags.extend(tagged.tags().iter());
    for tag in tags {
        if let Some(text) = tag.get_string(&ItemKey::Lyrics) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// 读取曲目元数据：先读曲库缓存（快），再用 lofty + ffprobe 补齐 bit_depth/channels 等技术字段。
/// 若文本元数据仍为未知占位，会重读文件头补全，并把补全后的曲目一并返回（供调用方写库）。
fn enrich_track(track: &Track) -> (TrackInfo, Option<Track>) {
    use lofty::file::AudioFile;
    // 媒体信息提取：库内文本仍为未知占位时，按与扫描相同的规则重读文件头
    // （标签 → 附属文件 → 文件名拆分），保证信息面板与播放侧展示一致。
    let refreshed = scan::refresh_metadata_from_header(track);
    let text = refreshed.as_ref().unwrap_or(track);
    // Linux：还原非 UTF-8 文件名的容错编码路径（NTFS 场景；合法路径零成本直连）
    #[cfg(target_os = "linux")]
    let pb = crate::library::scan_linux::resolve_path_str(&track.file_path);
    #[cfg(target_os = "linux")]
    let path = pb.as_path();
    #[cfg(not(target_os = "linux"))]
    let path = std::path::Path::new(&track.file_path);
    let mut bit_depth = None;
    let mut channels = None;
    let mut duration = text.duration;

    // 尝试 lofty 解析完整属性（bit_depth/channels 在 Track 模型中未持久化，每次实时解析）
    if let Ok(file) = lofty::read_from_path(path) {
        let props = file.properties();
        bit_depth = props.bit_depth();
        channels = props.channels();
        // lofty 读取的 duration 更精确时以它为准
        let lofty_dur = props.duration().as_secs_f64();
        if lofty_dur > 0.0 && (duration <= 0.0 || (lofty_dur - duration).abs() > 0.5) {
            duration = lofty_dur;
        }
    }

    // 内嵌歌词
    let embedded_lyrics = read_embedded_lyrics(path);

    let info = TrackInfo {
        title: text.title.clone(),
        artists: text.artists.clone(),
        album: text.album.clone(),
        track_number: text.track_number,
        year: text.year,
        rating: track.rating,
        genre: track.genre.clone(),
        composer: track.composer.clone(),
        disc_number: track.disc_number,
        duration,
        format: text.format.clone(),
        bitrate: text.bitrate,
        sample_rate: text.sample_rate,
        bit_depth,
        channels,
        file_path: track.file_path.clone(),
        file_size: track.file_size,
        modified_at: track.modified_at,
        added_at: track.added_at,
        cover: None, // 单独通过 library_cover 异步解析（含内存/磁盘两级缓存 + 在线回退）
        embedded_lyrics,
        replaygain_db: text.replaygain_db,
        replaygain_peak: text.replaygain_peak,
    };
    (info, refreshed)
}

/// 返回指定曲目的完整元数据（含技术参数、内嵌歌词、封面 data URL）。
/// 任何字段缺失或解析失败一律降级为 None / 默认值，不向上抛错。
#[tauri::command]
pub async fn library_track_info(
    state: State<'_, AppState>,
    track_id: String,
) -> AppResult<Option<TrackInfo>> {
    // 1. 查曲库缓存（路径 / 基础字段）
    let track = match state.library.lock().unwrap_or_else(|e| e.into_inner()).get_track(&track_id) {
        Some(t) => t,
        None => return Ok(None),
    };

    // 2. 技术参数 + 内嵌歌词（同步解析，lofty 读取极快）；
    //    文本元数据未知时会顺带重读文件头，结果写回曲库并通知前端增量更新。
    let (mut info, refreshed) = enrich_track(&track);
    if let Some(refreshed) = refreshed {
        {
            let Ok(mut library) = state.library.lock() else {
                return Ok(Some(info));
            };
            let _ = library.apply_scan(std::slice::from_ref(&refreshed), &[]);
            drop(library);
            state
                .player
                .lock()
                .unwrap()
                .apply_track_changes(std::slice::from_ref(&refreshed), &[]);
        }
        let _ = state.app.emit(
            "library://tracks-resolved",
            serde_json::json!({ "tracks": [refreshed], "removedIds": Vec::<String>::new() }),
        );
    }

    // 3. 封面：复用 library_cover 的完整解析链（含缓存 + 在线匹配）
    if let Ok(Some(url)) = library_cover(state.clone(), track_id.clone()).await {
        info.cover = Some(url);
    }

    Ok(Some(info))
}

// ---- M3U / PLS 歌单导入导出 ----------------------------------------------
// 用户通过 dialog 主动选择 playlist 文件，这里只做「绝对路径 + 存在 + 是文件 +
// 扩展名白名单 + 大小上限」的基础校验，不走 library_dirs 白名单（playlist 文件
// 常在下载/桌面目录，与曲库根无关）。路径来自 webview 故仍须拒绝相对路径与非文件。

fn playlist_read_path(raw: &str) -> AppResult<PathBuf> {
    let p = PathBuf::from(raw);
    if !p.is_absolute() {
        return Err(AppError::PathNotAllowed("PLAYLIST_PATH_NOT_ABSOLUTE".into()));
    }
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "m3u" | "m3u8" | "pls") {
        return Err(AppError::PathNotAllowed("PLAYLIST_EXT_NOT_ALLOWED".into()));
    }
    let meta = std::fs::metadata(&p)
        .map_err(|e| AppError::Library(format!("无法读取歌单文件: {e}")))?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return Err(AppError::PathNotAllowed("PLAYLIST_FILE_INVALID".into()));
    }
    Ok(p)
}

/// 把歌单里的单个路径行解析为本地路径：支持 file:// URI 与相对 M3U 目录的路径
fn playlist_resolve_entry(entry: &str, base_dir: &Path) -> Option<PathBuf> {
    let entry = entry.trim();
    if entry.is_empty() || entry.starts_with('#') {
        return None;
    }
    let path = if let Some(rest) = entry.strip_prefix("file://") {
        // file:///D:/x 或 file://localhost/D:/x ——取主机之后的路径部分
        let decoded = percent_decode(rest.trim_start_matches("localhost/"));
        PathBuf::from(decoded)
    } else {
        PathBuf::from(percent_decode(entry))
    };
    Some(if path.is_absolute() { path } else { base_dir.join(path) })
}

/// 最小 percent 解码（%XX → 字节），M3U 里常见的 %20/%E4%... 用得上
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 读取 M3U/PLS 文件，返回其中已入库曲目的 id（保序、去重）。
/// 未入库的路径会被跳过；前端据此新建歌单并 setTracks。
#[tauri::command]
pub async fn library_import_playlist(app: AppHandle, path: String) -> AppResult<Vec<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let file = playlist_read_path(&path)?;
        let base_dir = file.parent().unwrap_or(Path::new("/"));
        let bytes = std::fs::read(&file)
            .map_err(|e| AppError::Library(format!("读取歌单失败: {e}")))?;
        // 与 cue/lyrics 一致：UTF-8 优先，GBK 回退
        let text = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            String::from_utf8_lossy(&bytes[3..]).into_owned()
        } else {
            match encoding_rs::UTF_8.decode(&bytes).0 {
                cow if !cow.contains('\u{fffd}') => cow.into_owned(),
                _ => encoding_rs::GB18030.decode(&bytes).0.into_owned(),
            }
        };

        let is_pls = file.extension().and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pls")).unwrap_or(false);
        let entries: Vec<String> = if is_pls {
            // PLS: [playlist] 段里 File1=, File2= ... 按编号排序
            let mut numbered: Vec<(u64, String)> = text.lines().filter_map(|line| {
                let line = line.trim();
                let (key, value) = line.split_once('=')?;
                let idx = key.trim().strip_prefix("File")?;
                let n = idx.parse::<u64>().ok()?;
                Some((n, value.trim().to_string()))
            }).collect();
            numbered.sort_by_key(|(n, _)| *n);
            numbered.into_iter().map(|(_, v)| v).collect()
        } else {
            // M3U: 跳过 # 注释与扩展头，其余为路径行
            text.lines().map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect()
        };

        let library = state.library.lock()
            .map_err(|e| AppError::Library(format!("曲库锁不可用: {e}")))?;
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for entry in entries {
            let Some(path) = playlist_resolve_entry(&entry, base_dir) else { continue };
            let key = path.to_string_lossy().to_string();
            if let Some(id) = library.track_id_by_file_path(&key) {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }).await.map_err(|e| AppError::Library(format!("导入任务失败: {e}")))?
}



/// 把歌单导出为 M3U / PLS 文本写入用户指定路径，返回写出的曲目数。
#[tauri::command]
pub async fn library_export_playlist(
    app: AppHandle,
    playlist_id: String,
    path: String,
) -> AppResult<usize> {
    let p = PathBuf::from(&path);
    if !p.is_absolute() {
        return Err(AppError::PathNotAllowed("PLAYLIST_PATH_NOT_ABSOLUTE".into()));
    }
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "m3u" | "m3u8" | "pls") {
        return Err(AppError::PathNotAllowed("PLAYLIST_EXT_NOT_ALLOWED".into()));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let playlist = {
            let lib = state.library.lock()
                .map_err(|e| AppError::Library(format!("曲库锁不可用: {e}")))?;
            lib.playlists()?.into_iter().find(|pl| pl.id == playlist_id)
                .ok_or_else(|| AppError::Library("歌单不存在".into()))?
        };
        let paths = {
            let lib = state.library.lock()
                .map_err(|e| AppError::Library(format!("曲库锁不可用: {e}")))?;
            lib.file_paths_by_track_ids(&playlist.track_ids)
        };
        let ordered: Vec<(String, String)> = playlist.track_ids.iter()
            .filter_map(|id| paths.get(id).map(|fp| (id.clone(), fp.clone())))
            .collect();

        let text = if ext == "pls" {
            let mut s = String::from("[playlist]\n");
            for (i, (_, fp)) in ordered.iter().enumerate() {
                s.push_str(&format!("File{}={}\n", i + 1, fp));
            }
            s.push_str(&format!("NumberOfEntries={}\nVersion=2\n", ordered.len()));
            s
        } else {
            let mut s = String::from("#EXTM3U\n");
            for (_, fp) in &ordered {
                s.push_str(&format!("{}\n", fp));
            }
            s
        };
        std::fs::write(&p, text.as_bytes())
            .map_err(|e| AppError::Library(format!("写入歌单失败: {e}")))?;
        Ok(ordered.len())
    }).await.map_err(|e| AppError::Library(format!("导出任务失败: {e}")))?
}

// ---------------------------------------------------------------------------
// 响度分析（LUFS / LRA·DR / 峰值）
// ---------------------------------------------------------------------------

/// 曲目响度分析结果。`lra` 即播放器常说的 DR（响度范围，单位 LU）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessDto {
    /// 综合响度（Integrated LUFS）
    pub lufs: f32,
    /// 响度范围 LRA（动态范围，LU）
    pub lra: f32,
    /// 采样峰值（dBFS），无法解析时为 null
    pub peak_db: Option<f32>,
}

/// 读取已缓存的响度分析结果；未分析过返回 null（不会触发测量）。
#[tauri::command]
pub fn library_get_loudness(app: AppHandle, track_id: String) -> Option<LoudnessDto> {
    let state = app.state::<AppState>();
    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    library
        .get_loudness(&track_id)
        .map(|(lufs, lra, peak_db)| LoudnessDto {
            lufs,
            lra,
            peak_db,
        })
}

/// 测量并缓存曲目响度（进程内 EBU R128，不派生外部进程）。
///
/// 前端在打开信号链 / 曲目详情且无缓存时触发；重复调用会覆盖旧结果。
#[tauri::command]
pub async fn library_analyze_loudness(
    app: AppHandle,
    track_id: String,
) -> AppResult<Option<LoudnessDto>> {
    let path = {
        let state = app.state::<AppState>();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.get_track(&track_id).map(|t| t.file_path)
    };
    let Some(path) = path else {
        return Ok(None);
    };

    // 解码整曲是 CPU 密集任务，必须离开主线程
    let detail = tauri::async_runtime::spawn_blocking(move || {
        crate::replaygain::analyze_loudness_detail(&path)
    })
    .await
    .map_err(|e| AppError::Library(format!("响度分析任务执行失败: {e}")))?;

    let Some(detail) = detail else {
        return Ok(None);
    };

    let replaygain_suggestion = {
        let state = app.state::<AppState>();
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.set_loudness(&track_id, detail.lufs, detail.lra, detail.peak_db)?;
        // 同时写回播放增益：否则结果只落在响度表里，播放侧读不到仍按兜底值走
        let suggestion = crate::replaygain::suggestion_from_detail(&detail);
        if let Some((gain_db, peak)) = suggestion {
            library.update_replaygain(&track_id, Some(gain_db), Some(peak))?;
        }
        crate::player::handle::refresh_loudness_fallback(&library);
        suggestion
    }; // library 锁在此释放，避免持 library 再拿 player 形成 AB-BA 死锁
    // player 更新放到 library 锁释放之后；拿不到 player 时放弃本次内存同步（下次读取会从库里拿最新值）
    if let Some((gain_db, peak)) = replaygain_suggestion {
        let state = app.state::<AppState>().inner();
        if let Ok(mut player) = state.player.lock() {
            player.update_track_replaygain(&track_id, gain_db, peak);
        }
    }

    Ok(Some(LoudnessDto {
        lufs: detail.lufs,
        lra: detail.lra,
        peak_db: detail.peak_db,
    }))
}

/// 曲库响度分析覆盖率：`analyzed` 已分析曲目数 / `total` 可分析曲目总数。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessCoverageDto {
    /// 已具备响度数据（内嵌标签或后台分析写回）的曲目数
    pub analyzed: i64,
    /// 可分析曲目总数（不含 CUE / SACD 虚拟轨与 ISO 占位）
    pub total: i64,
}

/// 读取曲库响度分析覆盖率（设置页「音量归一化」卡片展示）。
#[tauri::command]
pub fn library_loudness_coverage(app: AppHandle) -> LoudnessCoverageDto {
    let state = app.state::<AppState>();
    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    let (analyzed, total) = library.replaygain_coverage();
    LoudnessCoverageDto { analyzed, total }
}

/// 批量响度分析的候选来源模式。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoudnessBatchMode {
    /// 只处理「缺失响度数据」的曲目（已有内嵌标签或分析结果即跳过）
    Missing,
    /// 强制重新分析全部普通轨：覆盖内嵌 ReplayGain 标签值，库内增益统一来自自算
    Reanalyze,
}

impl LoudnessBatchMode {
    /// 单批默认上限：重分析要逐首覆盖已有数据，批次更小以便更早让出 CPU
    fn default_limit(self) -> usize {
        match self {
            Self::Missing => 500,
            Self::Reanalyze => 300,
        }
    }

    /// 进度事件里的模式标记，前端据此区分两种入口的进度文案
    fn event_value(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Reanalyze => "reanalyze",
        }
    }
}

/// 批量响度分析的共用实现：`Missing` 与 `Reanalyze` 只在候选集合上不同。
///
/// 行为约定（两个入口一致）：
/// - **后台串行**：逐首分析，不一次性 fan-out；每首都需要先拿到
///   `player::handle::acquire_loudness_slot()`（与播放期后台分析共享同一
///   `RG_SEM` 并发上限，合计不超过 4 个解码任务），不会把车机 CPU 打满。
/// - 只处理**普通轨**（排除 CUE / SACD 虚拟轨与 ISO 占位），单批上限
///   `limit`（`Missing` 默认 500 / `Reanalyze` 默认 300），返回本次**成功分析
///   并写回**的数量；前端据返回值 + 覆盖率提示，用户可再次点击继续消化剩余曲目。
/// - 每首分析完成后写回 `track_loudness` 与 `tracks.replaygain_db/peak`，
///   并刷新兜底增益中位数——分析过的曲目**下次播放**即用真实增益。
/// - 进度经 `library://loudness-analysis-progress` 上报（含 `mode`，前端显示 x/y）。
/// - 扫描完成后**不**自动全量分析：避免扫描 + 全库解码叠加造成车机 CPU 峰值。
async fn run_loudness_batch(
    app: AppHandle,
    mode: LoudnessBatchMode,
    limit: Option<usize>,
) -> AppResult<usize> {
    let batch = limit.unwrap_or(mode.default_limit()).clamp(1, 5000);
    let pending: Vec<(String, String)> = {
        let state = app.state::<AppState>();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        match mode {
            LoudnessBatchMode::Missing => library.tracks_missing_replaygain(batch),
            // 强制重分析：不看现有增益，覆盖内嵌标签值 → 库内增益统一来自自算
            LoudnessBatchMode::Reanalyze => library.tracks_reanalyze_candidates(batch),
        }
    };
    let total = pending.len();
    if total == 0 {
        return Ok(0);
    }

    let mut analyzed = 0usize;
    for (index, (track_id, path)) in pending.into_iter().enumerate() {
        // 扫描进行中时让出：全库解码与扫描同时跑会明显卡顿
        let should_stop = {
            let state = app.state::<AppState>();
            state.scan_cancel.load(std::sync::atomic::Ordering::Relaxed)
        };
        if should_stop {
            break;
        }

        let task_path = path.clone();
        let detail = tauri::async_runtime::spawn_blocking(move || {
            // 槽位在阻塞线程内获取：占满并发时在这里排队，而不是卡住异步线程
            let _slot = crate::player::handle::acquire_loudness_slot();
            crate::replaygain::analyze_loudness_detail(&task_path)
        })
        .await
        .ok()
        .flatten();

        let Some(detail) = detail else {
            // 单曲失败（坏文件 / 解码不支持）只跳过，不中断整批
            continue;
        };

        {
            let state = app.state::<AppState>();
            let gain = crate::replaygain::suggestion_from_detail(&detail);
            let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
            library.set_loudness(&track_id, detail.lufs, detail.lra, detail.peak_db)?;
            if let Some((gain_db, peak)) = gain {
                library.update_replaygain(&track_id, Some(gain_db), Some(peak))?;
            }
            drop(library);
            if let Some((gain_db, peak)) = gain {
                if let Ok(mut player) = state.player.lock() {
                    player.update_track_replaygain(&track_id, gain_db, peak);
                }
            }
        }
        analyzed += 1;

        let _ = app.emit(
            "library://loudness-analysis-progress",
            serde_json::json!({
                "done": index + 1,
                "total": total,
                "analyzed": analyzed,
                "mode": mode.event_value(),
            }),
        );
    }

    {
        let state = app.state::<AppState>();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        crate::player::handle::refresh_loudness_fallback(&library);
    }

    Ok(analyzed)
}

/// 一键分析「曲库中缺失响度数据」的曲目（车机音量忽大忽小的根治入口）。
///
/// 只消化**还没有任何响度数据**的曲目；已有内嵌 ReplayGain 标签的曲目会被跳过，
/// 需要覆盖标签值时用 [`library_analyze_loudness_reanalyze`]。
#[tauri::command]
pub async fn library_analyze_loudness_missing(
    app: AppHandle,
    limit: Option<usize>,
) -> AppResult<usize> {
    run_loudness_batch(app, LoudnessBatchMode::Missing, limit).await
}

/// 强制重新分析全部普通轨的响度（覆盖已有内嵌 ReplayGain 标签值）。
///
/// 背景：`tracks_missing_replaygain` 只挑「无数据」曲目，扫描时从文件标签写入的
/// ReplayGain 值永远不会被自算 EBU R128 值覆盖；标签值来自第三方工具、参考响度
/// 各异，与自算值混源会让车机音量忽大忽小。本命令按「未分析优先 + 分析时间由旧到新」
/// 的顺序逐批覆盖，最终库内增益统一来自自算分析。
///
/// 与缺失分析的并发/节流约定完全一致（串行、共享 `RG_SEM`、扫描中让出、进度事件
/// 带 `mode: "reanalyze"`），车机 CPU 不会被全库解码打满。
#[tauri::command]
pub async fn library_analyze_loudness_reanalyze(
    app: AppHandle,
    limit: Option<usize>,
) -> AppResult<usize> {
    run_loudness_batch(app, LoudnessBatchMode::Reanalyze, limit).await
}

// 解析 / 补解析的行为约束测试（拆到独立文件，避免主文件过长）
#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;

//! SQLite 连接与 schema（曲库持久化底座）
//!
//! 设计要点：
//! - WAL 日志：读写并发更好、写入是小事务（收藏/播放记录不再全量序列化 JSON）；
//! - 曲目艺术家拆到 track_artists 关联表，艺术家聚合走 JOIN（JSON 列仅为快速还原模型）；
//! - meta 表保存 schema 版本与 last_scan_at 等标量；
//! - 所有 Connection 方法只需要 &self，LibraryStore 由外层 Mutex 串行化即可。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags};

use crate::error::{AppError, AppResult};

/// 当前 schema 版本（变更表结构时递增并写迁移分支）
pub const SCHEMA_VERSION: u32 = 8;

/// 「好状态」备份文件：`library.db` → `library.db.bak`
fn backup_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("db.bak")
}

/// 运行标记文件：`library.db` → `library.db.run`。
/// 启动时写入、干净退出时删除；下次启动若仍存在，说明上次是崩溃 / 强杀 /
/// 卡死未走正常退出流程，此时回退到最后一次好状态。
fn run_marker_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("db.run")
}

/// 备份节流：避免每次扫描都做一次全库快照
fn last_backup_slot() -> &'static Mutex<Option<Instant>> {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

/// 打开（必要时创建）曲库数据库并完成 PRAGMA / 建表。
///
/// 崩溃回退：打开前先检查上一次是否干净退出——
///  - 运行标记仍在（上次崩溃 / 强杀 / 卡死），或
///  - 库文件已损坏（`PRAGMA quick_check` 非 ok）
/// 满足任一条件且存在 `.bak` 快照时，先把库还原成最后一次好状态再打开，
/// 即「下次加载退回到最后一次正常状态」。无快照时保持原样尽力打开。
pub fn open(db_path: &Path) -> AppResult<Connection> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Library(format!("创建数据目录失败: {}", e)))?;
    }

    recover_from_backup_if_needed(db_path);

    let conn = Connection::open(db_path)
        .map_err(|e| AppError::Library(format!("打开曲库数据库失败: {}", e)))?;

    // 忙等待最多 5s（WAL 下写锁偶发竞争）
    conn.pragma_update(None, "busy_timeout", 5000)
        .map_err(|e| AppError::Library(format!("设置 busy_timeout 失败: {}", e)))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| AppError::Library(format!("启用 WAL 失败: {}", e)))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| AppError::Library(format!("启用外键失败: {}", e)))?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(|e| AppError::Library(format!("设置 synchronous 失败: {}", e)))?;

    init_schema(&conn)?;
    migrate(&conn)?;
    migrate_data(&conn)?;
    // 一次性补齐历史曲目的专辑聚合字段（album_id / track_artists），
    // 与 schema_version 无关：旧库即便已是当前版本号，只要缺这些字段，
    // 「专辑 / 艺术家 / 分轨专辑」列表就会为空。仅执行一次。
    if get_meta(&conn, "aggregates_backfilled").is_none() {
        backfill_aggregates(&conn)?;
        set_meta(&conn, "aggregates_backfilled", "1")?;
    }
    // v8 全文索引回填：触发器只覆盖建表后的写入，历史曲目需一次性灌入。
    // 用 meta 标记保证只做一次；contentless 表不支持INSERT OR REPLACE的幂等，
    // 先清空再整表灌入。
    if get_meta(&conn, "fts5_backfilled").is_none() {
        backfill_fts(&conn)?;
        set_meta(&conn, "fts5_backfilled", "1")?;
    }

    // 本次运行标记（干净退出时由 mark_clean 清除）
    let _ = std::fs::write(run_marker_path(db_path), b"running");
    Ok(conn)
}

/// 干净退出：清除运行标记，下次启动不做回退。
pub fn mark_clean(db_path: &Path) {
    let _ = std::fs::remove_file(run_marker_path(db_path));
}

/// 把当前库写成「好状态」快照（`VACUUM INTO` 生成一致且紧凑的副本）。
///
/// 节流：5 分钟内不重复备份；调用方在扫描成功提交后调用。
/// 先写临时文件再原子改名，避免强杀时留下半个快照。
pub fn commit_good(conn: &Connection, db_path: &Path) {
    {
        let mut last = last_backup_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = *last {
            if t.elapsed() < Duration::from_secs(300) {
                return;
            }
        }
        *last = Some(Instant::now());
    }
    write_backup(conn, db_path);
}

/// 独立连接做后台快照，调用方无需持有 LibraryStore 锁。
/// 心跳路径每 5 分钟触发一次，原实现持库锁跑 `VACUUM INTO`，大库时可冻结 UI 数百毫秒。
pub fn commit_good_detached(db_path: &Path) {
    let db_path = db_path.to_path_buf();
    std::thread::spawn(move || {
        if let Ok(conn) = rusqlite::Connection::open(&db_path) {
            commit_good(&conn, &db_path);
        }
    });
}

/// 立即写一次「好状态」快照（无节流；测试与需要强制刷新的场景使用）。
pub(crate) fn write_backup(conn: &Connection, db_path: &Path) {
    let bak = backup_path(db_path);
    let tmp = db_path.with_extension("db.bak.tmp");
    let _ = std::fs::remove_file(&tmp);
    let ok = conn
        .execute("VACUUM INTO ?1", [tmp.to_string_lossy().to_string()])
        .is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, &bak).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// 需要回退时从 `.bak` 还原（删除 db 与其 WAL/SHM 后原子替换）。
fn recover_from_backup_if_needed(db_path: &Path) {
    if !db_path.exists() {
        return;
    }
    let bak = backup_path(db_path);
    if !bak.exists() {
        // 没有好状态可回退；清掉过期运行标记，后续按新库/损坏库尽力打开
        let _ = std::fs::remove_file(run_marker_path(db_path));
        return;
    }

    let unclean_exit = run_marker_path(db_path).exists();
    let corrupt = !db_is_healthy(db_path);
    if !unclean_exit && !corrupt {
        return;
    }

    let tmp = db_path.with_extension("db.restore");
    let _ = std::fs::remove_file(&tmp);
    if std::fs::copy(&bak, &tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // 先把现有主库**改名保留**，而不是删除：Windows 上文件占用 / 权限问题
    // 可能让后续 rename 失败，若此时主库已被删掉，就只剩 5 分钟前的 .bak，
    // 表现为「曲库突然空了」且无迹可查。
    let corrupt = db_path.with_extension("db.corrupt");
    let _ = std::fs::remove_file(&corrupt);
    if std::fs::rename(db_path, &corrupt).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // 陈旧 WAL/SHM 属于旧主库，必须清掉，否则会污染还原后的库
    for suffix in ["-wal", "-shm", "-journal"] {
        let stale = PathBuf::from(format!("{}{}", db_path.display(), suffix));
        let _ = std::fs::remove_file(&stale);
    }
    if std::fs::rename(&tmp, db_path).is_err() {
        // 回滚：把原主库改回来，至少保住崩溃前的数据
        let _ = std::fs::rename(&corrupt, db_path);
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // 还原成功后 .corrupt 保留供人工排查，不主动删除（避免误删唯一副本）
    let _ = std::fs::remove_file(run_marker_path(db_path));
}

/// 只读打开做一次 `quick_check`，判断库文件是否完好
fn db_is_healthy(db_path: &Path) -> bool {
    match Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => {
            // 健康检查发生在正式打开前：给只读连接短忙等待，避免 WAL/SHM
            // 竞争时无超时卡住启动（正式连接随后另有 5s busy_timeout）。
            let _ = conn.busy_timeout(Duration::from_millis(500));
            conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
                .map(|s| s.eq_ignore_ascii_case("ok"))
                .unwrap_or(false)
        }
        Err(_) => false,
    }
}

/// 版本标记迁移（区别于结构迁移 migrate 与数据回填 backfill_aggregates）。
///
/// 仅把旧库的 `schema_version` 推进到当前值；album_id / track_artists 的历史补齐
/// 已统一收敛到 `backfill_aggregates`，在 `db::open` 内基于一次性标记执行（与版本号无关），
/// 因此此处不再重复回填，避免两处入口维护漂移。
///
/// 幂等/安全：
///  - 新库（无 schema_version）跳过，交由 store::open 迁移旧 JSON 后统一写版本，避免
///    抢在 migrate_legacy_json 前把版本写成最新而跳过旧数据导入；
///  - 版本已 >= SCHEMA_VERSION 直接跳过（不会重复执行）。
fn migrate_data(conn: &Connection) -> AppResult<()> {
    let stored = get_meta(conn, "schema_version");
    match stored.as_deref().and_then(|v| v.parse::<u32>().ok()) {
        None => return Ok(()),                     // 新库：由 store::open 统一处理
        Some(v) if v >= SCHEMA_VERSION => return Ok(()), // 已最新
        Some(_) => {}
    }
    set_meta(conn, "schema_version", &SCHEMA_VERSION.to_string())?;
    Ok(())
}

/// 数据迁移：为旧库（扫描早于 album_id / track_artists 规范化前入库的曲目）
/// 补齐聚合所需的 `album_id` 与 `track_artists`，使「专辑 / 艺术家 / 分轨专辑」
/// 三列表在**无需重新扫描**的情况下也能正常显示。
///
/// 仅补齐缺失项（album_id IS NULL、或该曲目尚无 track_artists 记录），幂等可重复执行。
/// 这正是「修复多次仍为空」的深层根因：原迁移只回填了 CUE 的 album_id，普通曲目
/// 的 album_id 与全部曲目的 track_artists 一直未被回填，旧库聚合查询自然全空。
pub(crate) fn backfill_aggregates(conn: &Connection) -> AppResult<()> {
    // CUE 分轨专辑：按「专辑名 + CUE 所在目录」归一，与 cue.rs 的生成规则一致。
    // 旧版仅按专辑名聚合，会导致跨根同名的 CUE 专辑被折叠成一张
    // （表现为「单目录扫描全有、双目录扫描部分缺失」），这里改按目录区分。
    let mut cue_stmt = conn
        .prepare("SELECT id, album, file_path FROM tracks WHERE is_cue = 1")
        .map_err(|e| AppError::Library(format!("查询 CUE 曲目失败: {e}")))?;
    let cue_rows: Vec<(String, String, String)> = cue_stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })
        .map_err(|e| AppError::Library(format!("读取 CUE 曲目失败: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AppError::Library(format!("读取 CUE 曲目失败: {e}")))?;
    for (cid, calbum, cpath) in cue_rows {
        let cdir = std::path::Path::new(&cpath)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let new_id = crate::library::models::cue_album_id(&calbum, &cdir);
        conn.execute(
            "UPDATE tracks SET album_id = ?1 WHERE id = ?2",
            params![new_id, cid],
        )
        .map_err(|e| AppError::Library(format!("回填 CUE 专辑 album_id 失败: {e}")))?;
    }
    // 普通曲目：album_id 归一为 album:<专辑名>:<主艺人>，与 album_id_of 一致
    conn.execute(
        "UPDATE tracks
         SET album_id = 'album:' || album || ':' || COALESCE(json_extract(artists_json, '$[0]'), '')
         WHERE is_cue = 0 AND album_id IS NULL",
        [],
    )
    .map_err(|e| AppError::Library(format!("回填普通专辑 album_id 失败: {e}")))?;
    // 艺术家关联：从 artists_json 展开，仅补齐尚无 track_artists 记录的曲目
    conn.execute(
        "INSERT OR IGNORE INTO track_artists(track_id, artist, position)
         SELECT t.id, j.value, j.key
         FROM tracks t, json_each(t.artists_json) j
         WHERE NOT EXISTS (SELECT 1 FROM track_artists ta WHERE ta.track_id = t.id)",
        [],
    )
    .map_err(|e| AppError::Library(format!("回填艺术家关联失败: {e}")))?;
    Ok(())
}

/// v8：一次性把已有曲目灌入 FTS5 索引（触发器只覆盖建表后的写入）。
pub(crate) fn backfill_fts(conn: &Connection) -> AppResult<()> {
    // 外部内容表的全量重建用 FTS5 内置 'rebuild' 命令（等价全删全建）。
    conn.execute_batch("INSERT INTO tracks_fts(tracks_fts) VALUES('rebuild');")
    .map_err(|e| AppError::Library(format!("回填全文索引失败: {e}")))?;
    Ok(())
}

/// 幂等迁移：老库已建表但缺新列时补充（新库由 SCHEMA_SQL 直接带列，跳过）
pub(crate) fn migrate(conn: &Connection) -> AppResult<()> {
    let has_column = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    };
    // schema v3：去掉 file_path 唯一约束（CUE 分轨共享镜像路径），并新增
    // is_cue / cue_offset 列。SQLite 不支持直接 DROP UNIQUE，故整体重建 tracks 表。
    if !has_column("is_cue") {
        // 整段重建必须在同一事务内：execute_batch 默认逐条自动提交，
        // 一旦 DROP TABLE 之后崩溃 / 磁盘写满，会留下 tracks 已删、
        // tracks_new 未改名的半迁移库，且版本号可能已推进导致迁移被跳过。
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| AppError::Library(format!("开启 schema v3 迁移事务失败: {e}")))?;
        tx.execute_batch(
            "CREATE TABLE tracks_new (
                id           TEXT PRIMARY KEY,
                title        TEXT NOT NULL,
                album        TEXT NOT NULL,
                album_id     TEXT,
                duration     REAL NOT NULL,
                track_number INTEGER,
                year         INTEGER,
                file_path    TEXT NOT NULL,
                file_size    INTEGER NOT NULL,
                format       TEXT NOT NULL,
                bitrate      INTEGER,
                sample_rate  INTEGER,
                has_cover    INTEGER NOT NULL DEFAULT 0,
                added_at     INTEGER NOT NULL,
                modified_at  INTEGER NOT NULL,
                artists_json TEXT NOT NULL DEFAULT '[]',
                is_cue       INTEGER NOT NULL DEFAULT 0,
                cue_offset   REAL,
                replaygain_db   REAL,
                replaygain_peak REAL
            );
            INSERT INTO tracks_new (
                id, title, album, album_id, duration, track_number, year,
                file_path, file_size, format, bitrate, sample_rate,
                has_cover, added_at, modified_at, artists_json
            )
            SELECT id, title, album, album_id, duration, track_number, year,
                   file_path, file_size, format, bitrate, sample_rate,
                   has_cover, added_at, modified_at, artists_json
            FROM tracks;
            DROP TABLE tracks;
            CREATE INDEX idx_tracks_album ON tracks_new(album_id);
            ALTER TABLE tracks_new RENAME TO tracks;",
        )
        .map_err(|e| AppError::Library(format!("迁移 schema v3 失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交 schema v3 迁移失败: {e}")))?;
    }
    if !has_column("replaygain_db") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN replaygain_db REAL")
            .map_err(|e| AppError::Library(format!("迁移 schema v2 失败（replaygain_db）: {e}")))?;
    }
    if !has_column("replaygain_peak") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN replaygain_peak REAL")
            .map_err(|e| AppError::Library(format!("迁移 schema v2 失败（replaygain_peak）: {e}")))?;
    }
    // —— SACD ISO 分轨列（与 CUE 同构）——
    if !has_column("is_sacd") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN is_sacd INTEGER NOT NULL DEFAULT 0")
            .map_err(|e| AppError::Library(format!("迁移 schema v4 失败（is_sacd）: {e}")))?;
    }
    if !has_column("sacd_track_index") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN sacd_track_index INTEGER NOT NULL DEFAULT 0")
            .map_err(|e| AppError::Library(format!("迁移 schema v4 失败（sacd_track_index）: {e}")))?;
    }
    if !has_column("sacd_area") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN sacd_area TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema v4 失败（sacd_area）: {e}")))?;
    }
    if !has_column("sacd_dsd_rate") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN sacd_dsd_rate TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema v4 失败（sacd_dsd_rate）: {e}")))?;
    }
    // —— v6：两阶段懒加载标记（轻量占位轨道 = 尚未解析元数据）——
    if !has_column("metadata_pending") {
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN metadata_pending INTEGER NOT NULL DEFAULT 0",
        )
        .map_err(|e| AppError::Library(format!("迁移 schema v6 失败（metadata_pending）: {e}")))?;
    }
    if !has_column("iso_placeholder") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN iso_placeholder INTEGER NOT NULL DEFAULT 0")
            .map_err(|e| AppError::Library(format!("迁移 schema v6 失败（iso_placeholder）: {e}")))?;
    }
    // —— 编码 / 子类型（DTS Core / HD HRA / HD MA 识别用）——
    if !has_column("codec") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN codec TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（codec）: {e}")))?;
    }
    // 存量库历史条目 codec 全为 NULL：按扩展名一次性补齐，ffprobe 已知值不受影响。
    conn.execute_batch(
        "UPDATE tracks SET codec = CASE lower(format)
            WHEN 'mp3' THEN 'mp3' WHEN 'flac' THEN 'flac'
            WHEN 'wav' THEN 'pcm' WHEN 'wave' THEN 'pcm'
            WHEN 'ogg' THEN 'vorbis' WHEN 'oga' THEN 'vorbis'
            WHEN 'opus' THEN 'opus' WHEN 'aac' THEN 'aac' WHEN 'm4a' THEN 'aac'
            WHEN 'aif' THEN 'pcm' WHEN 'aiff' THEN 'pcm' WHEN 'caf' THEN 'pcm'
            WHEN 'wma' THEN 'wma' WHEN 'ape' THEN 'ape' WHEN 'wv' THEN 'wavpack'
            WHEN 'tta' THEN 'tta' WHEN 'tak' THEN 'tak'
            WHEN 'dsf' THEN 'dsd' WHEN 'dff' THEN 'dsd'
            WHEN 'dts' THEN 'dts' WHEN 'thd' THEN 'dts' WHEN 'mlp' THEN 'dts'
            ELSE NULL END
        WHERE codec IS NULL",
    )
    .map_err(|e| AppError::Library(format!("迁移存量 codec 失败: {e}")))?;
    if !has_column("codec_profile") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN codec_profile TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（codec_profile）: {e}")))?;
    }
    // —— CUE 分轨来源（删除 .cue 时清理其虚拟分轨，避免幽灵条目）——
    if !has_column("cue_source") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN cue_source TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（cue_source）: {e}")))?;
    }
    // —— ReplayGain 专辑级增益（整专辑播放时不忽大忽小）——
    if !has_column("replaygain_album_db") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN replaygain_album_db REAL")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（replaygain_album_db）: {e}")))?;
    }
    if !has_column("replaygain_album_peak") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN replaygain_album_peak REAL")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（replaygain_album_peak）: {e}")))?;
    }
    // —— 用户评分与标签元数据（流派/作曲/碟号）——
    if !has_column("rating") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN rating INTEGER")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（rating）: {e}")))?;
    }
    if !has_column("genre") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN genre TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（genre）: {e}")))?;
    }
    if !has_column("composer") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN composer TEXT")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（composer）: {e}")))?;
    }
    if !has_column("disc_number") {
        conn.execute_batch("ALTER TABLE tracks ADD COLUMN disc_number INTEGER")
            .map_err(|e| AppError::Library(format!("迁移 schema 失败（disc_number）: {e}")))?;
    }
    // 智能歌单：playlists 表加 is_smart / rule_json。列已存在时忽略错误（幂等）。
    let _ = conn.execute_batch("ALTER TABLE playlists ADD COLUMN is_smart INTEGER NOT NULL DEFAULT 0");
    let _ = conn.execute_batch("ALTER TABLE playlists ADD COLUMN rule_json TEXT");
    // 同步设备表加 address（最近可达 IP，重启后直连回退）。幂等。
    let _ = conn.execute_batch("ALTER TABLE sync_peers ADD COLUMN address TEXT NOT NULL DEFAULT ''");
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_tracks_metadata_pending ON tracks(metadata_pending)",
    )
    .map_err(|e| AppError::Library(format!("迁移 schema v6 失败（索引 metadata_pending）: {e}")))?;
    // 同一首歌跨目录去重（见 store::not_duplicate_song）的表达式索引：
    // 相关性子查询按这三个表达式等值匹配，没有它大库会退化成逐行全表扫描。
    // 索引定义必须与查询里的表达式逐字一致，SQLite 才会真正用它。
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_tracks_song_key
         ON tracks(lower(trim(title)), lower(trim(album)), lower(trim(format)))",
    )
    .map_err(|e| AppError::Library(format!("创建 song_key 索引失败: {e}")))?;
    // 收集索引统计信息：SQLite 需要 ANALYZE 数据才会让查询规划器真正启用
    // 表达式索引 / 复合索引。缺它时，大库下去重子查询可能退化成全表扫描，
    // 表现为「启动后要等好几秒才出曲目」。幂等且开销极小。
    let _ = conn.execute_batch("ANALYZE");
    Ok(())
}

/// 建表（IF NOT EXISTS，幂等）
pub fn init_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|e| AppError::Library(format!("初始化曲库表结构失败: {}", e)))?;
    Ok(())
}

const SCHEMA_SQL: &str = r#"
-- 标量元数据（schema_version / last_scan_at ...）
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- 单曲（id 为文件路径哈希，天然稳定；file_path 唯一供增量扫描比对）
CREATE TABLE IF NOT EXISTS tracks (
    id           TEXT PRIMARY KEY,
    title        TEXT NOT NULL,
    album        TEXT NOT NULL,
    album_id     TEXT,
    duration     REAL NOT NULL,
    track_number INTEGER,
    year         INTEGER,
    file_path    TEXT NOT NULL,
    file_size    INTEGER NOT NULL,
    format       TEXT NOT NULL,
    bitrate      INTEGER,
    sample_rate  INTEGER,
    codec        TEXT,
    codec_profile TEXT,
    -- 用户星级评分（0~5；NULL = 未评分）与标签元数据
    rating       INTEGER,
    genre        TEXT,
    composer     TEXT,
    disc_number  INTEGER,
    has_cover    INTEGER NOT NULL DEFAULT 0,
    added_at     INTEGER NOT NULL,
    modified_at  INTEGER NOT NULL,
    -- 艺术家数组 JSON，仅用于快速还原 Track 模型；聚合查询走 track_artists
    artists_json TEXT NOT NULL DEFAULT '[]',
    -- CUE 分轨：标识该曲是否属于整盘镜像中的某一轨
    is_cue       INTEGER NOT NULL DEFAULT 0,
    -- CUE 分轨在镜像文件中的起始偏移（秒）；NULL 表示非分轨
    cue_offset   REAL,
    -- CUE 分轨来源文件（.cue 路径）；删除 .cue 时据此清理其虚拟分轨，避免幽灵条目
    cue_source   TEXT,
    -- SACD ISO 分轨字段（与 CUE 同构的虚拟分轨）
    is_sacd            INTEGER NOT NULL DEFAULT 0,
    sacd_track_index   INTEGER NOT NULL DEFAULT 0,
    sacd_area          TEXT,
    sacd_dsd_rate      TEXT,
    -- v6 两阶段懒加载：1 = 轻量占位（仅文件名/大小/路径），元数据待后台解析
    metadata_pending   INTEGER NOT NULL DEFAULT 0,
    -- v6 SACD ISO 占位（真实 ISO 文件尚未解析成虚拟分轨，先占位让用户可播/可触发解析）
    iso_placeholder    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album_id);
-- CUE 去重查询（NOT EXISTS 子查询按 file_path / is_cue 匹配）走索引
CREATE INDEX IF NOT EXISTS idx_tracks_file_path ON tracks(file_path);
-- has_file_path 用 COLLATE NOCASE 查询；BINARY 索引无法命中，需单独的 NOCASE 索引
CREATE INDEX IF NOT EXISTS idx_tracks_file_path_nocase ON tracks(file_path COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_tracks_is_cue ON tracks(is_cue);

-- v8 全文检索：trigram 分词器保留中文子串匹配（unicode61 会把整段中文当作
-- 单个 token，导致 "周杰伦" 搜不到 "jay周杰伦"）。外部内容表指向 tracks，
-- rowid 直接对应 tracks.rowid；触发器维护索引，DELETE 需配合 'delete' 命令。
CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
    title, artists_json, album, genre, composer,
    content='tracks', content_rowid='rowid', tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS tracks_fts_ai AFTER INSERT ON tracks BEGIN
    INSERT INTO tracks_fts(rowid, title, artists_json, album, genre, composer)
    VALUES (new.rowid, new.title, new.artists_json, new.album,
            COALESCE(new.genre, ''), COALESCE(new.composer, ''));
END;
CREATE TRIGGER IF NOT EXISTS tracks_fts_ad AFTER DELETE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artists_json, album, genre, composer)
    VALUES('delete', old.rowid, old.title, old.artists_json, old.album,
           COALESCE(old.genre, ''), COALESCE(old.composer, ''));
END;
CREATE TRIGGER IF NOT EXISTS tracks_fts_au AFTER UPDATE OF title, artists_json, album, genre, composer ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artists_json, album, genre, composer)
    VALUES('delete', old.rowid, old.title, old.artists_json, old.album,
           COALESCE(old.genre, ''), COALESCE(old.composer, ''));
    INSERT INTO tracks_fts(rowid, title, artists_json, album, genre, composer)
    VALUES (new.rowid, new.title, new.artists_json, new.album,
            COALESCE(new.genre, ''), COALESCE(new.composer, ''));
END;
-- 直接表查询的排序：pending_tracks / cue_tracks 均 ORDER BY added_at, id
CREATE INDEX IF NOT EXISTS idx_tracks_added_id ON tracks(added_at, id);
-- 注：idx_tracks_metadata_pending 由 migrate() 在 ALTER 补列之后创建，
-- 避免旧库缺列时此处建索引导致 init_schema 失败（见 v6 迁移块）

-- 曲目 ↔ 艺术家 关联（含主艺术家，position=0）
CREATE TABLE IF NOT EXISTS track_artists (
    track_id TEXT NOT NULL,
    artist   TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (track_id, artist, position)
);
CREATE INDEX IF NOT EXISTS idx_track_artists_artist ON track_artists(artist);

-- 用户编辑覆盖（标签编辑器仅写 DB，不写音频文件标签；
-- upsert_track 重扫时对被覆盖字段以本表值优先，避免文件旧标签回滚用户编辑）
CREATE TABLE IF NOT EXISTS track_overrides (
    track_id TEXT NOT NULL,
    field    TEXT NOT NULL,
    value    TEXT NOT NULL,   -- JSON 编码的字段值
    PRIMARY KEY (track_id, field)
);

-- 收藏
CREATE TABLE IF NOT EXISTS favorites (
    track_id TEXT PRIMARY KEY,
    added_at INTEGER NOT NULL
);

-- 最近播放（played_at 降序维护，上限 200 条由写入侧裁剪）
CREATE TABLE IF NOT EXISTS recent (
    track_id  TEXT PRIMARY KEY,
    played_at INTEGER NOT NULL
);
-- 最近播放列表 ORDER BY played_at DESC LIMIT 200
CREATE INDEX IF NOT EXISTS idx_recent_played_at ON recent(played_at DESC);

-- 响度分析结果（按需测量后缓存）。独立于 tracks 表，避免扫描 upsert 时被覆盖，
-- 也避免为两个展示字段改动核心曲目模型。
CREATE TABLE IF NOT EXISTS track_loudness (
    track_id    TEXT PRIMARY KEY,
    lufs        REAL NOT NULL,   -- 综合响度 LUFS（EBU R128）
    lra         REAL NOT NULL,   -- 响度范围 LU（即播放器常说的 DR）
    peak_db     REAL,            -- 采样峰值 dBFS
    analyzed_at INTEGER NOT NULL
);

-- 歌单
CREATE TABLE IF NOT EXISTS playlists (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    is_system   INTEGER NOT NULL DEFAULT 0,
    is_smart    INTEGER NOT NULL DEFAULT 0,
    rule_json   TEXT
);

-- 歌单曲目（position 即顺序）
CREATE TABLE IF NOT EXISTS playlist_tracks (
    playlist_id TEXT NOT NULL,
    track_id    TEXT NOT NULL,
    position    INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, position)
);
CREATE INDEX IF NOT EXISTS idx_playlist_tracks_playlist ON playlist_tracks(playlist_id);

-- 无网同步续播：播放事件（冷却判定的唯一数据源）
CREATE TABLE IF NOT EXISTS play_events (
    event_id    TEXT PRIMARY KEY,
    track_id    TEXT NOT NULL,
    context_key TEXT NOT NULL,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    played_ms   INTEGER NOT NULL DEFAULT 0,
    completed   INTEGER NOT NULL DEFAULT 0,
    bypass      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_play_events_context ON play_events(context_key, ended_at);
CREATE INDEX IF NOT EXISTS idx_play_events_track ON play_events(track_id, ended_at);

-- 无网同步续播：已信任的配对设备（重启后恢复握手白名单）
CREATE TABLE IF NOT EXISTS sync_pairings (
    device_id  TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    public_key TEXT NOT NULL,
    paired_at  INTEGER NOT NULL
);

-- 无网同步续播：最近发现过的设备（下次可直接单播连接）
-- address 记录最近一次可达 IP：重启后广播不通时按它直连（类蓝牙自动重连）
CREATE TABLE IF NOT EXISTS sync_peers (
    device_id  TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    public_key TEXT NOT NULL,
    tcp_port   INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    address    TEXT NOT NULL DEFAULT ''
);

-- 无网同步续播：曲目身份映射（canonical_id 缓存，后台回填）
CREATE TABLE IF NOT EXISTS track_identity (
    track_id     TEXT PRIMARY KEY,
    canonical_id TEXT NOT NULL,
    matched_by   TEXT NOT NULL,
    verified_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_track_identity_canonical ON track_identity(canonical_id);

-- 无网同步续播：音频指纹缓存（避免重复解码）
CREATE TABLE IF NOT EXISTS track_fingerprint (
    track_id   TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- 无网同步续播：播放次数统计（played_count / skip_count 四元组）
-- canonical_id 为跨设备弱键，绝不存对端路径；合并取 updated_at 较新者整组覆盖。
CREATE TABLE IF NOT EXISTS track_playback_stats (
    canonical_id TEXT  NOT NULL PRIMARY KEY,
    played_count INTEGER NOT NULL DEFAULT 0,
    skip_count   INTEGER NOT NULL DEFAULT 0,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_playback_stats_updated ON track_playback_stats(updated_at);
"#;

/// 读 meta 标量
pub fn get_meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .ok()
}

/// 写 meta 标量（upsert）
pub fn set_meta(conn: &Connection, key: &str, value: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )
    .map_err(|e| AppError::Library(format!("写入 meta({key}) 失败: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod crash_recovery_tests {
    use super::*;

    /// 好状态快照 + 运行标记仍在（上次未干净退出）→ 下次打开前回退到快照
    #[test]
    fn restores_backup_after_unclean_exit() {
        let dir = std::env::temp_dir().join(format!("tplayer-db-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");

        {
            let conn = open(&db).unwrap();
            conn.execute("INSERT INTO meta(key, value) VALUES ('state', 'good')", [])
                .unwrap();
            write_backup(&conn, &db);
        }
        // 模拟崩溃：运行标记仍在，且库被写坏（追加垃圾字节）
        let mut bytes = std::fs::read(&db).unwrap();
        bytes.extend_from_slice(b"corrupted-tail");
        std::fs::write(&db, &bytes).unwrap();
        assert!(run_marker_path(&db).exists(), "应保留运行标记表示未干净退出");

        let conn = open(&db).unwrap();
        assert_eq!(
            get_meta(&conn, "state").as_deref(),
            Some("good"),
            "应从快照还原曲库"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 干净退出后标记被清除 → 即使有快照也不回退（保留最新数据）
    #[test]
    fn no_restore_after_clean_shutdown() {
        let dir = std::env::temp_dir().join(format!("tplayer-db-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");

        {
            let conn = open(&db).unwrap();
            conn.execute("INSERT INTO meta(key, value) VALUES ('state', 'good')", [])
                .unwrap();
            write_backup(&conn, &db);
            mark_clean(&db);
        }
        {
            let conn = open(&db).unwrap();
            conn.execute("INSERT INTO meta(key, value) VALUES ('added', 'new')", [])
                .unwrap();
            mark_clean(&db);
        }
        let conn = open(&db).unwrap();
        assert_eq!(get_meta(&conn, "state").as_deref(), Some("good"));
        assert_eq!(
            get_meta(&conn, "added").as_deref(),
            Some("new"),
            "干净退出后不应回退，快照之后新增的数据应保留"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 库损坏（无运行标记，例如断电损坏）也能回退
    #[test]
    fn restores_backup_when_db_corrupt() {
        let dir = std::env::temp_dir().join(format!("tplayer-db-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");

        {
            let conn = open(&db).unwrap();
            conn.execute("INSERT INTO meta(key, value) VALUES ('state', 'good')", [])
                .unwrap();
            write_backup(&conn, &db);
            mark_clean(&db); // 上次是干净退出的
        }
        std::fs::write(&db, b"not a sqlite database at all").unwrap();

        let conn = open(&db).unwrap();
        assert_eq!(
            get_meta(&conn, "state").as_deref(),
            Some("good"),
            "库损坏时应回退到快照"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! 曲库存储：SQLite 持久化（WAL），增量事务写入
//!
//! 历史：M0/M1 使用 library.json 全量读写，收藏/播放记录等任何小改动都会整体
//! 序列化重写；2.0 起迁移到 SQLite（rusqlite bundled），首次启动自动导入旧
//! library.json 并备份为 library.json.bak。

use std::collections::HashMap;
use std::path::PathBuf;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json;

use crate::error::{AppError, AppResult};

use super::db;
use super::history::PlayEvent;
use super::playback_stats::PlaybackStats;
use super::models::{
    album_id_of, Album, Artist, LibraryStats, Playlist, RecentEntry, TagPatch, Track,
};

/// 已信任的同步设备（无网同步续播配对）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPairingRecord {
    pub device_id: String,
    pub name: String,
    pub public_key: String,
    pub paired_at: i64,
}

/// 最近发现过的同步设备
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPeerRecord {
    pub device_id: String,
    pub name: String,
    pub public_key: String,
    pub tcp_port: u16,
    pub last_seen: i64,
    /// 最近一次可达的 IP（无端口）。重启后发现广播不通时按它直连兜底。
    #[serde(default)]
    pub address: String,
}

/// 旧版 library.json 的完整结构（仅用于首次迁移反序列化）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryData {
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    #[serde(rename = "favoriteIds")]
    pub favorite_ids: Vec<String>,
    pub recent: Vec<RecentEntry>,
    pub stats: LegacyStats,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LegacyStats {
    #[serde(default)]
    pub track_count: u32,
    #[serde(default)]
    pub album_count: u32,
    #[serde(default)]
    pub artist_count: u32,
    #[serde(default)]
    pub total_duration: f64,
    #[serde(rename = "lastScanAt", default)]
    pub last_scan_at: Option<i64>,
}

/// 曲库存储：命令层通过它查询与修改曲库状态
pub struct LibraryStore {
    conn: Connection,
    /// 数据库文件路径（崩溃回退的快照 / 运行标记都以它为基准）
    db_path: PathBuf,
}

/// SQL 表达式：`file_path` 的目录部分（统一 '/' 分隔符）
fn sql_dir_expr(path_expr: &str) -> String {
    let norm = format!("replace({path_expr}, '\\', '/')");
    format!("rtrim({norm}, replace({norm}, '/', ''))")
}

/// SQL 表达式：`file_path` 的文件名部分（去掉最后一个扩展名）
fn sql_stem_expr(path_expr: &str) -> String {
    let dir = sql_dir_expr(path_expr);
    let rest = format!("substr({path_expr}, length({dir}) + 1)");
    format!("rtrim({rest}, replace({rest}, '.', ''))")
}

/// SACD 5.1 环绕轨过滤条件（作用于行别名为 `alias` 的 tracks 行）。
///
/// ISO 的立体声区与多声道区是同一张碟的两套曲目（标题仅差 `[5.1]` 后缀），
/// 在「全部歌曲 / 统计 / 艺术家」里并排出现会像重复加载；5.1 轨本身仍完整入库，
/// 由 SACD 专辑页的「立体声 / 5.1 环绕」切换访问（`tracks_of_album` 不过滤）。
///
/// `sacd_area` 存的是 serde_json 序列化值（含双引号），故按 `"MultiCh"` 比较。
fn not_sacd_multich(alias: &str) -> String {
    format!("NOT ({alias}.is_sacd = 1 AND {alias}.sacd_area = '\"MultiCh\"')")
}

/// 「可见曲目」物化 CTE：把每首歌的派生列**只算一次**。
///
/// 背景：原先「CUE 整碟镜像去重」与「同一首歌去重」都写成相关子查询，并把
/// `replace / rtrim / substr / lower / json_extract` 直接嵌在子查询条件里，
/// 于是外层每一行都要把这些字符串表达式重算一遍 → O(n²) 次字符串运算。
/// 2900 首的库里 `tracks()` 单条要 ~13s、`aggregates()` ~50s，聚合命令长时间
/// 持锁，主线程被冻结，前端「专辑 / 艺术家 / 分轨专辑」一直拿不到数据（显示 0）。
///
/// 改写后：
///  - 派生列（小写路径 / 目录 / 基名 / 专辑 / 曲名 / 格式 / 主艺人）放进物化 CTE，
///    之后去重条件只做列比较；
///  - CUE 命中判定拆成三个「小集合」（路径集合 / 目录+基名集合 / 目录+专辑集合），
///    由 SQLite 自动建临时索引做等值查找；
///  - 「同一首歌」去重用窗口函数一次算出去重排名 `__rn`（等价于旧实现的
///    「存在同键且 (metadata_pending, added_at, id) 更小的行」）。
///
/// 语义与旧实现逐条等价：
///  - 大小写不敏感比较用 `lower()`，与 SQLite `NOCASE` 排序规则一致（都只折叠 ASCII）；
///  - `trim(x) <> ''` 等价于 `lower(trim(x)) <> ''`；
///  - 旧实现的 `c.id <> t.id` 子句可省：CUE 行（`is_cue = 1`）与非 CUE 行必然不同 id，
///    而 `t.is_cue = 1` 的行本来就被外层 `OR` 短路保留。
fn visible_cte(with_dedup: bool) -> String {
    let dir = sql_dir_expr("t.file_path");
    let stem = sql_stem_expr("t.file_path");
    let dedup = if with_dedup {
        ",\n         _vdup AS MATERIALIZED (\n             SELECT id,\n                    ROW_NUMBER() OVER (\n                        PARTITION BY __artist1, __title, __album, __format\n                        ORDER BY metadata_pending, added_at, id\n                    ) AS __rn\n             FROM _vk WHERE is_sacd = 0\n         )"
    } else {
        ""
    };
    format!(
        "WITH _vk AS MATERIALIZED (
             SELECT t.*,
                    lower(t.file_path) AS __path,
                    lower({dir}) AS __dir,
                    lower({stem}) AS __stem,
                    lower(trim(t.album)) AS __album,
                    lower(trim(t.title)) AS __title,
                    lower(trim(t.format)) AS __format,
                    CASE WHEN json_valid(t.artists_json)
                         THEN lower(trim(COALESCE(json_extract(t.artists_json, '$[0]'), '')))
                         ELSE '' END AS __artist1
             FROM tracks t
         ),
         _vcue AS MATERIALIZED (
             SELECT id, __path, __dir, __stem, __album FROM _vk WHERE is_cue = 1
         ),
         _vpath AS MATERIALIZED (SELECT DISTINCT __path FROM _vcue),
         _vstem AS MATERIALIZED (SELECT DISTINCT __dir, __stem FROM _vcue),
         _valbum AS MATERIALIZED (SELECT DISTINCT __dir, __album FROM _vcue WHERE __album <> ''){dedup}"
    )
}

/// CUE 整碟镜像去重条件（配合 `visible_cte()`，外层行别名为 `v`）。
///
/// 判定「属于同一张碟」的三种依据（任一命中即视为重复）：
///  1. 路径完全相同（CUE 直接引用的那个镜像文件）；
///  2. 同目录 + 同基名（`Album.flac` / `Album.ape` 这类同碟副本）；
///  3. 同目录 + 同专辑名（镜像文件名与 CUE 源文件不同名的情况）。
fn cue_cond_visible() -> &'static str {
    r#"(v.is_cue = 1
    OR (
        NOT EXISTS (SELECT 1 FROM _vpath p WHERE p.__path = v.__path)
        AND NOT EXISTS (SELECT 1 FROM _vstem s WHERE s.__dir = v.__dir AND s.__stem = v.__stem)
        AND NOT EXISTS (SELECT 1 FROM _valbum a WHERE a.__dir = v.__dir AND a.__album = v.__album)
    ))"#
}

/// 「同一首歌」去重条件（配合 `visible_cte(true)`，外层需 `LEFT JOIN _vdup d ON d.id = v.id`）。
///
/// 判定键 = **主艺人 + 标题 + 专辑 + 格式**；格式不同视为不同版本、全部保留。
/// 保留哪一条按 (metadata_pending, added_at, id) 升序取最小者。
/// SACD 虚拟分轨不参与折叠（其版本由专辑页的立体声/5.1 切换表达）。
///
/// 旧实现是「存在同键且排序键更小的行」的相关子查询；这里等价改写为窗口函数
/// 排名 `__rn = 1`（即该键下最小的那条）。`is_sacd <> 0` 的行不参与去重，
/// 其 `__rn` 为 NULL，但因 `v.is_sacd = 0` 为假，条件整体仍为真。
fn song_cond_visible() -> &'static str {
    "NOT (v.is_sacd = 0 AND (d.__rn IS NOT 1))"
}

/// 聚合结果：一次查询返回专辑 / 艺术家 / CUE 专辑 / SACD 专辑 / 统计，
/// 用于前端 `refreshAggregates()` 合并 5 次 IPC 为 1 次，降低大曲库下的
/// 主线程与数据库压力。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAggregates {
    pub albums: Vec<Album>,
    pub cue_albums: Vec<Album>,
    pub sacd_albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub stats: LibraryStats,
}

impl LibraryStore {
    /// 打开数据库；首次运行（无 schema_version）时从旧 library.json 迁移
    pub fn open(db_path: PathBuf, legacy_json_path: PathBuf) -> AppResult<Self> {
        let mut conn = db::open(&db_path)?;
        let fresh = db::get_meta(&conn, "schema_version").is_none();
        if fresh {
            // 旧 JSON 解析失败时保留原文件、**不推进** schema_version：下次启动
            // 仍会重试迁移。过去这里无条件写版本号，损坏文件被当空库导入后再也
            // 不会被重试，曲库/收藏/歌单等于静默丢失且不可恢复。
            if migrate_legacy_json(&mut conn, &legacy_json_path)? {
                db::set_meta(&conn, "schema_version", &db::SCHEMA_VERSION.to_string())?;
            }
        }
        // 一次性回填历史库的 mojibake 文本：增量扫描只重解析 mtime 变化的文件，
        // 旧版本已写入的乱码标签不会自行消失，升级后必须就地修复一次。
        let _ = Self::repair_mojibake_texts(&mut conn);
        // W-03 启动巡检：清理历史版本扫入垃圾目录的死曲目（文件仍躺在回收站里，
        // 磁盘差异删除兜不住，指纹未变跳过扫描的启动更不会触发）。幂等，失败不阻断启动。
        let _ = Self::prune_junk_tracks(&mut conn);
        Ok(Self {
            conn,
            db_path,
        })
    }

    /// W-03 启动巡检：删除路径落在垃圾目录（`#recycle` / `$RECYCLE.BIN` / `@eaDir` …）
    /// 里的存量死曲目，并级联清理收藏 / 最近播放 / 歌单引用。
    ///
    /// 扫描发现阶段已过滤垃圾路径、增量扫描也会按路径特征清理（scan.rs 删除检测），
    /// 但存量库与「指纹未变跳过扫描」的启动不会经过后者，必须在打开库时兜底一次。
    /// 每次启动执行、无副作用即为空操作；失败不阻断启动，下次启动重试。
    fn prune_junk_tracks(conn: &mut Connection) -> AppResult<usize> {
        let ids: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT id, file_path FROM tracks")
                .map_err(|e| AppError::Library(format!("读取曲库路径失败: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| AppError::Library(format!("遍历曲库路径失败: {e}")))?;
            rows.flatten()
                .filter(|(_, path)| super::scan::is_junk_path(std::path::Path::new(path)))
                .map(|(id, _)| id)
                .collect()
        };
        if ids.is_empty() {
            return Ok(0);
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| AppError::Library(format!("开启垃圾曲目清理事务失败: {e}")))?;
        for id in &ids {
            tx.execute("DELETE FROM tracks WHERE id = ?1", [id])
                .map_err(|e| AppError::Library(format!("删除垃圾目录曲目失败: {e}")))?;
            cascade_remove_track(&tx, id)?;
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交垃圾曲目清理失败: {e}")))?;
        Ok(ids.len())
    }

    /// 把历史库中「被 lofty Latin-1 化的 GBK/UTF-8 标签」就地修复一次。
    ///
    /// 用 `meta.mojibake_repair_v1` 保证只跑一次；同时更新 FTS（UPDATE 触发器）
    /// 与 `track_artists`（艺术家聚合的来源）。失败不阻断启动，下次启动还会重试。
    fn repair_mojibake_texts(conn: &mut Connection) -> AppResult<usize> {
        use super::encoding::fix_tag_text;

        if db::get_meta(conn, "mojibake_repair_v1").is_some() {
            return Ok(0);
        }
        let rows: Vec<(
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            i64,
            i64,
        )> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, title, album, artists_json, genre, composer, is_cue, is_sacd \
                     FROM tracks",
                )
                .map_err(|e| AppError::Library(format!("读取曲库文本失败: {e}")))?;
            let iter = stmt
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                })
                .map_err(|e| AppError::Library(format!("遍历曲库文本失败: {e}")))?;
            iter.filter_map(Result::ok).collect()
        };

        let tx = conn
            .unchecked_transaction()
            .map_err(|e| AppError::Library(format!("开启编码回填事务失败: {e}")))?;
        let mut changed = 0usize;
        {
            let mut update = tx
                .prepare_cached(
                    "UPDATE tracks SET title=?1, album=?2, album_id=?3, artists_json=?4, \
                     genre=?5, composer=?6 WHERE id=?7",
                )
                .map_err(|e| AppError::Library(format!("准备文本回填语句失败: {e}")))?;
            let mut del_artists = tx
                .prepare_cached("DELETE FROM track_artists WHERE track_id=?1")
                .map_err(|e| AppError::Library(format!("准备艺术家清理语句失败: {e}")))?;
            let mut add_artist = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO track_artists(track_id, artist, position) \
                     VALUES(?1, ?2, ?3)",
                )
                .map_err(|e| AppError::Library(format!("准备艺术家回填语句失败: {e}")))?;

            for (id, title, album, artists_json, genre, composer, is_cue, is_sacd) in &rows {
                let new_title = fix_tag_text(title);
                let new_album = fix_tag_text(album);
                let new_genre = genre.as_deref().map(fix_tag_text);
                let new_composer = composer.as_deref().map(fix_tag_text);
                let mut artists: Vec<String> =
                    serde_json::from_str(artists_json).unwrap_or_default();
                let mut artists_changed = false;
                for a in &mut artists {
                    let fixed = fix_tag_text(a);
                    if fixed != *a {
                        artists_changed = true;
                        *a = fixed;
                    }
                }
                if new_title == *title
                    && new_album == *album
                    && new_genre == *genre
                    && new_composer == *composer
                    && !artists_changed
                {
                    continue;
                }
                let new_json = serde_json::to_string(&artists).unwrap_or_else(|_| "[]".into());
                // 虚拟分轨沿用原 album_id；普通曲目与 apply_scan 同规则重算
                let album_id = if *is_cue != 0 || *is_sacd != 0 {
                    let mut stmt = tx
                        .prepare_cached("SELECT album_id FROM tracks WHERE id=?1")
                        .map_err(|e| AppError::Library(format!("读取专辑 ID 失败: {e}")))?;
                    stmt.query_row([id], |r| r.get::<_, Option<String>>(0))
                        .unwrap_or(None)
                } else {
                    Some(album_id_of(&new_album, artists.first().map(String::as_str).unwrap_or("")))
                };
                update
                    .execute(params![
                        new_title,
                        new_album,
                        album_id,
                        new_json,
                        new_genre,
                        new_composer,
                        id
                    ])
                    .map_err(|e| AppError::Library(format!("写回修复文本失败: {e}")))?;
                del_artists
                    .execute([id])
                    .map_err(|e| AppError::Library(format!("清理旧艺术家关联失败: {e}")))?;
                for (position, artist) in artists.iter().enumerate() {
                    add_artist
                        .execute(params![id, artist, position as i64])
                        .map_err(|e| AppError::Library(format!("写回艺术家关联失败: {e}")))?;
                }
                changed += 1;
            }
        }
        db::set_meta(&tx, "mojibake_repair_v1", "1")?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交编码回填失败: {e}")))?;
        Ok(changed)
    }

    /// 把当前库写成「好状态」快照（崩溃回退的还原点）。
    ///
    /// 扫描成功提交后调用；内部 5 分钟节流，频繁扫描不会反复全库拷贝。
    pub fn commit_good_snapshot(&self) {
        db::commit_good(&self.conn, &self.db_path);
    }

    /// 干净退出：清除运行标记，下次启动不做崩溃回退。
    pub fn mark_clean_shutdown(&self) {
        db::mark_clean(&self.db_path);
    }

    // ---- 曲目查询 ----

    /// 是否存在指定文件路径的曲目（大小写不敏感；兼容层文件读取白名单用）。
    /// config.library_dirs 可能被重置而曲库数据仍在（SQLite 持久化），曲库是路径的权威来源。
    pub fn has_file_path(&self, path: &str) -> bool {
        let Ok(mut stmt) = self
            .conn
            .prepare_cached("SELECT 1 FROM tracks WHERE file_path = ?1 COLLATE NOCASE LIMIT 1")
        else {
            return false;
        };
        stmt.query_row([path], |_| Ok(())).is_ok()
    }

    /// 按文件路径查曲目 id（大小写不敏感）。M3U/PLS 导入时把文件行映射到曲库 id。
    pub fn track_id_by_file_path(&self, path: &str) -> Option<String> {
        let Ok(mut stmt) = self.conn.prepare_cached(
            "SELECT id FROM tracks WHERE file_path = ?1 COLLATE NOCASE LIMIT 1",
        ) else {
            return None;
        };
        stmt.query_row([path], |row| row.get(0)).ok()
    }

    /// 批量取曲目 id → 文件路径（导出歌单用；不在 Rust 侧拼 M3U，便于前端统一编码）。
    pub fn file_paths_by_track_ids(&self, ids: &[String]) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::new();
        if ids.is_empty() {
            return out;
        }
        let sql = format!(
            "SELECT id, file_path FROM tracks WHERE id IN ({})",
            ids.iter().map(|_| "?").collect::<Vec<_>>().join(",")
        );
        if let Ok(mut stmt) = self.conn.prepare(&sql) {
            let params = rusqlite::params_from_iter(ids.iter());
            if let Ok(rows) = stmt.query_map(params, |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    out.insert(row.0, row.1);
                }
            }
        }
        out
    }

    /// 全部曲目（含 SACD 的 5.1 环绕轨）。
    ///
    /// 5.1 轨与立体声区是同一张碟的两套曲目，**不能**在数据层直接裁掉：
    /// 前端「SACD 专辑页」的立体声/5.1 切换需要它们。普通列表（全部歌曲 /
    /// 艺术家 / 统计）的 5.1 去重分别在 SQL 侧（stats/artists/albums）与
    /// 前端 store（tracks 与 allTracks 分离）完成。
    pub fn tracks(&self) -> AppResult<Vec<Track>> {
        // 过滤被 CUE 分轨引用的整碟大文件（同一张碟不重复展示）
        // 同一首歌（同主艺人+标题+专辑+格式）放在不同目录 → 只保留一条；格式不同则都保留
        let sql = format!(
            "{}
             SELECT v.* FROM _vk v
             LEFT JOIN _vdup d ON d.id = v.id
             WHERE {} AND {}
             ORDER BY v.added_at, v.id",
            visible_cte(true),
            cue_cond_visible(),
            song_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备曲目查询失败: {e}")))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| AppError::Library(format!("查询曲目失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 全文搜索：返回按相关度排序的曲目。
    ///
    /// # 匹配模式
    /// - `"fuzzy"`（默认）：FTS5 trigram，按 3 字符切片匹配，天然支持中文子串与英文片段，
    ///   无需用户分词。查询串整体加双引号作为短语，避免 `*` / `"` 等被当作 FTS 语法
    ///   （转义内部双引号）。短于 3 字符时退化为 LIKE 前缀匹配（trigram 不支持 <3 字符）。
    /// - `"exact"`：精确子串，用 `LIKE '%q%' COLLATE NOCASE` 覆盖 title / album / artists_json，
    ///   ORDER BY 让 title 命中排在前面、added_at 次优先，避免 FTS 的分词偏差。
    ///
    /// 全部用绑定参数传入查询串，绝不拼接进 SQL（防注入 / 防 FTS 语法误解析）。
    pub fn search(&self, query: &str, limit: usize, mode: &str) -> Vec<Track> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let limit = limit.clamp(1, 500);
        let fuzzy = mode.ne("exact"); // 未知值一律走 fuzzy 兜底

        if fuzzy {
            if q.chars().count() >= 3 {
                // 整体加双引号作为短语查询；内部双引号翻倍转义。
                let phrase = format!("\"{}\"", q.replace('"', "\"\""));
                let mut stmt = match self.conn.prepare(
                    "SELECT t.* FROM tracks_fts f
                     JOIN tracks t ON t.rowid = f.rowid
                     WHERE tracks_fts MATCH ?1
                     ORDER BY bm25(tracks_fts), t.added_at
                     LIMIT ?2",
                ) {
                    Ok(s) => s,
                    Err(_) => return Vec::new(),
                };
                let rows = match stmt.query_map(rusqlite::params![phrase, limit], row_to_track) {
                    Ok(rows) => rows,
                    Err(_) => return Vec::new(),
                };
                return rows.flatten().collect();
            }
            // 短词（<3 字符）trigram 无法 MATCH，用 LIKE 兜底。
        }

        // exact 模式（或 fuzzy 模式下短词兜底）→ LIKE COLLATE NOCASE
        let pattern = format!("%{q}%");
        let mut stmt = match self.conn.prepare(
            "SELECT * FROM tracks
             WHERE title LIKE ?1 COLLATE NOCASE
                OR album LIKE ?1 COLLATE NOCASE
                OR artists_json LIKE ?1 COLLATE NOCASE
             ORDER BY
                 CASE WHEN title LIKE ?1 COLLATE NOCASE THEN 0 ELSE 1 END,
                 CASE WHEN album LIKE ?1 COLLATE NOCASE THEN 0 ELSE 1 END,
                 added_at DESC
             LIMIT ?2",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map(rusqlite::params![pattern, limit], row_to_track) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        rows.flatten().collect()
    }

    pub fn get_track(&self, id: &str) -> Option<Track> {
        // 切歌事件链会高频按 id 取曲目；避免每次重新编译 SQL。
        let mut stmt = self
            .conn
            .prepare_cached("SELECT * FROM tracks WHERE id = ?1")
            .ok()?;
        stmt.query_row([id], row_to_track).ok()
    }

    /// 批量按 ID 取曲目（单次持锁 / 单次查询，滚动可见项解析用）。
    /// 分块以避开 SQLite 变量上限；返回 HashMap 供调用方按原顺序取用。
    pub fn get_tracks_batch(&self, ids: &[String]) -> std::collections::HashMap<String, Track> {
        use std::collections::HashMap;
        let mut out = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(800) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT * FROM tracks WHERE id IN ({placeholders})");
            let mut stmt = match self.conn.prepare(&sql) {
                Ok(stmt) => stmt,
                Err(_) => continue,
            };
            let params: Vec<&dyn rusqlite::ToSql> = chunk
                .iter()
                .map(|id| id as &dyn rusqlite::ToSql)
                .collect();
            let loaded = match stmt.query_map(params.as_slice(), row_to_track) {
                Ok(rows) => rows.flatten().collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            };
            for track in loaded {
                out.insert(track.id.clone(), track);
            }
        }
        out
    }

    /// 两阶段懒加载：返回所有尚未解析元数据的占位轨道（metadata_pending = 1）。
    /// 供后台补解析（backfill）与「播放时按需解析」流程使用。
    pub fn pending_tracks(&self) -> AppResult<Vec<Track>> {
        let sql = "SELECT * FROM tracks WHERE metadata_pending = 1 ORDER BY added_at, id";
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| AppError::Library(format!("准备占位曲目查询失败: {e}")))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| AppError::Library(format!("查询占位曲目失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 库内全部 CUE 分轨（后台补解析用）。
    ///
    /// 用途：判断某张整碟镜像是否已经被 CUE 拆成分轨（已入库且 cue 未变更时
    /// 无需重复解析，只把整碟占位移除即可），避免每次扫描都重解析全部 CUE。
    pub fn cue_tracks(&self) -> AppResult<Vec<Track>> {
        let sql = "SELECT * FROM tracks WHERE is_cue = 1 ORDER BY added_at, id";
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| AppError::Library(format!("准备 CUE 分轨查询失败: {e}")))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| AppError::Library(format!("查询 CUE 分轨失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 供跨设备交接匹配使用的全量曲目。
    ///
    /// 与 [`Self::tracks`] 的区别：**不做** CUE 整碟镜像过滤，也**不做**「同一首歌」
    /// 去重 —— 匹配要尽可能看到所有可播放条目（CUE / SACD 分轨、本地副本），
    /// 否则跨设备时会误报「本机未找到对应曲目」。
    pub fn tracks_for_matching(&self) -> AppResult<Vec<Track>> {
        let sql = "SELECT * FROM tracks ORDER BY added_at, id";
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| AppError::Library(format!("准备交接匹配查询失败: {e}")))?;
        let rows = stmt
            .query_map([], row_to_track)
            .map_err(|e| AppError::Library(format!("查询交接匹配曲目失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    // ——— 无网同步续播：曲目身份与指纹缓存（后台回填用） ———

    /// 取出尚未建立身份映射的曲目（供后台回填）。
    pub fn tracks_missing_identity(&self, limit: usize) -> Vec<Track> {
        let sql = "SELECT t.* FROM tracks t
                   LEFT JOIN track_identity ti ON ti.track_id = t.id
                   WHERE ti.track_id IS NULL
                   ORDER BY t.added_at, t.id LIMIT ?1";
        let mut stmt = match self.conn.prepare(sql) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map([limit as i64], row_to_track) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        rows.flatten().collect()
    }

    pub fn save_track_identity(
        &self,
        track_id: &str,
        canonical_id: &str,
        matched_by: &str,
        verified_at: i64,
    ) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO track_identity(track_id, canonical_id, matched_by, verified_at)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(track_id) DO UPDATE SET
                    canonical_id = excluded.canonical_id,
                    matched_by = excluded.matched_by,
                    verified_at = excluded.verified_at",
                rusqlite::params![track_id, canonical_id, matched_by, verified_at],
            )
            .map_err(|e| AppError::Library(format!("写入 track_identity 失败: {e}")))?;
        Ok(())
    }

    pub fn save_track_fingerprint(
        &self,
        track_id: &str,
        fingerprint: &str,
        updated_at: i64,
    ) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO track_fingerprint(track_id, fingerprint, updated_at)
                 VALUES(?1, ?2, ?3)
                 ON CONFLICT(track_id) DO UPDATE SET
                    fingerprint = excluded.fingerprint,
                    updated_at = excluded.updated_at",
                rusqlite::params![track_id, fingerprint, updated_at],
            )
            .map_err(|e| AppError::Library(format!("写入 track_fingerprint 失败: {e}")))?;
        Ok(())
    }

    // ——— 无网同步续播：播放次数统计（played_count / skip_count 四元组） ———

    /// 读单条播放统计（canonical_id 为跨设备弱键）。
    pub fn playback_stats(&self, canonical_id: &str) -> Option<PlaybackStats> {
        self.conn
            .query_row(
                "SELECT canonical_id, played_count, skip_count, updated_at
                 FROM track_playback_stats WHERE canonical_id = ?1",
                params![canonical_id],
                |row| {
                    Ok(PlaybackStats {
                        canonical_id: row.get(0)?,
                        played_count: row.get(1)?,
                        skip_count: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .ok()
    }

    /// 读全部播放统计（阶段 2 排序键 / 阶段 3 同步合并的输入）。
    pub fn all_playback_stats(&self) -> Vec<PlaybackStats> {
        let mut stmt = match self.conn.prepare(
            "SELECT canonical_id, played_count, skip_count, updated_at FROM track_playback_stats",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |row| {
            Ok(PlaybackStats {
                canonical_id: row.get(0)?,
                played_count: row.get(1)?,
                skip_count: row.get(2)?,
                updated_at: row.get(3)?,
            })
        });
        match rows {
            Ok(rows) => rows.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 整组 upsert 一条播放统计（不做字段级合并，由调用方用 merge_stats 决定取舍）。
    pub fn save_playback_stats(&self, stats: &PlaybackStats) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO track_playback_stats(canonical_id, played_count, skip_count, updated_at)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(canonical_id) DO UPDATE SET
                    played_count = excluded.played_count,
                    skip_count = excluded.skip_count,
                    updated_at = excluded.updated_at",
                params![
                    stats.canonical_id,
                    stats.played_count,
                    stats.skip_count,
                    stats.updated_at
                ],
            )
            .map_err(|e| AppError::Library(format!("写入播放统计失败: {e}")))?;
        Ok(())
    }

    /// 合并一组远端统计：同 canonical_id 取 updated_at 较新者整组覆盖（纯函数 merge_stats）。
    /// 返回实际写入条数；不删除本地独有条目。
    pub fn merge_playback_stats(&mut self, remote: &[PlaybackStats]) -> AppResult<usize> {
        let mut written = 0usize;
        for incoming in remote {
            let local = self.playback_stats(&incoming.canonical_id);
            if let Some(merged) =
                super::playback_stats::merge_stats(local.as_ref(), Some(incoming))
            {
                self.save_playback_stats(&merged)?;
                written += 1;
            }
        }
        Ok(written)
    }

    // ——— 无网同步续播：已配对设备 ———

    pub fn sync_pairings(&self) -> AppResult<Vec<SyncPairingRecord>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT device_id, name, public_key, paired_at
             FROM sync_pairings ORDER BY paired_at DESC",
            )
            .map_err(|e| AppError::Library(format!("准备同步配对查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncPairingRecord {
                    device_id: row.get(0)?,
                    name: row.get(1)?,
                    public_key: row.get(2)?,
                    paired_at: row.get(3)?,
                })
            })
            .map_err(|e| AppError::Library(format!("查询同步配对失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    pub fn sync_save_pairing(&mut self, record: &SyncPairingRecord) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO sync_pairings(device_id, name, public_key, paired_at)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(device_id) DO UPDATE SET
                    name = excluded.name,
                    public_key = excluded.public_key,
                    paired_at = excluded.paired_at",
                params![
                    record.device_id,
                    record.name,
                    record.public_key,
                    record.paired_at
                ],
            )
            .map_err(|e| AppError::Library(format!("保存同步配对失败: {e}")))?;
        Ok(())
    }

    pub fn sync_remove_pairing(&mut self, device_id: &str) -> AppResult<()> {
        self.conn
            .execute("DELETE FROM sync_pairings WHERE device_id = ?1", [device_id])
            .map_err(|e| AppError::Library(format!("删除同步配对失败: {e}")))?;
        Ok(())
    }

    // ——— 无网同步续播：最近发现的设备 ———

    fn sync_peer_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncPeerRecord> {
        Ok(SyncPeerRecord {
            device_id: row.get(0)?,
            name: row.get(1)?,
            public_key: row.get(2)?,
            tcp_port: row.get::<_, i64>(3)? as u16,
            last_seen: row.get(4)?,
            address: row.get(5).unwrap_or_default(),
        })
    }

    pub fn sync_peers(&self) -> AppResult<Vec<SyncPeerRecord>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT device_id, name, public_key, tcp_port, last_seen, address
             FROM sync_peers ORDER BY last_seen DESC",
            )
            .map_err(|e| AppError::Library(format!("准备同步设备查询失败: {e}")))?;
        let rows = stmt
            .query_map([], Self::sync_peer_from_row)
            .map_err(|e| AppError::Library(format!("查询同步设备失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 按设备 ID 取单条记忆记录：重启后发现广播不通时，`connect_peer`
    /// 按它的 `address` 回退直连（类蓝牙「已配对设备自动回连」）。
    pub fn sync_peer(&self, device_id: &str) -> Option<SyncPeerRecord> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT device_id, name, public_key, tcp_port, last_seen, address
                 FROM sync_peers WHERE device_id = ?1",
            )
            .ok()?;
        let mut rows = stmt
            .query_map([device_id], Self::sync_peer_from_row)
            .ok()?;
        rows.next().and_then(|row| row.ok())
    }

    pub fn sync_save_peer(&mut self, record: &SyncPeerRecord) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO sync_peers(device_id, name, public_key, tcp_port, last_seen, address)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(device_id) DO UPDATE SET
                    name = excluded.name,
                    public_key = excluded.public_key,
                    tcp_port = excluded.tcp_port,
                    last_seen = excluded.last_seen,
                    address = CASE
                        WHEN excluded.address != '' THEN excluded.address
                        ELSE sync_peers.address
                    END",
                params![
                    record.device_id,
                    record.name,
                    record.public_key,
                    record.tcp_port as i64,
                    record.last_seen,
                    record.address
                ],
            )
            .map_err(|e| AppError::Library(format!("保存同步设备失败: {e}")))?;
        Ok(())
    }

    // ——— 无网同步续播：播放事件 ———

    /// 打开一条播放事件（开始播放时调用）。
    pub fn open_play_event(
        &mut self,
        event_id: &str,
        track_id: &str,
        context_key: &str,
        started_at: i64,
        bypass: bool,
    ) -> AppResult<()> {
        self.conn
            .execute(
                "INSERT INTO play_events(event_id, track_id, context_key, started_at, bypass)
                 VALUES(?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(event_id) DO UPDATE SET
                    track_id = excluded.track_id,
                    context_key = excluded.context_key,
                    started_at = excluded.started_at,
                    bypass = excluded.bypass",
                params![event_id, track_id, context_key, started_at, bypass as i64],
            )
            .map_err(|e| AppError::Library(format!("写入播放事件失败: {e}")))?;
        Ok(())
    }

    /// 收口一条播放事件（播完 / 切歌 / 停止时调用）。
    pub fn close_play_event(
        &mut self,
        event_id: &str,
        ended_at: i64,
        played_ms: u64,
        completed: bool,
    ) -> AppResult<()> {
        self.conn
            .execute(
                "UPDATE play_events
                 SET ended_at = ?2, played_ms = ?3, completed = ?4
                 WHERE event_id = ?1",
                params![event_id, ended_at, played_ms as i64, completed as i64],
            )
            .map_err(|e| AppError::Library(format!("收口播放事件失败: {e}")))?;
        Ok(())
    }

    fn play_events_since(&self, sql: &str, key: &str, since: i64) -> AppResult<Vec<PlayEvent>> {
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| AppError::Library(format!("准备播放事件查询失败: {e}")))?;
        let rows = stmt
            .query_map(params![key, since], |row| {
                Ok(PlayEvent {
                    track_id: row.get(0)?,
                    context_key: row.get(1)?,
                    ended_at: row.get(2)?,
                    played_ms: row.get::<_, i64>(3)?.max(0) as u64,
                    completed: row.get::<_, i64>(4)? != 0,
                    bypass: row.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(|e| AppError::Library(format!("查询播放事件失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 某上下文在 `since` 之后收口的播放事件（上下文隔离作用域用）。
    pub fn play_events_in_context(&self, context_key: &str, since: i64) -> AppResult<Vec<PlayEvent>> {
        self.play_events_since(
            "SELECT track_id, context_key, ended_at, played_ms, completed, bypass
             FROM play_events
             WHERE context_key = ?1 AND ended_at IS NOT NULL AND ended_at >= ?2",
            context_key,
            since,
        )
    }

    /// 全部上下文在 `since` 之后收口的播放事件（全局作用域用）。
    pub fn play_events_all_contexts(&self, since: i64) -> AppResult<Vec<PlayEvent>> {
        self.play_events_since(
            "SELECT track_id, context_key, ended_at, played_ms, completed, bypass
             FROM play_events
             WHERE context_key <> ?1 AND ended_at IS NOT NULL AND ended_at >= ?2",
            "",
            since,
        )
    }

    /// 某曲目的最近播放事件（最多 `limit` 条，按结束时间倒序）。
    pub fn play_events_for_track(&self, track_id: &str, limit: i64) -> AppResult<Vec<PlayEvent>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT track_id, context_key, ended_at, played_ms, completed, bypass
             FROM play_events WHERE track_id = ?1
             ORDER BY ended_at DESC LIMIT ?2",
            )
            .map_err(|e| AppError::Library(format!("准备曲目播放事件查询失败: {e}")))?;
        let rows = stmt
            .query_map(params![track_id, limit], |row| {
                Ok(PlayEvent {
                    track_id: row.get(0)?,
                    context_key: row.get(1)?,
                    ended_at: row.get(2)?,
                    played_ms: row.get::<_, i64>(3)?.max(0) as u64,
                    completed: row.get::<_, i64>(4)? != 0,
                    bypass: row.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(|e| AppError::Library(format!("查询曲目播放事件失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 裁剪超过保留期的播放事件，返回删除条数。
    pub fn prune_play_events(&mut self, retention_days: i64) -> AppResult<usize> {
        let cutoff = chrono::Utc::now().timestamp_millis() - retention_days * 86_400_000;
        let deleted = self
            .conn
            .execute(
                "DELETE FROM play_events
                 WHERE (ended_at IS NOT NULL AND ended_at < ?1)
                    OR (ended_at IS NULL AND started_at < ?1)",
                [cutoff],
            )
            .map_err(|e| AppError::Library(format!("裁剪播放事件失败: {e}")))?;
        Ok(deleted)
    }

    /// 已播放曲目的 canonical_id 列表（用于同步续播交集过滤）。
    ///
    /// 只统计已收口（`ended_at IS NOT NULL`）的播放事件，取过去 `retention_days` 天内的记录，
    /// 关联 `track_identity` 取 `canonical_id`，去重后返回。
    pub fn played_track_canonical_ids(&self, retention_days: i64) -> Vec<String> {
        let cutoff = chrono::Utc::now().timestamp_millis() - retention_days * 86_400_000;
        let mut stmt = match self.conn.prepare(
            "SELECT DISTINCT ti.canonical_id
             FROM play_events pe
             JOIN track_identity ti ON ti.track_id = pe.track_id
             WHERE pe.ended_at IS NOT NULL
               AND pe.ended_at >= ?1
               AND ti.canonical_id IS NOT NULL
               AND ti.canonical_id <> ''",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map(params![cutoff], |row| row.get::<_, String>(0)) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        rows.flatten().collect()
    }

    /// 读取曲目已缓存的响度分析结果 `(lufs, lra, peak_db)`。
    pub fn get_loudness(&self, id: &str) -> Option<(f32, f32, Option<f32>)> {
        self.conn
            .query_row(
                "SELECT lufs, lra, peak_db FROM track_loudness WHERE track_id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, f64>(0)? as f32,
                        row.get::<_, f64>(1)? as f32,
                        row.get::<_, Option<f64>>(2)?.map(|v| v as f32),
                    ))
                },
            )
            .ok()
    }

    /// 写入（覆盖）曲目响度分析结果。
    pub fn set_loudness(
        &mut self,
        id: &str,
        lufs: f32,
        lra: f32,
        peak_db: Option<f32>,
    ) -> AppResult<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.conn
            .execute(
                "INSERT INTO track_loudness (track_id, lufs, lra, peak_db, analyzed_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(track_id) DO UPDATE SET \
                   lufs = excluded.lufs, lra = excluded.lra, \
                   peak_db = excluded.peak_db, analyzed_at = excluded.analyzed_at",
                params![id, lufs as f64, lra as f64, peak_db.map(|v| v as f64), now],
            )
            .map_err(|e| AppError::Library(format!("写入响度分析结果失败: {e}")))?;
        Ok(())
    }

    /// 更新单曲 ReplayGain 增益（后台分析完成后写回；None 表示无数据则置空）
    pub fn update_replaygain(
        &mut self,
        id: &str,
        gain_db: Option<f32>,
        peak: Option<f32>,
    ) -> AppResult<()> {
        self.conn
            .execute(
                "UPDATE tracks SET replaygain_db = ?1, replaygain_peak = ?2 WHERE id = ?3",
                params![gain_db.map(|v| v as f64), peak.map(|v| v as f64), id],
            )
            .map_err(|e| AppError::Library(format!("写入 ReplayGain 增益失败: {e}")))?;
        Ok(())
    }

    /// 响度分析覆盖率：`(已分析曲目数, 可分析曲目总数)`。
    ///
    /// 「已分析」= `replaygain_db` / `replaygain_peak` 齐备（内嵌标签或后台分析写回）。
    /// 只统计**普通轨**：CUE / SACD 虚拟轨与 ISO 占位共享同一份音频，单独分析既
    /// 重复又无意义，计入总数会让覆盖率永远到不了 100%。
    pub fn replaygain_coverage(&self) -> (i64, i64) {
        let total: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM tracks \
                 WHERE is_cue = 0 AND is_sacd = 0 AND iso_placeholder = 0 \
                   AND file_path IS NOT NULL AND file_path <> ''",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let analyzed: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM tracks \
                 WHERE is_cue = 0 AND is_sacd = 0 AND iso_placeholder = 0 \
                   AND file_path IS NOT NULL AND file_path <> '' \
                   AND replaygain_db IS NOT NULL AND replaygain_peak IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        (analyzed, total)
    }

    /// 已分析曲目增益的中位数（dB）；无任何已分析曲目时返回 None。
    ///
    /// 供播放侧给「无标签且未分析」的曲目做临时兜底增益（见
    /// [`crate::replaygain::median_gain_db`]），避免冷启动期音量忽大忽小。
    pub fn replaygain_median_db(&self) -> Option<f32> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT replaygain_db FROM tracks \
                 WHERE replaygain_db IS NOT NULL AND replaygain_peak IS NOT NULL \
                 LIMIT 20000",
            )
            .ok()?;
        let values: Vec<f32> = stmt
            .query_map([], |row| row.get::<_, f64>(0))
            .ok()?
            .flatten()
            .map(|v| v as f32)
            .collect();
        crate::replaygain::median_gain_db(&values)
    }

    /// 待分析响度的曲目 `(id, file_path)`：普通轨且增益 / 峰值均缺失。
    ///
    /// `limit` 约束单批数量，避免一次性把上万首塞进内存；调用方按批循环。
    pub fn tracks_missing_replaygain(&self, limit: usize) -> Vec<(String, String)> {
        let mut stmt = match self.conn.prepare(
            "SELECT id, file_path FROM tracks \
             WHERE is_cue = 0 AND is_sacd = 0 AND iso_placeholder = 0 \
               AND file_path IS NOT NULL AND file_path <> '' \
               AND (replaygain_db IS NULL OR replaygain_peak IS NULL) \
             ORDER BY id LIMIT ?1",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        rows.flatten().collect()
    }

    /// 待「强制重新分析」的曲目 `(id, file_path)`：**不看**现有增益，覆盖内嵌标签值。
    ///
    /// 与 [`Self::tracks_missing_replaygain`] 的区别：那个只挑「没有数据」的曲目，
    /// 因此扫描时从文件内嵌 ReplayGain 标签写入的值永远不会被自算 EBU R128 值覆盖，
    /// 标签值（常来自第三方工具、参考响度各异）与自算值混源，是车机音量忽大忽小的
    /// 主要残留原因。本方法把**全部普通轨**纳入候选，分析后统一写回自算增益。
    ///
    /// 排序保证反复调用能**持续向前推进**：先处理从未分析过（无 `track_loudness`
    /// 行）的曲目，再按 `analyzed_at` 由旧到新，最后按 id 兜底。这样「重新分析全部」
    /// 不会被同一批头部曲目反复占用配额，用户每点一次都覆盖到新的一批。
    pub fn tracks_reanalyze_candidates(&self, limit: usize) -> Vec<(String, String)> {
        let mut stmt = match self.conn.prepare(
            "SELECT t.id, t.file_path FROM tracks t \
             LEFT JOIN track_loudness l ON l.track_id = t.id \
             WHERE t.is_cue = 0 AND t.is_sacd = 0 AND t.iso_placeholder = 0 \
               AND t.file_path IS NOT NULL AND t.file_path <> '' \
             ORDER BY (l.analyzed_at IS NULL) DESC, l.analyzed_at ASC, t.id ASC \
             LIMIT ?1",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = match stmt.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        rows.flatten().collect()
    }

    /// 设置用户星级评分（0~5；None 清除评分）。与收藏类似，仅写 DB，
    /// 重扫（upsert_track 不含 rating 列）不会擦掉用户评分。
    pub fn set_rating(&mut self, id: &str, rating: Option<u8>) -> AppResult<()> {
        let value = rating.map(|v| v.clamp(0, 5) as i64);
        self.conn
            .execute(
                "UPDATE tracks SET rating = ?1 WHERE id = ?2",
                params![value, id],
            )
            .map_err(|e| AppError::Library(format!("写入评分失败: {e}")))?;
        Ok(())
    }

    /// 标签编辑器：把用户编辑的字段同时写入 tracks 与 track_overrides。
    /// 只接受普通轨——CUE / SACD 虚拟轨指向共享音频 / ISO，编辑会造成多轨不一致。
    pub fn update_track_tags(
        &mut self,
        id: &str,
        patch: &TagPatch,
        fields: &[String],
    ) -> AppResult<()> {
        let mut next = self
            .get_track(id)
            .ok_or_else(|| AppError::Library(format!("曲目不存在: {id}")))?;
        if next.is_cue || next.is_sacd {
            return Err(AppError::Library("虚拟轨（CUE/SACD）不可编辑标签".into()));
        }
        for field in fields {
            match field.as_str() {
                "title" => next.title = patch.title.clone().unwrap_or_default(),
                "artists" => next.artists = patch.artists.clone().unwrap_or_default(),
                "album" => next.album = patch.album.clone().unwrap_or_default(),
                "genre" => next.genre = patch.genre.clone(),
                "composer" => next.composer = patch.composer.clone(),
                "discNumber" => next.disc_number = patch.disc_number,
                "trackNumber" => next.track_number = patch.track_number,
                "year" => next.year = patch.year,
                _ => {}
            }
        }
        let album_id = album_id_of(&next.album, next.artists.first().map(String::as_str).unwrap_or(""));
        let artists_json = serde_json::to_string(&next.artists).unwrap_or_else(|_| "[]".into());

        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启标签编辑事务失败: {e}")))?;
        tx.execute(
            "UPDATE tracks SET title=?1, album=?2, album_id=?3, genre=?4, composer=?5, \
             disc_number=?6, track_number=?7, year=?8, artists_json=?9 WHERE id=?10",
            params![
                next.title,
                next.album,
                album_id,
                next.genre,
                next.composer,
                next.disc_number.map(|v| v as i64),
                next.track_number.map(|v| v as i64),
                next.year.map(|v| v as i64),
                artists_json,
                id,
            ],
        )
        .map_err(|e| AppError::Library(format!("写入标签字段失败: {e}")))?;
        tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [id])
            .map_err(|e| AppError::Library(format!("清理艺术家关联失败: {e}")))?;
        {
            let mut artist_stmt = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO track_artists(track_id, artist, position) VALUES(?1, ?2, ?3)",
                )
                .map_err(|e| AppError::Library(format!("准备艺术家关联失败: {e}")))?;
            for (position, artist) in next.artists.iter().enumerate() {
                artist_stmt
                    .execute(params![id, artist, position as i64])
                    .map_err(|e| AppError::Library(format!("写入艺术家关联失败: {e}")))?;
            }
        }
        {
            let mut ov_stmt = tx
                .prepare_cached(
                    "INSERT INTO track_overrides(track_id, field, value) VALUES(?1, ?2, ?3) \
                     ON CONFLICT(track_id, field) DO UPDATE SET value = excluded.value",
                )
                .map_err(|e| AppError::Library(format!("准备标签覆盖写入失败: {e}")))?;
            for field in fields {
                let value = match field.as_str() {
                    "title" => serde_json::to_string(&next.title),
                    "artists" => serde_json::to_string(&next.artists),
                    "album" => serde_json::to_string(&next.album),
                    "genre" => serde_json::to_string(&next.genre),
                    "composer" => serde_json::to_string(&next.composer),
                    "discNumber" => serde_json::to_string(&next.disc_number),
                    "trackNumber" => serde_json::to_string(&next.track_number),
                    "year" => serde_json::to_string(&next.year),
                    _ => continue,
                }
                .unwrap_or_else(|_| "null".into());
                ov_stmt
                    .execute(params![id, field, value])
                    .map_err(|e| AppError::Library(format!("写入标签覆盖失败: {e}")))?;
            }
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交标签编辑事务失败: {e}")))?;
        Ok(())
    }

    /// 移除指定字段的用户覆盖（「恢复为文件标签」第一步）。
    pub fn clear_track_overrides(&mut self, id: &str, fields: &[String]) -> AppResult<()> {
        if fields.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启恢复标签事务失败: {e}")))?;
        {
            let mut stmt = tx
                .prepare_cached("DELETE FROM track_overrides WHERE track_id = ?1 AND field = ?2")
                .map_err(|e| AppError::Library(format!("准备恢复标签语句失败: {e}")))?;
            for field in fields {
                stmt.execute(params![id, field])
                    .map_err(|e| AppError::Library(format!("恢复标签字段失败: {e}")))?;
            }
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交恢复标签事务失败: {e}")))?;
        Ok(())
    }

    /// 批量把曲目绑定到新文件路径（重命名后保持原 id，保住收藏/评分/历史/歌单）。
    pub fn rebind_track_paths(&mut self, pairs: &[(String, String)]) -> AppResult<usize> {
        if pairs.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启路径更新事务失败: {e}")))?;
        let mut updated = 0usize;
        {
            let mut stmt = tx
                .prepare_cached("UPDATE tracks SET file_path = ?1 WHERE id = ?2")
                .map_err(|e| AppError::Library(format!("准备路径更新语句失败: {e}")))?;
            for (id, new_path) in pairs {
                updated += stmt
                    .execute(params![new_path, id])
                    .map_err(|e| AppError::Library(format!("更新曲目路径失败: {e}")))?;
            }
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交路径更新事务失败: {e}")))?;
        Ok(updated)
    }

    /// 专辑（含 CUE 分轨专辑）下全部曲目，按音轨号升序
    /// 库内所有 SACD ISO 路径（去重；启动期时长校正用）
    pub fn sacd_iso_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT DISTINCT file_path FROM tracks WHERE is_sacd = 1 ORDER BY file_path")
        else {
            return out;
        };
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
            out.extend(rows.flatten());
        }
        out
    }

    /// 指定 ISO 在库内的 SACD 分轨 `(id, duration)`（含 5.1 区，启动期时长校正用）
    pub fn sacd_tracks_of_file(&self, file_path: &str) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, duration FROM tracks \
             WHERE file_path = ?1 COLLATE NOCASE AND is_sacd = 1",
        ) else {
            return out;
        };
        if let Ok(rows) = stmt.query_map([file_path], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
        }) {
            out.extend(rows.flatten());
        }
        out
    }

    /// 批量更新曲目时长（秒），返回实际更新条数。
    ///
    /// 仅改 duration，不触碰 added_at / 收藏 / 歌单引用，也不重建艺术家关联。
    pub fn update_durations(&mut self, items: &[(String, f64)]) -> AppResult<usize> {
        if items.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启时长更新事务失败: {e}")))?;
        let mut updated = 0usize;
        for (id, duration) in items {
            updated += tx
                .execute(
                    "UPDATE tracks SET duration = ?1 WHERE id = ?2",
                    params![duration, id],
                )
                .map_err(|e| AppError::Library(format!("更新曲目时长失败: {e}")))?;
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交时长更新失败: {e}")))?;
        Ok(updated)
    }

    pub fn tracks_of_album(&self, album_id: &str) -> AppResult<Vec<Track>> {
        let sql = format!(
            "{}
             SELECT v.* FROM _vk v
             LEFT JOIN _vdup d ON d.id = v.id
             WHERE v.album_id = ?1 AND {} AND {}
             ORDER BY COALESCE(v.track_number, 2147483647), v.id",
            visible_cte(true),
            cue_cond_visible(),
            song_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备专辑曲目查询失败: {e}")))?;
        let rows = stmt
            .query_map([album_id], row_to_track)
            .map_err(|e| AppError::Library(format!("查询专辑曲目失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 艺术家参与（任一阵位）的全部曲目，与前端 artists.includes 口径一致
    pub fn tracks_of_artist(&self, artist: &str) -> AppResult<Vec<Track>> {
        let sql = format!(
            "{}
             SELECT v.* FROM _vk v
             JOIN track_artists ta ON ta.track_id = v.id
             LEFT JOIN _vdup d ON d.id = v.id
             WHERE ta.artist = ?1 AND {} AND {}
             ORDER BY v.album, COALESCE(v.track_number, 2147483647), v.id",
            visible_cte(true),
            cue_cond_visible(),
            song_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备艺术家曲目查询失败: {e}")))?;
        let rows = stmt
            .query_map([artist], row_to_track)
            .map_err(|e| AppError::Library(format!("查询艺术家曲目失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    ///
    /// 分组封面候选曲目（封面聚合命令用）：
    /// 扫描期确认带内嵌封面的优先，其次音轨号升序，上限 30 首。
    pub fn cover_candidates_of_album(&self, album_id: &str, limit: usize) -> AppResult<Vec<Track>> {
        let sql = format!(
            "{}
             SELECT v.* FROM _vk v
             WHERE v.album_id = ?1 AND {}
             ORDER BY v.has_cover DESC, COALESCE(v.track_number, 2147483647), v.id
             LIMIT ?2",
            visible_cte(false),
            cue_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备专辑封面候选查询失败: {e}")))?;
        let rows = stmt
            .query_map(params![album_id, limit as i64], row_to_track)
            .map_err(|e| AppError::Library(format!("查询专辑封面候选失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    pub fn cover_candidates_of_artist(&self, artist: &str, limit: usize) -> AppResult<Vec<Track>> {
        let sql = format!(
            "{}
             SELECT DISTINCT v.* FROM _vk v
             JOIN track_artists ta ON ta.track_id = v.id
             WHERE ta.artist = ?1 AND {}
             ORDER BY v.has_cover DESC, COALESCE(v.track_number, 2147483647), v.id
             LIMIT ?2",
            visible_cte(false),
            cue_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备艺术家封面候选查询失败: {e}")))?;
        let rows = stmt
            .query_map(params![artist, limit as i64], row_to_track)
            .map_err(|e| AppError::Library(format!("查询艺术家封面候选失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 增量扫描基线：(id, file_path, modified_at, metadata_pending)
    ///
    /// `metadata_pending` 供扫描判定：占位（未解析）条目即使 mtime 未变也要重新解析，
    /// 避免历史遗留的 0:00 占位因「mtime 未变被跳过」而永远拿不到真实时长。
    pub fn scan_snapshot(&self) -> AppResult<Vec<(String, String, Option<String>, i64, bool)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, file_path, cue_source, modified_at, metadata_pending FROM tracks")
            .map_err(|e| AppError::Library(format!("准备扫描基线查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)? != 0,
                ))
            })
            .map_err(|e| AppError::Library(format!("查询扫描基线失败: {e}")))?;
        Ok(rows.flatten().collect())
}

/// 扫描根目录指纹清单（`meta.scan_roots_mtime`）的键名。
///
/// 记录「各扫描根目录路径 + 根目录自身 mtime」，用于「未变更则跳过扫描」优化：
/// 下次扫描时若所有根目录 mtime 都与上次一致，说明自上次扫描以来未增删改名，
/// 可直接复用曲库 DB（已含完整解析/解码信息），免去整棵目录树的遍历与逐文件解析。
const META_SCAN_ROOTS: &str = "scan_roots_mtime";

/// 持久化本次扫描的根目录指纹（路径 + 根目录 mtime）。
pub fn save_scan_roots(&self, roots: &[(String, i64)]) -> AppResult<()> {
    let json = serde_json::to_string(roots)
        .map_err(|e| AppError::Library(format!("序列化扫描根清单失败: {e}")))?;
    db::set_meta(&self.conn, Self::META_SCAN_ROOTS, &json)
}

/// 读取上次扫描的根目录指纹；无记录（首次扫描 / 库被清空）返回 `None`。
pub fn load_scan_roots(&self) -> Option<Vec<(String, i64)>> {
    db::get_meta(&self.conn, Self::META_SCAN_ROOTS).and_then(|s| serde_json::from_str(&s).ok())
}

    ///
    /// 应用一次增量扫描结果（单事务）：
    ///  - upserts：新增或文件已变更曲目（added_at 保留旧值，modified_at 刷新）；
    ///  - removed_ids：磁盘已不存在的曲目，同步清理收藏/最近播放/歌单引用。
    pub fn apply_scan(&mut self, upserts: &[Track], removed_ids: &[String]) -> AppResult<()> {
        if cfg!(debug_assertions) {
            eprintln!(
                "[scan-debug] apply_scan: upserts={} removed_ids={}",
                upserts.len(),
                removed_ids.len()
            );
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启扫描事务失败: {e}")))?;

        for track in upserts {
            upsert_track(&tx, track)?;
        }

        for id in removed_ids {
            tx.execute("DELETE FROM tracks WHERE id = ?1", [id])
                .map_err(|e| AppError::Library(format!("删除失效曲目失败: {e}")))?;
            cascade_remove_track(&tx, id)?;
        }

        let now = chrono::Utc::now().timestamp().to_string();
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('last_scan_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [&now],
        )
        .map_err(|e| AppError::Library(format!("写入扫描时间失败: {e}")))?;

        tx.commit()
            .map_err(|e| AppError::Library(format!("提交扫描事务失败: {e}")))?;
        Ok(())
    }

    pub fn stats(&self) -> LibraryStats {
        // 统计口径与列表一致：排除被 CUE 分轨引用的整碟大文件、SACD 5.1 轨，
        // 以及跨目录的同一首歌重复副本（格式不同则不算重复，仍计入）
        let multich_cond = not_sacd_multich("v");
        let sql = format!(
            "{}
             SELECT COUNT(*), COALESCE(SUM(v.duration), 0.0),
                               COUNT(DISTINCT v.album_id) FROM _vk v
             LEFT JOIN _vdup d ON d.id = v.id
              WHERE {} AND {} AND {}",
            visible_cte(true),
            cue_cond_visible(),
            multich_cond,
            song_cond_visible()
        );
        let (track_count, total_duration, album_count) = self
            .conn
            .query_row(&sql, [], |row| {
                Ok((
                    row.get::<_, i64>(0)? as u32,
                    row.get::<_, f64>(1)?,
                    row.get::<_, i64>(2)? as u32,
                ))
            })
            .unwrap_or((0, 0.0, 0));
        let artist_count_sql = format!(
            "{}
             SELECT COUNT(DISTINCT ta.artist) FROM track_artists ta
             JOIN _vk v ON v.id = ta.track_id
             LEFT JOIN _vdup d ON d.id = v.id
                  WHERE {} AND {} AND {}",
            visible_cte(true),
            cue_cond_visible(),
            multich_cond,
            song_cond_visible()
        );
        let artist_count = self
            .conn
            .query_row(&artist_count_sql, [], |row| row.get::<_, i64>(0))
            .unwrap_or(0) as u32;
        let last_scan_at = db::get_meta(&self.conn, "last_scan_at")
            .and_then(|value| value.parse::<i64>().ok());

        LibraryStats {
            track_count,
            album_count,
            artist_count,
            total_duration,
            last_scan_at,
        }
    }

    /// 一次查询返回全部聚合数据（专辑 / CUE / SACD / 艺术家 / 统计）。
    /// 前端 `refreshAggregates()` 改为调用单一命令，避免 5 次独立 IPC
    /// 在大曲库下重复执行相似的去重 SQL。
    pub fn aggregates(&self) -> AppResult<LibraryAggregates> {
        Ok(LibraryAggregates {
            albums: self.albums()?,
            cue_albums: self.cue_albums()?,
            sacd_albums: self.sacd_albums()?,
            artists: self.artists()?,
            stats: self.stats(),
        })
    }

    /// 按专辑聚合：每组取音轨号最小者为代表（artists/year）。
    /// `cue_only = true` 时只返回 CUE 分轨专辑，否则只返回普通专辑，
    /// 二者互不重叠（由 tracks.is_cue 区分）。
    /// 专辑聚合模式：normal=普通专辑（排除 CUE / SACD 虚拟专辑），
    /// cue=CUE 分轨专辑，sacd=SACD ISO 分轨专辑（三者互不重叠）。
    fn albums_filtered(&self, mode: &str) -> AppResult<Vec<Album>> {
        // normal 模式额外排除「被 CUE 分轨引用的整碟大文件」所在专辑，
        // 避免同一张碟既出现在分轨专辑页、又以整碟形式出现在普通专辑页。
        // 同一首歌跨目录重复副本只计一次（格式不同则都计）
        let head = match mode {
            "cue" => "WITH base AS (
                SELECT t.* FROM tracks t
                WHERE t.album_id IS NOT NULL AND t.is_cue = 1
            ),".to_string(),
            // SACD 专辑页的曲目数按立体声区统计（与详情页默认版本一致）；
            // 5.1 环绕轨在详情页切换查看，不作为独立曲目重复计数
            "sacd" => format!(
                "WITH base AS (
                SELECT t.* FROM tracks t
                WHERE t.album_id IS NOT NULL AND t.is_sacd = 1 AND {}
            ),",
                not_sacd_multich("t")
            ),
            _ => format!(
                "{}, base AS (
                SELECT v.* FROM _vk v
                LEFT JOIN _vdup d ON d.id = v.id
                WHERE v.album_id IS NOT NULL AND v.is_cue = 0 AND v.is_sacd = 0 AND {} AND {}
            ),",
                visible_cte(true),
                cue_cond_visible(),
                song_cond_visible()
            ),
        };
        let sql = format!(
            r#"
            {head}
            ranked AS (
                SELECT
                    album_id, album, artists_json, year, is_cue, is_sacd,
                    ROW_NUMBER() OVER (
                        PARTITION BY album_id
                        ORDER BY COALESCE(track_number, 2147483647), id
                    ) AS rn,
                    COUNT(*)     OVER (PARTITION BY album_id) AS tc,
                    MAX(has_cover) OVER (PARTITION BY album_id) AS hc
                FROM base
            )
            SELECT album_id, album, artists_json, year, is_cue, is_sacd, tc, hc
            FROM ranked
            WHERE rn = 1
            ORDER BY album
            "#
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备专辑聚合查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let name: String = row.get(1)?;
                let artists_json: String = row.get(2)?;
                let year: Option<i64> = row.get(3)?;
                let is_cue: i64 = row.get(4)?;
                let is_sacd: i64 = row.get(5)?;
                let track_count: i64 = row.get(6)?;
                let has_cover: i64 = row.get(7)?;
                let artists = serde_json::from_str::<Vec<String>>(&artists_json).unwrap_or_default();
                Ok(Album {
                    id,
                    name,
                    artists,
                    year: year.map(|y| y as u32),
                    track_count: track_count as u32,
                    has_cover: has_cover != 0,
                    is_cue: is_cue != 0,
                    is_sacd: is_sacd != 0,
                })
            })
            .map_err(|e| AppError::Library(format!("查询专辑聚合失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    /// 普通专辑（不含 CUE / SACD 分轨专辑；虚拟专辑由独立入口承载）
    pub fn albums(&self) -> AppResult<Vec<Album>> {
        self.albums_filtered("normal")
    }

    /// CUE 分轨专辑（整盘镜像拆出的虚拟专辑）
    pub fn cue_albums(&self) -> AppResult<Vec<Album>> {
        self.albums_filtered("cue")
    }

    /// SACD ISO 分轨专辑（整张 ISO 拆出的虚拟多轨专辑）
    pub fn sacd_albums(&self) -> AppResult<Vec<Album>> {
        self.albums_filtered("sacd")
    }

    /// 按艺术家聚合（曲目数 / 去重专辑数）
    pub fn artists(&self) -> AppResult<Vec<Artist>> {
        let multich_cond = not_sacd_multich("v");
        let sql = format!(
            r#"
            {}
            SELECT ta.artist,
                   COUNT(DISTINCT ta.track_id) AS track_count,
                   COUNT(DISTINCT v.album_id)  AS album_count
            FROM track_artists ta
            JOIN _vk v ON v.id = ta.track_id
            LEFT JOIN _vdup d ON d.id = v.id
                WHERE {} AND {} AND {}
            GROUP BY ta.artist
            ORDER BY ta.artist
        "#,
            visible_cte(true),
            cue_cond_visible(),
            multich_cond,
            song_cond_visible()
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| AppError::Library(format!("准备艺术家聚合查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                let name: String = row.get(0)?;
                let track_count: i64 = row.get(1)?;
                let album_count: i64 = row.get(2)?;
                Ok(Artist {
                    id: format!("artist:{}", name),
                    name,
                    album_count: album_count as u32,
                    track_count: track_count as u32,
                })
            })
            .map_err(|e| AppError::Library(format!("查询艺术家聚合失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    // ---- 收藏 ----

    pub fn favorite_ids(&self) -> AppResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT track_id FROM favorites ORDER BY added_at")
            .map_err(|e| AppError::Library(format!("准备收藏查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| AppError::Library(format!("查询收藏失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    pub fn set_favorite(&mut self, track_id: &str, favorite: bool) -> AppResult<()> {
        if favorite {
            self.conn.execute(
                "INSERT OR IGNORE INTO favorites(track_id, added_at) VALUES(?1, ?2)",
                params![track_id, chrono::Utc::now().timestamp()],
            )
        } else {
            self.conn
                .execute("DELETE FROM favorites WHERE track_id = ?1", [track_id])
        }
        .map_err(|e| AppError::Library(format!("写入收藏失败: {e}")))?;
        Ok(())
    }

    /// 批量设置收藏（单事务 + 复用 prepared statement），供多选收藏一次 IPC 完成。
    pub fn set_favorites(&mut self, track_ids: &[String], favorite: bool) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启收藏事务失败: {e}")))?;
        let now = chrono::Utc::now().timestamp();
        if favorite {
            let mut stmt = tx
                .prepare_cached("INSERT OR IGNORE INTO favorites(track_id, added_at) VALUES(?1, ?2)")
                .map_err(|e| AppError::Library(format!("准备收藏语句失败: {e}")))?;
            for id in track_ids {
                stmt.execute(params![id, now])
                    .map_err(|e| AppError::Library(format!("批量收藏失败: {e}")))?;
            }
        } else {
            let mut stmt = tx
                .prepare_cached("DELETE FROM favorites WHERE track_id = ?1")
                .map_err(|e| AppError::Library(format!("准备取消收藏语句失败: {e}")))?;
            for id in track_ids {
                stmt.execute(params![id])
                    .map_err(|e| AppError::Library(format!("批量取消收藏失败: {e}")))?;
            }
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交收藏事务失败: {e}")))?;
        Ok(())
    }

    // ---- 最近播放 ----

    pub fn recent(&self) -> AppResult<Vec<RecentEntry>> {
        let mut stmt = self
            .conn
            .prepare("SELECT track_id, played_at FROM recent ORDER BY played_at DESC LIMIT 200")
            .map_err(|e| AppError::Library(format!("准备最近播放查询失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(RecentEntry {
                    track_id: row.get(0)?,
                    played_at: row.get(1)?,
                })
            })
            .map_err(|e| AppError::Library(format!("查询最近播放失败: {e}")))?;
        Ok(rows.flatten().collect())
    }

    pub fn record_played(&mut self, track_id: &str) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启播放记录事务失败: {e}")))?;
        tx.execute("DELETE FROM recent WHERE track_id = ?1", [track_id])
            .map_err(|e| AppError::Library(format!("更新播放记录失败: {e}")))?;
        tx.execute(
            "INSERT INTO recent(track_id, played_at) VALUES(?1, ?2)",
            params![track_id, chrono::Utc::now().timestamp()],
        )
        .map_err(|e| AppError::Library(format!("写入播放记录失败: {e}")))?;
        // 仅保留最近 200 条
        tx.execute(
            "DELETE FROM recent WHERE track_id NOT IN (
                SELECT track_id FROM recent ORDER BY played_at DESC LIMIT 200
            )",
            [],
        )
        .map_err(|e| AppError::Library(format!("裁剪播放记录失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交播放记录失败: {e}")))?;
        Ok(())
    }

    // ---- 歌单 ----

    pub fn playlists(&self) -> AppResult<Vec<Playlist>> {
        let mut list: Vec<Playlist> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, name, description, created_at, updated_at, is_system, is_smart, rule_json
                 FROM playlists ORDER BY created_at, id",
                )
                .map_err(|e| AppError::Library(format!("准备歌单查询失败: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(PlaylistRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        description: row.get(2)?,
                        created_at: row.get(3)?,
                        updated_at: row.get(4)?,
                        is_system: row.get::<_, i64>(5)? != 0,
                        is_smart: row.get::<_, i64>(6).unwrap_or(0) != 0,
                        rule_json: row.get(7).unwrap_or(None),
                    })
                })
                .map_err(|e| AppError::Library(format!("查询歌单失败: {e}")))?;
            rows.flatten()
                .map(|row| Playlist {
                    id: row.id,
                    name: row.name,
                    description: row.description,
                    track_ids: Vec::new(),
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                    is_system: row.is_system,
                    is_smart: row.is_smart,
                    rule_json: row.rule_json,
                })
                .collect()
        };

        // 单次查询取出所有歌单的曲目映射，避免每个歌单一条 SQL（N+1）
        let mut by_playlist: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT playlist_id, track_id FROM playlist_tracks ORDER BY playlist_id, position",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for pair in rows.flatten() {
                    by_playlist.entry(pair.0).or_default().push(pair.1);
                }
            }
        }
        for playlist in &mut list {
            playlist.track_ids = by_playlist.remove(&playlist.id).unwrap_or_default();
        }
        Ok(list)
    }

    /// 创建歌单。ID 用纳秒时间戳 + 进程内自增序号，避免同一秒内连点/并发创建
    /// 触发主键冲突（旧实现为秒级时间戳 + `.expect`，同秒第二个直接 panic）。
    pub fn create_playlist(&mut self, name: String) -> AppResult<Playlist> {
        let now = chrono::Utc::now().timestamp();
        let id = format!("pl:{}-{}", now, Self::next_playlist_seq());
        self.conn
            .execute(
                "INSERT INTO playlists(id, name, description, created_at, updated_at, is_system)
                 VALUES(?1, ?2, '', ?3, ?3, 0)",
                params![id, name, now],
            )
            .map_err(|e| AppError::Library(format!("创建歌单失败: {e}")))?;
        Ok(Playlist {
            id,
            name,
            description: String::new(),
            track_ids: Vec::new(),
            created_at: now,
            updated_at: now,
            is_system: false,
            is_smart: false,
            rule_json: None,
        })
    }

    /// 创建智能歌单（规则由前端 JSON 传入，曲目由前端求值后 set_playlist_tracks 落库）
    pub fn create_smart_playlist(&mut self, name: String, rule_json: String) -> AppResult<Playlist> {
        let now = chrono::Utc::now().timestamp();
        let id = format!("pl:{}-{}", now, Self::next_playlist_seq());
        self.conn
            .execute(
                "INSERT INTO playlists(id, name, description, created_at, updated_at, is_system, is_smart, rule_json)
                 VALUES(?1, ?2, '', ?3, ?3, 0, 1, ?4)",
                params![id, name, now, rule_json],
            )
            .map_err(|e| AppError::Library(format!("创建智能歌单失败: {e}")))?;
        Ok(Playlist {
            id,
            name,
            description: String::new(),
            track_ids: Vec::new(),
            created_at: now,
            updated_at: now,
            is_system: false,
            is_smart: true,
            rule_json: Some(rule_json),
        })
    }

    /// 更新智能歌单规则（rule_json=None 时退回普通歌单）
    pub fn set_playlist_rule(&mut self, id: &str, rule_json: Option<String>) -> AppResult<()> {
        self.conn
            .execute(
                "UPDATE playlists SET is_smart = ?1, rule_json = ?2, updated_at = ?3 WHERE id = ?4",
                params![if rule_json.is_some() { 1 } else { 0 }, rule_json, chrono::Utc::now().timestamp(), id],
            )
            .map_err(|e| AppError::Library(format!("更新歌单规则失败: {e}")))?;
        Ok(())
    }

    /// 进程内自增序号（与时间戳组合保证同秒内唯一）
    fn next_playlist_seq() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        SEQ.fetch_add(1, Ordering::Relaxed)
    }

    pub fn rename_playlist(&mut self, id: &str, name: String) -> AppResult<()> {
        let affected = self
            .conn
            .execute(
                "UPDATE playlists SET name = ?1, updated_at = ?2 WHERE id = ?3",
                params![name, chrono::Utc::now().timestamp(), id],
            )
            .map_err(|e| AppError::Library(format!("重命名歌单失败: {e}")))?;
        if affected == 0 {
            return Err(AppError::Library(format!("歌单不存在: {id}")));
        }
        Ok(())
    }

    pub fn delete_playlist(&mut self, id: &str) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启歌单事务失败: {e}")))?;
        let affected = tx
            .execute("DELETE FROM playlists WHERE id = ?1", [id])
            .map_err(|e| AppError::Library(format!("删除歌单失败: {e}")))?;
        if affected == 0 {
            return Err(AppError::Library(format!("歌单不存在: {id}")));
        }
        tx.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])
            .map_err(|e| AppError::Library(format!("删除歌单曲目失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交删除歌单失败: {e}")))?;
        Ok(())
    }

    /// 整体替换歌单曲目（按传入顺序重排 position）
    pub fn set_playlist_tracks(&mut self, id: &str, track_ids: Vec<String>) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启歌单事务失败: {e}")))?;
        ensure_playlist_exists(&tx, id)?;
        tx.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])
            .map_err(|e| AppError::Library(format!("清空歌单失败: {e}")))?;
        for (position, track_id) in track_ids.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO playlist_tracks(playlist_id, track_id, position)
                 VALUES(?1, ?2, ?3)",
                params![id, track_id, position as i64],
            )
            .map_err(|e| AppError::Library(format!("写入歌单曲目失败: {e}")))?;
        }
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![chrono::Utc::now().timestamp(), id],
        )
        .map_err(|e| AppError::Library(format!("更新歌单时间失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交歌单失败: {e}")))?;
        Ok(())
    }

    pub fn add_tracks_to_playlist(&mut self, id: &str, track_ids: Vec<String>) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启歌单事务失败: {e}")))?;
        ensure_playlist_exists(&tx, id)?;
        let mut next_position = tx
            .query_row(
                "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|e| AppError::Library(format!("查询歌单位置失败: {e}")))?;
        // 去重集合一次性读出：避免批量加入 1000 首时做 1000 次 COUNT 查询（N+1）。
        let mut existing = std::collections::HashSet::new();
        {
            let mut stmt = tx
                .prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1")
                .map_err(|e| AppError::Library(format!("读取歌单曲目失败: {e}")))?;
            let rows = stmt
                .query_map([id], |row| row.get::<_, String>(0))
                .map_err(|e| AppError::Library(format!("读取歌单曲目失败: {e}")))?;
            for row in rows {
                if let Ok(track_id) = row {
                    existing.insert(track_id);
                }
            }
        }
        for track_id in track_ids {
            if !existing.contains(&track_id) {
                tx.execute(
                    "INSERT INTO playlist_tracks(playlist_id, track_id, position)
                     VALUES(?1, ?2, ?3)",
                    params![id, track_id, next_position],
                )
                .map_err(|e| AppError::Library(format!("写入歌单曲目失败: {e}")))?;
                next_position += 1;
            }
        }
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![chrono::Utc::now().timestamp(), id],
        )
        .map_err(|e| AppError::Library(format!("更新歌单时间失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交歌单失败: {e}")))?;
        Ok(())
    }

    pub fn remove_track_from_playlist(&mut self, id: &str, track_id: &str) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启歌单事务失败: {e}")))?;
        ensure_playlist_exists(&tx, id)?;
        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            params![id, track_id],
        )
        .map_err(|e| AppError::Library(format!("删除歌单曲目失败: {e}")))?;
        // 重排 position，保持连续
        let remaining: Vec<String> = tx
            .prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position")
            .map_err(|e| AppError::Library(format!("查询歌单失败: {e}")))?
            .query_map([id], |row| row.get::<_, String>(0))
            .map_err(|e| AppError::Library(format!("读取歌单失败: {e}")))?
            .flatten()
            .collect();
        for (position, tid) in remaining.iter().enumerate() {
            tx.execute(
                "UPDATE playlist_tracks SET position = ?1 WHERE playlist_id = ?2 AND track_id = ?3",
                params![position as i64, id, tid],
            )
            .map_err(|e| AppError::Library(format!("重排歌单失败: {e}")))?;
        }
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![chrono::Utc::now().timestamp(), id],
        )
        .map_err(|e| AppError::Library(format!("更新歌单时间失败: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交歌单失败: {e}")))?;
        Ok(())
    }

    // ---- 移除曲目 ----

    pub fn remove_tracks(&mut self, ids: &[String]) -> AppResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| AppError::Library(format!("开启移除事务失败: {e}")))?;
        for id in ids {
            tx.execute("DELETE FROM tracks WHERE id = ?1", [id])
                .map_err(|e| AppError::Library(format!("删除曲目失败: {e}")))?;
            cascade_remove_track(&tx, id)?;
        }
        tx.commit()
            .map_err(|e| AppError::Library(format!("提交移除失败: {e}")))?;
        Ok(())
    }

    /// 移除指定目录下的全部曲目（含级联清理收藏/最近播放/歌单引用）。
    ///
    /// 用于「用户主动移除曲库目录」：扫描侧的删除检测已改为保守策略
    /// （文件仍存在即保留，防止导入的外部文件与读取失败的目录被误删），
    /// 因此主动移除必须在此显式删除，否则目录下曲目会一直留在库中。
    /// 返回删除的曲目数。
    pub fn remove_tracks_under_dir(&mut self, dir: &str) -> AppResult<usize> {
        // 目录前缀：统一分隔符并补尾分隔符；Windows 大小写不敏感，统一转小写比较
        let norm = |p: &str| p.replace('\\', "/").to_lowercase();
        let prefix = {
            let mut p = norm(dir);
            if !p.ends_with('/') {
                p.push('/');
            }
            p
        };
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, file_path FROM tracks")
                .map_err(|e| AppError::Library(format!("查询目录曲目失败: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| AppError::Library(format!("查询目录曲目失败: {e}")))?;
            rows.flatten()
                .filter(|(_, path)| norm(path).starts_with(&prefix))
                .map(|(id, _)| id)
                .collect()
        };
        if ids.is_empty() {
            return Ok(0);
        }
        self.remove_tracks(&ids)?;
        Ok(ids.len())
    }

    /// 清理历史 WebDAV 扫描误入库的回收站 / 快照 / 缩略图曲目。
    ///
    /// 新扫描已在 `lab_webdav_scan` 入口过滤，这里负责存量库的一次性收口；
    /// 只处理 `webdav://` 路径，避免碰到本地用户的正常文件。
    pub fn purge_junk_webdav_tracks(&mut self) -> AppResult<usize> {
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, file_path FROM tracks")
                .map_err(|e| AppError::Library(format!("查询 WebDAV 曲目失败: {e}")))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| AppError::Library(format!("查询 WebDAV 曲目失败: {e}")))?;
            rows.flatten()
                .filter(|(_, path)| {
                    path.to_ascii_lowercase().starts_with("webdav://")
                        && super::scan::is_junk_path(std::path::Path::new(path))
                })
                .map(|(id, _)| id)
                .collect()
        };
        if ids.is_empty() {
            return Ok(0);
        }
        self.remove_tracks(&ids)?;
        Ok(ids.len())
    }
}

/// playlists 表行（组装 Playlist 前的中间结构）
struct PlaylistRow {
    id: String,
    name: String,
    description: String,
    created_at: i64,
    updated_at: i64,
    is_system: bool,
    is_smart: bool,
    rule_json: Option<String>,
}

/// rusqlite 行 → Track
fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let artists_json: String = row.get("artists_json")?;
    Ok(Track {
        id: row.get("id")?,
        title: row.get("title")?,
        artists: serde_json::from_str(&artists_json).unwrap_or_default(),
        album: row.get("album")?,
        album_id: row.get("album_id")?,
        duration: row.get("duration")?,
        track_number: row
            .get::<_, Option<i64>>("track_number")?
            .map(|v| v as u32),
        year: row.get::<_, Option<i64>>("year")?.map(|v| v as u32),
        file_path: row.get("file_path")?,
        file_size: row.get::<_, i64>("file_size")? as u64,
        format: row.get("format")?,
        bitrate: row
            .get::<_, Option<i64>>("bitrate")?
            .map(|v| v as u32),
        sample_rate: row
            .get::<_, Option<i64>>("sample_rate")?
            .map(|v| v as u32),
        codec: row.get::<_, Option<String>>("codec")?,
        codec_profile: row.get::<_, Option<String>>("codec_profile")?,
        rating: row
            .get::<_, Option<i64>>("rating")
            .unwrap_or(None)
            .map(|v| v.clamp(0, 5) as u8),
        genre: row.get::<_, Option<String>>("genre").unwrap_or(None),
        composer: row.get::<_, Option<String>>("composer").unwrap_or(None),
        disc_number: row
            .get::<_, Option<i64>>("disc_number")
            .unwrap_or(None)
            .map(|v| v.max(0) as u32),
        has_cover: row.get::<_, i64>("has_cover")? != 0,
        replaygain_db: row
            .get::<_, Option<f64>>("replaygain_db")?
            .map(|v| v as f32),
        replaygain_peak: row
            .get::<_, Option<f64>>("replaygain_peak")?
            .map(|v| v as f32),
        replaygain_album_db: row
            .get::<_, Option<f64>>("replaygain_album_db")
            .unwrap_or(None)
            .map(|v| v as f32),
        replaygain_album_peak: row
            .get::<_, Option<f64>>("replaygain_album_peak")
            .unwrap_or(None)
            .map(|v| v as f32),
        added_at: row.get("added_at")?,
        modified_at: row.get("modified_at")?,
        is_cue: row.get::<_, i64>("is_cue").unwrap_or(0) != 0,
        cue_offset: row.get::<_, Option<f64>>("cue_offset")?,
        cue_source: row.get::<_, Option<String>>("cue_source")?,
        is_sacd: row.get::<_, i64>("is_sacd").unwrap_or(0) != 0,
        sacd_track_index: row
            .get::<_, Option<i64>>("sacd_track_index")?
            .unwrap_or(0) as u32,
        sacd_area: row
            .get::<_, Option<String>>("sacd_area")?
            .and_then(|s| serde_json::from_str(&s).ok()),
        sacd_dsd_rate: row.get::<_, Option<String>>("sacd_dsd_rate")?,
        metadata_pending: row
            .get::<_, Option<i64>>("metadata_pending")?
            .unwrap_or(0)
            != 0,
        iso_placeholder: row
            .get::<_, Option<i64>>("iso_placeholder")?
            .unwrap_or(0)
            != 0,
    })
}

/// 读取某曲的用户编辑覆盖字段（JSON 值），无覆盖时返回空表。
fn load_track_overrides(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> AppResult<HashMap<String, String>> {
    let mut stmt = tx
        .prepare_cached("SELECT field, value FROM track_overrides WHERE track_id = ?1")
        .map_err(|e| AppError::Library(format!("准备读取标签覆盖失败: {e}")))?;
    let rows = stmt
        .query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| AppError::Library(format!("读取标签覆盖失败: {e}")))?;
    let mut out = HashMap::new();
    for row in rows {
        let (field, value) = row.map_err(|e| AppError::Library(format!("读取标签覆盖行失败: {e}")))?;
        out.insert(field, value);
    }
    Ok(out)
}

/// 插入或更新单曲（保留 added_at），并重建艺术家关联。
///
/// 用户通过标签编辑器修改的字段保存在 track_overrides；重扫解析出的文件标签
/// 会被 override 值替换后再写库，保证「仅写 DB」的编辑不会被下次扫描回滚。
fn upsert_track(
    tx: &rusqlite::Transaction<'_>,
    track: &Track,
) -> AppResult<()> {
    // W-03 入库兜底过滤：发现阶段已剔除垃圾目录，这里防其它写入入口漏网，
    // 保证 `#recycle` 等回收站曲目永远不落库。
    if super::scan::is_junk_path(std::path::Path::new(&track.file_path)) {
        return Ok(());
    }
    let overrides = load_track_overrides(tx, &track.id)?;

    let title = overrides
        .get("title")
        .and_then(|v| serde_json::from_str::<String>(v).ok())
        .unwrap_or_else(|| track.title.clone());
    let album = overrides
        .get("album")
        .and_then(|v| serde_json::from_str::<String>(v).ok())
        .unwrap_or_else(|| track.album.clone());
    let artists = overrides
        .get("artists")
        .and_then(|v| serde_json::from_str::<Vec<String>>(v).ok())
        .unwrap_or_else(|| track.artists.clone());
    let genre = overrides
        .get("genre")
        .and_then(|v| serde_json::from_str::<Option<String>>(v).ok())
        .unwrap_or_else(|| track.genre.clone());
    let composer = overrides
        .get("composer")
        .and_then(|v| serde_json::from_str::<Option<String>>(v).ok())
        .unwrap_or_else(|| track.composer.clone());
    let disc_number = overrides
        .get("discNumber")
        .and_then(|v| serde_json::from_str::<Option<u32>>(v).ok())
        .unwrap_or(track.disc_number);
    let track_number = overrides
        .get("trackNumber")
        .and_then(|v| serde_json::from_str::<Option<u32>>(v).ok())
        .unwrap_or(track.track_number);
    let year = overrides
        .get("year")
        .and_then(|v| serde_json::from_str::<Option<u32>>(v).ok())
        .unwrap_or(track.year);

    let album_id = if overrides.contains_key("album") || overrides.contains_key("artists") {
        if track.is_cue || track.is_sacd {
            track.album_id.clone()
        } else {
            let first = artists.first().map(String::as_str).unwrap_or("");
            Some(album_id_of(&album, first))
        }
    } else {
        track.album_id.clone()
    };

    let artists_json = serde_json::to_string(&artists).unwrap_or_else(|_| "[]".into());
    // prepare_cached：同名 SQL 在事务内只 prepare 一次，大库全量扫描写库阶段
    // 从「每曲一次 prepare」降为语句复用，缩短持库锁时长。
    let mut stmt = tx.prepare_cached(
        r#"
        INSERT INTO tracks(
            id, title, album, album_id, duration, track_number, year,
            file_path, file_size, format, bitrate, sample_rate, codec, codec_profile,
            has_cover, replaygain_db, replaygain_peak, replaygain_album_db, replaygain_album_peak,
            added_at, modified_at, artists_json,
            is_cue, cue_offset, is_sacd, sacd_track_index, sacd_area, sacd_dsd_rate,
            metadata_pending, iso_placeholder, cue_source, genre, composer, disc_number
        ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34)
        ON CONFLICT(id) DO UPDATE SET
            title       = excluded.title,
            album       = excluded.album,
            album_id    = excluded.album_id,
            duration    = excluded.duration,
            track_number= excluded.track_number,
            year        = excluded.year,
            file_path   = excluded.file_path,
            file_size   = excluded.file_size,
            format      = excluded.format,
            bitrate     = excluded.bitrate,
            sample_rate = excluded.sample_rate,
            codec       = excluded.codec,
            codec_profile = excluded.codec_profile,
            has_cover   = excluded.has_cover,
            -- 自算响度优先：已有 track_loudness 行（后台 EBU R128 分析结果）时，
            -- 重扫不回灌文件内嵌标签值，避免「标签值 / 自算值」混源（两者参考
            -- 响度不同）导致车机音量忽大忽小；从未分析过的曲目仍按标签值入库。
            replaygain_db   = CASE WHEN EXISTS(
                                 SELECT 1 FROM track_loudness WHERE track_id = excluded.id)
                               THEN replaygain_db ELSE excluded.replaygain_db END,
            replaygain_peak = CASE WHEN EXISTS(
                                 SELECT 1 FROM track_loudness WHERE track_id = excluded.id)
                               THEN replaygain_peak ELSE excluded.replaygain_peak END,
            replaygain_album_db = excluded.replaygain_album_db,
            replaygain_album_peak = excluded.replaygain_album_peak,
            modified_at = excluded.modified_at,
            artists_json= excluded.artists_json,
            is_cue      = excluded.is_cue,
            cue_offset  = excluded.cue_offset,
            is_sacd     = excluded.is_sacd,
            sacd_track_index = excluded.sacd_track_index,
            sacd_area   = excluded.sacd_area,
            sacd_dsd_rate = excluded.sacd_dsd_rate,
            metadata_pending = excluded.metadata_pending,
            iso_placeholder   = excluded.iso_placeholder,
            cue_source  = excluded.cue_source,
            genre       = excluded.genre,
            composer    = excluded.composer,
            disc_number = excluded.disc_number
        "#)
    .map_err(|e| AppError::Library(format!("准备写入曲目语句失败: {e}")))?;
    stmt.execute(params![
            track.id,
            title,
            album,
            album_id,
            track.duration,
            track_number.map(|v| v as i64),
            year.map(|v| v as i64),
            track.file_path,
            track.file_size as i64,
            track.format,
            track.bitrate.map(|v| v as i64),
            track.sample_rate.map(|v| v as i64),
            track.codec.clone(),
            track.codec_profile.clone(),
            track.has_cover as i64,
            track.replaygain_db.map(|v| v as f64),
            track.replaygain_peak.map(|v| v as f64),
            track.replaygain_album_db.map(|v| v as f64),
            track.replaygain_album_peak.map(|v| v as f64),
            track.added_at,
            track.modified_at,
            artists_json,
            track.is_cue as i64,
            track.cue_offset,
            track.is_sacd as i64,
            track.sacd_track_index as i64,
            track.sacd_area.as_ref().map(|a| serde_json::to_string(a).unwrap_or_default()),
            track.sacd_dsd_rate,
            track.metadata_pending as i64,
            track.iso_placeholder as i64,
            track.cue_source.clone(),
            genre,
            composer,
            disc_number.map(|v| v as i64),
    ])
    .map_err(|e| AppError::Library(format!("写入曲目失败: {e}")))?;

    tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [&track.id])
        .map_err(|e| AppError::Library(format!("清理艺术家关联失败: {e}")))?;
    {
        let mut artist_stmt = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO track_artists(track_id, artist, position)
                 VALUES(?1, ?2, ?3)",
            )
            .map_err(|e| AppError::Library(format!("准备艺术家关联语句失败: {e}")))?;
        for (position, artist) in artists.iter().enumerate() {
            artist_stmt
                .execute(params![track.id, artist, position as i64])
                .map_err(|e| AppError::Library(format!("写入艺术家关联失败: {e}")))?;
        }
    }
    Ok(())
}

/// 删除曲目时级联清理关联状态（收藏 / 最近播放 / 歌单引用）
fn cascade_remove_track(tx: &rusqlite::Transaction<'_>, id: &str) -> AppResult<()> {
    tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [id])
        .map_err(|e| AppError::Library(format!("清理艺术家关联失败: {e}")))?;
    tx.execute("DELETE FROM track_overrides WHERE track_id = ?1", [id])
        .map_err(|e| AppError::Library(format!("清理标签覆盖失败: {e}")))?;
    tx.execute("DELETE FROM favorites WHERE track_id = ?1", [id])
        .map_err(|e| AppError::Library(format!("清理收藏失败: {e}")))?;
    tx.execute("DELETE FROM recent WHERE track_id = ?1", [id])
        .map_err(|e| AppError::Library(format!("清理最近播放失败: {e}")))?;
    tx.execute("DELETE FROM playlist_tracks WHERE track_id = ?1", [id])
        .map_err(|e| AppError::Library(format!("清理歌单引用失败: {e}")))?;
    Ok(())
}

fn ensure_playlist_exists(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> AppResult<()> {
    let exists: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM playlists WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| AppError::Library(format!("查询歌单失败: {e}")))?;
    if exists == 0 {
        return Err(AppError::Library(format!("歌单不存在: {id}")));
    }
    Ok(())
}

///
/// 首次启动迁移：旧 library.json 存在时全量导入空数据库，成功后把 JSON
/// 改名为 library.json.bak。
///
/// 返回 `false` 表示解析失败——此时**不导入、不改名、不推进 schema_version**，
/// 原文件完整保留供人工修复，下次启动继续重试。绝不能按空库处理：那样会写
/// 入空曲库并把原件改名，用户完全无从察觉数据丢失。
fn migrate_legacy_json(conn: &mut Connection, legacy_json_path: &std::path::Path) -> AppResult<bool> {
    let Ok(content) = std::fs::read_to_string(legacy_json_path) else {
        return Ok(true);
    };
    let data: LibraryData = match serde_json::from_str(&content) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("[library] 旧 library.json 解析失败，已跳过迁移并保留原文件: {e}");
            return Ok(false);
        }
    };

    let tx = conn
        .transaction()
        .map_err(|e| AppError::Library(format!("开启迁移事务失败: {e}")))?;
    for track in &data.tracks {
        // 兼容更早期 album_id 为空的数据：按当前规则补算
        let mut track = track.clone();
        if track.album_id.is_none() {
            track.album_id = Some(album_id_of(
                &track.album,
                track.artists.first().map(String::as_str).unwrap_or(""),
            ));
        }
        upsert_track(&tx, &track)?;
    }
    let now = chrono::Utc::now().timestamp();
    for (index, id) in data.favorite_ids.iter().enumerate() {
        tx.execute(
            "INSERT OR IGNORE INTO favorites(track_id, added_at) VALUES(?1, ?2)",
            params![id, now - index as i64],
        )
        .map_err(|e| AppError::Library(format!("迁移收藏失败: {e}")))?;
    }
    for entry in &data.recent {
        tx.execute(
            "INSERT OR IGNORE INTO recent(track_id, played_at) VALUES(?1, ?2)",
            params![entry.track_id, entry.played_at],
        )
        .map_err(|e| AppError::Library(format!("迁移最近播放失败: {e}")))?;
    }
    for playlist in &data.playlists {
        tx.execute(
            "INSERT OR REPLACE INTO playlists(id, name, description, created_at, updated_at, is_system)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                playlist.id,
                playlist.name,
                playlist.description,
                playlist.created_at,
                playlist.updated_at,
                playlist.is_system as i64
            ],
        )
        .map_err(|e| AppError::Library(format!("迁移歌单失败: {e}")))?;
        for (position, track_id) in playlist.track_ids.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO playlist_tracks(playlist_id, track_id, position)
                 VALUES(?1, ?2, ?3)",
                params![playlist.id, track_id, position as i64],
            )
            .map_err(|e| AppError::Library(format!("迁移歌单曲目失败: {e}")))?;
        }
    }
    if let Some(scan_at) = data.stats.last_scan_at {
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES('last_scan_at', ?1)",
            [scan_at.to_string()],
        )
        .map_err(|e| AppError::Library(format!("迁移扫描时间失败: {e}")))?;
    }
    tx.commit()
        .map_err(|e| AppError::Library(format!("提交迁移事务失败: {e}")))?;

    // 导入成功后备份旧文件（覆盖旧备份）
    let backup = legacy_json_path.with_extension("json.bak");
    let _ = std::fs::remove_file(&backup);
    // 备份失败不阻断启动：旧 library.json 保留在原地，后续仍可手动导入
    let _ = std::fs::rename(legacy_json_path, &backup);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内存库（建表 + 结构迁移，与真实库一致）
    fn test_store() -> LibraryStore {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        db::init_schema(&conn).expect("init schema");
        db::migrate(&conn).expect("migrate schema");
        LibraryStore {
            conn,
            db_path: std::env::temp_dir().join("tplayer-test-inmemory.db"),
        }
    }

    /// 插入一条曲目（仅测试所需字段）
    fn insert_track(store: &LibraryStore, id: &str, path: &str, album: &str, is_cue: bool) {
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format,
                                    added_at, modified_at, artists_json, is_cue)
                 VALUES(?1, ?2, ?3, 0.0, ?4, 0, 'flac', 0, 0, '[]', ?5)",
                params![id, id, album, path, is_cue as i64],
            )
            .expect("insert track");
    }

    /// W-03：启动巡检删除垃圾目录死曲目（级联清理引用），正常曲目保留且幂等。
    #[test]
    fn prune_junk_tracks_removes_recycle_bin_rows() {
        let mut store = test_store();
        insert_track(&store, "junk1", r"\\nas\music\#recycle\old.flac", "a", false);
        insert_track(&store, "junk2", r"E:\$RECYCLE.BIN\x.mp3", "b", false);
        insert_track(&store, "junk3", "/volume1/music/@eaDir/th.m4a", "c", false);
        insert_track(&store, "ok1", r"E:\Music\song.flac", "d", false);

        let removed = LibraryStore::prune_junk_tracks(&mut store.conn).expect("prune");
        assert_eq!(removed, 3);
        let remaining: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(remaining, 1);
        let kept: String = store
            .conn
            .query_row("SELECT id FROM tracks", [], |row| row.get(0))
            .expect("id");
        assert_eq!(kept, "ok1");
        // 幂等：第二次巡检无事可做
        assert_eq!(
            LibraryStore::prune_junk_tracks(&mut store.conn).expect("prune again"),
            0
        );
    }

    /// 启动清理 WebDAV 回收站死曲目：群晖 WebDAV 把 `#` 编码成 `%23`，
    /// 路径分段为 `%23recycle`。解码后必须被识别为垃圾路径并删除，
    /// 否则这类曲目会长期留在列表里显示 0:00（占位无法回填）。
    #[test]
    fn purge_junk_webdav_tracks_removes_percent_encoded_recycle() {
        let mut store = test_store();
        insert_track(
            &store,
            "wd-junk",
            "webdav://172.18.0.21:5005/sound/%23recycle/Music/a.flac",
            "x",
            false,
        );
        insert_track(
            &store,
            "wd-junk-upper",
            "webdav://172.18.0.21:5005/sound/%23RECYCLE/Music/b.flac",
            "x",
            false,
        );
        insert_track(
            &store,
            "wd-junk-eadir",
            "webdav://172.18.0.21:5005/music/%40eaDir/c.flac",
            "x",
            false,
        );
        insert_track(
            &store,
            "wd-ok",
            "webdav://172.18.0.21:5005/music/Music/d.flac",
            "x",
            false,
        );
        // 本地回收站曲目不在本次清理范围（只处理 webdav:// 前缀）
        insert_track(&store, "local-junk", r"E:\$RECYCLE.BIN\e.mp3", "x", false);

        let removed = store.purge_junk_webdav_tracks().expect("purge");
        assert_eq!(removed, 3, "应删除 3 条百分号编码的 WebDAV 回收站曲目");
        let remaining: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(remaining, 2, "正常 WebDAV 曲目与本地曲目应保留");
        // 幂等
        assert_eq!(store.purge_junk_webdav_tracks().expect("purge again"), 0);
    }

    /// W-03 入库兜底：upsert 拒绝垃圾路径，不产生任何行。
    #[test]
    fn upsert_track_rejects_junk_path() {
        let mut store = test_store();
        let tx = store.conn.transaction().expect("tx");
        let mut track = Track {
            id: "junk".into(),
            title: "t".into(),
            artists: vec![],
            album: String::new(),
            album_id: None,
            duration: 0.0,
            track_number: None,
            year: None,
            file_path: r"D:\Downloads\#recycle\ghost.flac".into(),
            file_size: 0,
            format: "flac".into(),
            bitrate: None,
            sample_rate: None,
            codec: None,
            codec_profile: None,
            rating: None,
            has_cover: false,
            replaygain_db: None,
            replaygain_peak: None,
            replaygain_album_db: None,
            replaygain_album_peak: None,
            added_at: 0,
            modified_at: 0,
            genre: None,
            composer: None,
            disc_number: None,
            is_cue: false,
            cue_offset: None,
            cue_source: None,
            is_sacd: false,
            sacd_track_index: 0,
            sacd_area: None,
            sacd_dsd_rate: None,
            metadata_pending: false,
            iso_placeholder: false,
        };
        upsert_track(&tx, &track).expect("upsert junk");
        let n: i64 = tx
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(n, 0);
        // 同一 Track 换成正常路径则正常落库（守卫只拦垃圾路径）
        track.file_path = r"D:\Music\ok.flac".into();
        upsert_track(&tx, &track).expect("upsert ok");
        let n: i64 = tx
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(n, 1);
    }

    #[test]
    fn fts5_search_matches_chinese_substring_and_updates_on_rename() {
        let store = test_store();
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format,
                                    added_at, modified_at, artists_json, is_cue)
                 VALUES('t1', '稻香', '叶惠美', 0.0, '/a.flac', 0, 'flac', 0, 0,
                        '[\"周杰伦\"]', 0)",
                [],
            )
            .expect("insert track");
        // 中文子串（trigram）："稻香" 与 "周杰伦" 都应命中。
        assert_eq!(store.search("稻香", 10, "fuzzy").len(), 1);
        assert_eq!(store.search("周杰伦", 10, "fuzzy").len(), 1);
        // 英文 / 专辑名
        assert_eq!(store.search("叶惠美", 10, "fuzzy").len(), 1);
        assert!(store.search("不存在的歌", 10, "fuzzy").is_empty());

        // UPDATE 触发器：改名后旧词不命中、新词命中。
        store
            .conn
            .execute("UPDATE tracks SET title = '晴天' WHERE id = 't1'", [])
            .expect("update title");
        assert!(store.search("稻香", 10, "fuzzy").is_empty());
        assert_eq!(store.search("晴天", 10, "fuzzy").len(), 1);

        // DELETE 触发器：删除后不再命中。
        store.conn.execute("DELETE FROM tracks WHERE id = 't1'", []).expect("delete");
        assert!(store.search("晴天", 10, "fuzzy").is_empty());
    }

    /// 「全部歌曲」查询应隐藏整碟镜像
    fn visible_ids(store: &LibraryStore) -> Vec<String> {
        store.tracks().expect("tracks").into_iter().map(|t| t.id).collect()
    }

    /// 插入一条带完整键（标题/艺人/专辑/格式）的曲目
    fn insert_song(
        store: &LibraryStore,
        id: &str,
        path: &str,
        title: &str,
        artist: &str,
        album: &str,
        format: &str,
        added_at: i64,
    ) {
        let artists_json = serde_json::to_string(&vec![artist.to_string()]).unwrap();
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format,
                                    added_at, modified_at, artists_json, is_cue)
                 VALUES(?1, ?2, ?3, 0.0, ?4, 0, ?5, ?6, 0, ?7, 0)",
                params![id, title, album, path, format, added_at, artists_json],
            )
            .expect("insert song");
    }

    /// 同一首歌（同主艺人+标题+专辑+格式）放在不同目录 → 只保留一条
    #[test]
    fn dedupes_same_song_across_directories() {
        let store = test_store();
        insert_song(
            &store,
            "a",
            r"D:\A\Album\01.flac",
            "Bohemian Rhapsody",
            "Queen",
            "A Night at the Opera",
            "flac",
            100,
        );
        insert_song(
            &store,
            "b",
            r"D:\杂录\Queen - Bohemian Rhapsody.flac",
            "Bohemian Rhapsody",
            "Queen",
            "A Night at the Opera",
            "flac",
            200,
        );
        // 大小写/空白差异也算同一首
        insert_song(
            &store,
            "c",
            r"D:\B\queen - bohemian rhapsody .flac",
            " bohemian rhapsody ",
            "QUEEN",
            "a night at the opera",
            "FLAC",
            300,
        );
        assert_eq!(visible_ids(&store), vec!["a".to_string()], "应只保留最先入库的那条");
    }

    /// 格式不同（flac / mp3 各一份）→ 视为不同版本，都保留
    #[test]
    fn keeps_different_formats_of_same_song() {
        let store = test_store();
        insert_song(&store, "flac", r"D:\A\01.flac", "Song", "A", "Al", "flac", 100);
        insert_song(&store, "mp3", r"D:\A\01.mp3", "Song", "A", "Al", "mp3", 200);
        insert_song(&store, "ape", r"D:\B\01.ape", "Song", "A", "Al", "ape", 300);
        assert_eq!(
            visible_ids(&store),
            vec!["flac".to_string(), "mp3".to_string(), "ape".to_string()],
            "格式不同应全部保留（顺序按 added_at）"
        );
    }

    /// 标题相同但专辑 / 艺人不同 → 不是同一首歌，都保留
    #[test]
    fn keeps_same_title_in_different_albums() {
        let store = test_store();
        insert_song(&store, "x", r"D:\A\01.flac", "Yesterday", "The Beatles", "Help!", "flac", 100);
        insert_song(
            &store,
            "y",
            r"D:\B\Yesterday.flac",
            "Yesterday",
            "The Beatles",
            "Yesterday and Today",
            "flac",
            200,
        );
        insert_song(
            &store,
            "z",
            r"D:\C\Yesterday.flac",
            "Yesterday",
            "Else",
            "Help!",
            "flac",
            300,
        );
        assert_eq!(visible_ids(&store).len(), 3);
    }

    /// SACD 虚拟分轨不参与同一首歌去重（版本由专辑页区域切换表达）
    #[test]
    fn sacd_tracks_are_not_deduped() {
        let store = test_store();
        insert_song(&store, "p", r"D:\A\01.flac", "Song", "A", "Al", "flac", 100);
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format,
                                    added_at, modified_at, artists_json, is_cue, is_sacd)
                 VALUES('s', 'Song', 'Al', 0.0, 'D:\\A\\disc.iso', 0, 'iso-dsd', 200, 0, '[\"A\"]', 0, 1)",
                [],
            )
            .unwrap();
        let mut visible = visible_ids(&store);
        visible.sort();
        assert_eq!(visible, vec!["p".to_string(), "s".to_string()]);
    }

    /// 同目录同基名的整碟副本（.ape / .flac）不应出现在普通列表
    #[test]
    fn tracks_query_hides_same_stem_mirror() {
        let store = test_store();
        insert_track(&store, "cue1", r"G:\music\Album.flac", "Album", true);
        insert_track(&store, "mirror", r"G:\music\Album.ape", "Album", false);
        insert_track(&store, "other", r"G:\music\Other.mp3", "Other", false);

        assert_eq!(visible_ids(&store), vec!["cue1".to_string(), "other".to_string()]);
    }

    /// 镜像文件名与 CUE 源文件不同名、但同目录同专辑名 → 同样隐藏
    #[test]
    fn tracks_query_hides_same_album_mirror() {
        let store = test_store();
        insert_track(&store, "cue1", r"G:\music\Volume 1(CD6).flac", "Volume 1(CD6)", true);
        insert_track(
            &store,
            "mirror",
            r"G:\music\Mozart.-.[Brilliant].ape",
            "Volume 1(CD6)",
            false,
        );

        assert_eq!(visible_ids(&store), vec!["cue1".to_string()]);
    }

    /// 同名专辑但不同目录 → 视为不同专辑，保留
    #[test]
    fn tracks_query_keeps_same_album_other_dir() {
        let store = test_store();
        insert_track(&store, "cue1", r"G:\music\Album.flac", "Album", true);
        insert_track(&store, "other", r"G:\other\Album.ape", "Album", false);

        assert_eq!(visible_ids(&store).len(), 2);
    }

    /// CUE 分轨本身必须保留（不能把自己当成镜像隐藏）
    #[test]
    fn tracks_query_keeps_cue_tracks() {
        let store = test_store();
        insert_track(&store, "cue1", r"G:\music\Album.flac", "Album", true);
        insert_track(&store, "cue2", r"G:\music\Album.flac", "Album", true);

        assert_eq!(visible_ids(&store).len(), 2);
    }

    /// 统计口径与列表一致：镜像条目不计入曲目数
    #[test]
    fn stats_excludes_cue_mirror() {
        let store = test_store();
        insert_track(&store, "cue1", r"G:\music\Album.flac", "Album", true);
        insert_track(&store, "mirror", r"G:\music\Album.ape", "Album", false);

        assert_eq!(store.stats().track_count, 1);
    }

    /// 聚合接口：真实已解析曲目（tracks + track_artists，等价于 upsert_track 落地后）
    /// 应聚合出专辑 / 艺术家 / CUE 专辑且三者非空，并序列化为 camelCase 键。
    ///
    /// 回归守护：本用例锁定上一轮「三个列表为空」的两个根因
    /// （`library_aggregates` 未注册 + `LibraryAggregates` 缺 `rename_all = camelCase`）。
    #[test]
    fn aggregates_populates_albums_artists_and_cue() {
        let store = test_store();
        let insert = |conn: &rusqlite::Connection, id: &str, album: &str, artist: &str, is_cue: i64, album_id: &str, year: i64| {
            conn.execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format, added_at, modified_at, artists_json, is_cue, album_id, year)
                 VALUES(?1,?2,?3,180.0,?4,0,'flac',100,0,?5,?6,?7,?8)",
                params![
                    id,
                    id,
                    album,
                    format!("D:\\M\\{id}.flac"),
                    serde_json::to_string(&vec![artist.to_string()]).unwrap(),
                    is_cue,
                    album_id,
                    year
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track_artists(track_id, artist, position) VALUES(?1,?2,0)",
                params![id, artist],
            )
            .unwrap();
        };
        insert(&store.conn, "n1", "NormalAlbum", "Solo", 0, "album:NormalAlbum:Solo", 2023);
        insert(&store.conn, "c1", "CueAlbum", "Solo", 1, "album:CueAlbum:Solo", 2023);

        let agg = store.aggregates().expect("aggregates");
        assert_eq!(agg.albums.len(), 1, "普通专辑应聚合出 1 张");
        assert_eq!(agg.cue_albums.len(), 1, "CUE 专辑应聚合出 1 张");
        assert_eq!(agg.artists.len(), 1, "艺术家应聚合出 1 位");
        assert_eq!(agg.albums[0].name, "NormalAlbum");
        assert_eq!(agg.cue_albums[0].name, "CueAlbum");
        assert_eq!(agg.artists[0].name, "Solo");

        // 序列化校验：聚合结果必须是 camelCase，否则前端 destructuring 拿不到数据
        let json = serde_json::to_string(&agg).unwrap();
        assert!(json.contains("\"cueAlbums\""), "应序列化为 cueAlbums，实际: {json}");
        assert!(json.contains("\"sacdAlbums\""), "应序列化为 sacdAlbums，实际: {json}");
        assert!(json.contains("\"albums\""), "应序列化为 albums");
        assert!(json.contains("\"artists\""), "应序列化为 artists");
    }

    /// 回归：同名 CUE 专辑位于不同目录时，必须聚合为两张独立专辑，
    /// 而非被 name-only album_id 折叠成一张（对应「双目录扫描部分缺失」）。
    #[test]
    fn cue_albums_in_different_dirs_stay_separate() {
        let insert_cue = |conn: &rusqlite::Connection, id: &str, album: &str, dir: &str, artist: &str| {
            conn.execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format, added_at, modified_at, artists_json, is_cue, album_id, year)
                 VALUES(?1,?2,?3,180.0,?4,0,'flac',100,0,?5,1,?6,2023)",
                params![
                    id,
                    id,
                    album,
                    format!("{dir}\\{id}.flac"),
                    serde_json::to_string(&vec![artist.to_string()]).unwrap(),
                    crate::library::models::cue_album_id(album, dir),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track_artists(track_id, artist, position) VALUES(?1,?2,0)",
                params![id, artist],
            )
            .unwrap();
        };

        // 同名专辑「Concert」在两个不同目录（模拟两个扫描根）下各一张 CUE 专辑
        let store = test_store();
        insert_cue(&store.conn, "cA", "Concert", "D:\\RootA", "ArtistA");
        insert_cue(&store.conn, "cB", "Concert", "E:\\RootB", "ArtistB");
        let agg = store.aggregates().expect("aggregates");
        assert_eq!(agg.cue_albums.len(), 2, "不同目录的同名 CUE 专辑应各保留一张");

        // 同一目录同名 → 仍合并为一张（验证不会过度分裂，合辑等场景不受影响）
        let store2 = test_store();
        insert_cue(&store2.conn, "cC", "Concert", "D:\\Same", "ArtistA");
        insert_cue(&store2.conn, "cD", "Concert", "D:\\Same", "ArtistB");
        let agg2 = store2.aggregates().expect("aggregates");
        assert_eq!(agg2.cue_albums.len(), 1, "同一目录的同名 CUE 专辑应合并为一张");
    }

    // ---- 旧实现（相关子查询）SQL：仅作为等价性回归的对照基准 ----

    /// 旧版 CUE 整碟镜像去重条件（相关子查询）
    fn legacy_cue_cond() -> String {
        let c_dir = sql_dir_expr("c.file_path");
        let t_dir = sql_dir_expr("t.file_path");
        let c_stem = sql_stem_expr("c.file_path");
        let t_stem = sql_stem_expr("t.file_path");
        format!(
            "(
    t.is_cue = 1
    OR NOT EXISTS (
        SELECT 1 FROM tracks c
        WHERE c.is_cue = 1
          AND c.id <> t.id
          AND (
                c.file_path = t.file_path COLLATE NOCASE
             OR ({c_dir} = {t_dir} COLLATE NOCASE AND {c_stem} = {t_stem} COLLATE NOCASE)
             OR ({c_dir} = {t_dir} COLLATE NOCASE
                 AND trim(c.album) <> '' AND trim(t.album) <> ''
                 AND lower(trim(c.album)) = lower(trim(t.album)))
          )
    )
)"
        )
    }

    /// 旧版「同一首歌」去重条件（相关子查询）
    fn legacy_song_cond() -> &'static str {
        r#"NOT (t.is_sacd = 0 AND EXISTS (
        SELECT 1 FROM tracks d
         WHERE d.id <> t.id
           AND d.is_sacd = 0
           AND lower(trim(d.title))  = lower(trim(t.title))
           AND lower(trim(d.album))  = lower(trim(t.album))
           AND lower(trim(d.format)) = lower(trim(t.format))
           AND lower(trim(COALESCE(json_extract(d.artists_json, '$[0]'), '')))
               = lower(trim(COALESCE(json_extract(t.artists_json, '$[0]'), '')))
           AND (
                 d.metadata_pending < t.metadata_pending
              OR (d.metadata_pending = t.metadata_pending AND (
                     d.added_at < t.added_at
                  OR (d.added_at = t.added_at AND d.id < t.id)))
           )
    ))"#
    }

    /// 旧版 SACD 5.1 过滤条件
    fn legacy_multich_cond() -> &'static str {
        "NOT (t.is_sacd = 1 AND t.sacd_area = '\"MultiCh\"')"
    }

    /// 旧实现「全部歌曲」的 id 列表
    fn legacy_visible_ids(store: &LibraryStore) -> Vec<String> {
        let sql = format!(
            "SELECT t.id FROM tracks t WHERE {} AND {} ORDER BY t.added_at, t.id",
            legacy_cue_cond(),
            legacy_song_cond()
        );
        let mut stmt = store.conn.prepare(&sql).unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.flatten().collect()
    }

    /// 旧实现「专辑内曲目」的 id 列表
    fn legacy_ids_of_album(store: &LibraryStore, album_id: &str) -> Vec<String> {
        let sql = format!(
            "SELECT t.id FROM tracks t
              WHERE t.album_id = ?1 AND {} AND {}
          ORDER BY COALESCE(t.track_number, 2147483647), t.id",
            legacy_cue_cond(),
            legacy_song_cond()
        );
        let mut stmt = store.conn.prepare(&sql).unwrap();
        let rows = stmt.query_map([album_id], |r| r.get::<_, String>(0)).unwrap();
        rows.flatten().collect()
    }

    /// 旧实现「艺术家曲目」的 id 列表
    fn legacy_ids_of_artist(store: &LibraryStore, artist: &str) -> Vec<String> {
        let sql = format!(
            "SELECT t.id FROM tracks t
             JOIN track_artists ta ON ta.track_id = t.id
              WHERE ta.artist = ?1 AND {} AND {}
          ORDER BY t.album, COALESCE(t.track_number, 2147483647), t.id",
            legacy_cue_cond(),
            legacy_song_cond()
        );
        let mut stmt = store.conn.prepare(&sql).unwrap();
        let rows = stmt.query_map([artist], |r| r.get::<_, String>(0)).unwrap();
        rows.flatten().collect()
    }

    /// 旧实现「专辑列表」：id / 名称 / 曲目数 / 有封面 / is_cue / is_sacd
    fn legacy_albums(store: &LibraryStore, mode: &str) -> Vec<(String, String, u32, bool, bool, bool)> {
        let where_clause = match mode {
            "cue" => "t.is_cue = 1".to_string(),
            "sacd" => format!("t.is_sacd = 1 AND {}", legacy_multich_cond()),
            _ => format!(
                "t.is_cue = 0 AND t.is_sacd = 0 AND {} AND {}",
                legacy_cue_cond(),
                legacy_song_cond()
            ),
        };
        let sql = format!(
            r#"
            WITH base AS (
                SELECT t.* FROM tracks t
                WHERE t.album_id IS NOT NULL AND {where_clause}
            ),
            ranked AS (
                SELECT album_id, album, is_cue, is_sacd,
                    ROW_NUMBER() OVER (
                        PARTITION BY album_id
                        ORDER BY COALESCE(track_number, 2147483647), id
                    ) AS rn,
                    COUNT(*)     OVER (PARTITION BY album_id) AS tc,
                    MAX(has_cover) OVER (PARTITION BY album_id) AS hc
                FROM base
            )
            SELECT album_id, album, tc, hc, is_cue, is_sacd
            FROM ranked
            WHERE rn = 1
            ORDER BY album
            "#
        );
        let mut stmt = store.conn.prepare(&sql).unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as u32,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, i64>(5)? != 0,
                ))
            })
            .unwrap();
        rows.flatten().collect()
    }

    /// 旧实现「艺术家列表」：名称 / 曲目数 / 专辑数
    fn legacy_artists(store: &LibraryStore) -> Vec<(String, u32, u32)> {
        let sql = format!(
            "SELECT ta.artist, COUNT(DISTINCT ta.track_id), COUNT(DISTINCT t.album_id)
               FROM track_artists ta
               JOIN tracks t ON t.id = ta.track_id
              WHERE {} AND {} AND {}
           GROUP BY ta.artist
           ORDER BY ta.artist",
            legacy_cue_cond(),
            legacy_multich_cond(),
            legacy_song_cond()
        );
        let mut stmt = store.conn.prepare(&sql).unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u32,
                    r.get::<_, i64>(2)? as u32,
                ))
            })
            .unwrap();
        rows.flatten().collect()
    }

    /// 旧实现「统计」：曲目数 / 专辑数 / 艺术家数 / 总时长
    fn legacy_stats(store: &LibraryStore) -> (u32, u32, u32, f64) {
        let sql = format!(
            "SELECT COUNT(*), COALESCE(SUM(duration), 0.0), COUNT(DISTINCT album_id)
               FROM tracks t
              WHERE {} AND {} AND {}",
            legacy_cue_cond(),
            legacy_multich_cond(),
            legacy_song_cond()
        );
        let (tc, dur, ac) = store
            .conn
            .query_row(&sql, [], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u32,
                    r.get::<_, f64>(1)?,
                    r.get::<_, i64>(2)? as u32,
                ))
            })
            .unwrap_or((0, 0.0, 0));
        let asql = format!(
            "SELECT COUNT(DISTINCT ta.artist)
               FROM track_artists ta
               JOIN tracks t ON t.id = ta.track_id
              WHERE {} AND {} AND {}",
            legacy_cue_cond(),
            legacy_multich_cond(),
            legacy_song_cond()
        );
        let acount = store
            .conn
            .query_row(&asql, [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as u32;
        (tc, ac, acount, dur)
    }

    /// 插入一条完整曲目（含 album_id / track_artists），用于等价性回归
    #[allow(clippy::too_many_arguments)]
    fn insert_full(
        store: &LibraryStore,
        id: &str,
        path: &str,
        title: &str,
        artist: &str,
        album: &str,
        format: &str,
        added_at: i64,
        is_cue: bool,
        is_sacd: bool,
        sacd_area: Option<&str>,
        album_id: Option<&str>,
    ) {
        let artists_json = serde_json::to_string(&vec![artist.to_string()]).unwrap();
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format,
                                    added_at, modified_at, artists_json, is_cue, is_sacd, sacd_area,
                                    album_id, track_number, has_cover)
                 VALUES(?1,?2,?3,180.0,?4,1024,?5,?6,0,?7,?8,?9,?10,?11,1,1)",
                params![
                    id,
                    title,
                    album,
                    path,
                    format,
                    added_at,
                    artists_json,
                    is_cue as i64,
                    is_sacd as i64,
                    sacd_area,
                    album_id,
                ],
            )
            .expect("insert full track");
        if !artist.is_empty() {
            store
                .conn
                .execute(
                    "INSERT INTO track_artists(track_id, artist, position) VALUES(?1,?2,0)",
                    params![id, artist],
                )
                .expect("insert track_artists");
        }
    }

    /// 回归守护：新实现（物化 CTE + 窗口函数）与旧实现（相关子查询）必须给出**完全一致**的结果。
    ///
    /// 覆盖：同碟镜像（同名 / 同目录同专辑名）、跨目录同歌去重（大小写与空白差异）、
    /// 格式不同视为不同版本、SACD 虚拟轨不折叠、空专辑名不参与同碟判定。
    #[test]
    fn visible_rewrite_matches_legacy_sql() {
        let store = test_store();
        // CUE 分轨（同目录同基名镜像 → 被隐藏）
        insert_full(
            &store,
            "cue1",
            r"G:\music\Album.flac",
            "Track1",
            "ArtistA",
            "Album",
            "flac",
            100,
            true,
            false,
            None,
            Some("album:Album:ArtistA"),
        );
        // 同目录同基名的镜像（.ape）→ 隐藏
        insert_full(
            &store,
            "mirror_stem",
            r"G:\music\Album.ape",
            "Track1",
            "ArtistA",
            "Album",
            "ape",
            110,
            false,
            false,
            None,
            Some("album:Album:ArtistA"),
        );
        // 同目录同专辑名、文件名不同 → 隐藏
        insert_full(
            &store,
            "mirror_album",
            r"G:\music\Mozart.-.[Brilliant].ape",
            "Track2",
            "ArtistA",
            "Album",
            "ape",
            120,
            false,
            false,
            None,
            Some("album:Album:ArtistA"),
        );
        // 同名专辑不同目录 → 保留
        insert_full(
            &store,
            "other_dir",
            r"G:\other\Album.ape",
            "Track3",
            "ArtistA",
            "Album",
            "ape",
            130,
            false,
            false,
            None,
            Some("album:Album:ArtistA"),
        );
        // 跨目录同一首歌（大小写 / 空白差异）→ 只保留最先入库的一条
        insert_full(
            &store,
            "dup_a",
            r"D:\A\Album\01.flac",
            "Bohemian Rhapsody",
            "Queen",
            "A Night at the Opera",
            "flac",
            200,
            false,
            false,
            None,
            Some("album:Opera:Queen"),
        );
        insert_full(
            &store,
            "dup_b",
            r"D:\杂录\Queen - Bohemian Rhapsody.flac",
            " bohemian rhapsody ",
            "QUEEN",
            "a night at the opera",
            "FLAC",
            300,
            false,
            false,
            None,
            Some("album:Opera:Queen"),
        );
        // 同名同专辑同艺人但格式不同 → 都保留
        insert_full(
            &store,
            "ver_mp3",
            r"D:\A\Album\01.mp3",
            "Bohemian Rhapsody",
            "Queen",
            "A Night at the Opera",
            "mp3",
            210,
            false,
            false,
            None,
            Some("album:Opera:Queen"),
        );
        // SACD 虚拟轨：与上面同键，但不参与折叠
        insert_full(
            &store,
            "sacd_stereo",
            r"D:\A\disc.iso",
            "Bohemian Rhapsody",
            "Queen",
            "A Night at the Opera",
            "flac",
            220,
            false,
            true,
            Some("\"Stereo\""),
            Some("sacd:disc"),
        );
        insert_full(
            &store,
            "sacd_multich",
            r"D:\A\disc.iso",
            "Bohemian Rhapsody [5.1]",
            "Queen",
            "A Night at the Opera",
            "flac",
            230,
            false,
            true,
            Some("\"MultiCh\""),
            Some("sacd:disc"),
        );
        // 空专辑名的普通曲 → 不参与「同目录同专辑名」判定
        insert_full(
            &store,
            "no_album",
            r"H:\misc\unknown.flac",
            "Unknown",
            "Nobody",
            "",
            "flac",
            400,
            false,
            false,
            None,
            None,
        );

        // ---- 与旧实现逐项比对 ----
        assert_eq!(
            visible_ids(&store),
            legacy_visible_ids(&store),
            "「全部歌曲」结果应与旧实现完全一致"
        );

        let new_albums = store.albums().expect("albums");
        let new_albums_rows: Vec<_> = new_albums
            .iter()
            .map(|a| {
                (
                    a.id.clone(),
                    a.name.clone(),
                    a.track_count,
                    a.has_cover,
                    a.is_cue,
                    a.is_sacd,
                )
            })
            .collect();
        assert_eq!(
            new_albums_rows,
            legacy_albums(&store, "normal"),
            "普通专辑列表应与旧实现完全一致"
        );

        let new_cue: Vec<_> = store
            .cue_albums()
            .expect("cue_albums")
            .iter()
            .map(|a| {
                (
                    a.id.clone(),
                    a.name.clone(),
                    a.track_count,
                    a.has_cover,
                    a.is_cue,
                    a.is_sacd,
                )
            })
            .collect();
        assert_eq!(
            new_cue,
            legacy_albums(&store, "cue"),
            "CUE 专辑列表应与旧实现完全一致"
        );

        let new_sacd: Vec<_> = store
            .sacd_albums()
            .expect("sacd_albums")
            .iter()
            .map(|a| {
                (
                    a.id.clone(),
                    a.name.clone(),
                    a.track_count,
                    a.has_cover,
                    a.is_cue,
                    a.is_sacd,
                )
            })
            .collect();
        assert_eq!(
            new_sacd,
            legacy_albums(&store, "sacd"),
            "SACD 专辑列表应与旧实现完全一致"
        );

        let new_artists: Vec<_> = store
            .artists()
            .expect("artists")
            .iter()
            .map(|a| (a.name.clone(), a.track_count, a.album_count))
            .collect();
        assert_eq!(
            new_artists,
            legacy_artists(&store),
            "艺术家列表应与旧实现完全一致"
        );

        let st = store.stats();
        assert_eq!(
            (
                st.track_count,
                st.album_count,
                st.artist_count,
                st.total_duration
            ),
            legacy_stats(&store),
            "统计应与旧实现完全一致"
        );

        // 专辑内曲目 / 艺术家曲目（含排序）也逐条比对
        for album_id in ["album:Album:ArtistA", "album:Opera:Queen", "sacd:disc"] {
            let new_ids: Vec<String> = store
                .tracks_of_album(album_id)
                .expect("tracks_of_album")
                .into_iter()
                .map(|t| t.id)
                .collect();
            assert_eq!(
                new_ids,
                legacy_ids_of_album(&store, album_id),
                "专辑 {album_id} 的曲目列表应与旧实现完全一致"
            );
        }
        for artist in ["ArtistA", "Queen", "Nobody"] {
            let new_ids: Vec<String> = store
                .tracks_of_artist(artist)
                .expect("tracks_of_artist")
                .into_iter()
                .map(|t| t.id)
                .collect();
            assert_eq!(
                new_ids,
                legacy_ids_of_artist(&store, artist),
                "艺术家 {artist} 的曲目列表应与旧实现完全一致"
            );
        }
    }

    /// 真实扫描路径（apply_scan → upsert_track）应正确填充 album_id 与 track_artists，
    /// 聚合接口据此返回非空的专辑 / 艺术家（证明全新扫描的数据链路本身没问题）。
    #[test]
    fn apply_scan_populates_aggregates() {
        let mut store = test_store();
        let track = crate::library::models::Track {
            id: "t1".into(),
            title: "Song".into(),
            artists: vec!["ArtistA".into()],
            album: "AlbumA".into(),
            album_id: Some(crate::library::models::album_id_of("AlbumA", "ArtistA")),
            duration: 200.0,
            track_number: Some(1),
            year: Some(2023),
            file_path: r"D:\M\01.flac".into(),
            file_size: 1024,
            format: "flac".into(),
            bitrate: Some(1_000_000),
            sample_rate: Some(48_000),
            rating: None,
            genre: None,
            composer: None,
            disc_number: None,
            has_cover: false,
            replaygain_db: None,
            replaygain_peak: None,
            replaygain_album_db: None,
            replaygain_album_peak: None,
            added_at: 100,
            modified_at: 100,
            is_cue: false,
            cue_offset: None,
            is_sacd: false,
            sacd_track_index: 0,
            sacd_area: None,
            sacd_dsd_rate: None,
            metadata_pending: false,
            iso_placeholder: false,
            cue_source: None,
            codec: None,
            codec_profile: None,
        };
        store.apply_scan(&[track], &[]).expect("apply_scan");

        let agg = store.aggregates().expect("aggregates");
        assert_eq!(agg.albums.len(), 1, "扫描后应聚合出 1 张普通专辑");
        assert_eq!(agg.artists.len(), 1, "扫描后应聚合出 1 位艺术家");
        assert_eq!(agg.albums[0].name, "AlbumA");
        assert_eq!(agg.artists[0].name, "ArtistA");
    }

    /// 回归：旧库曲目（album_id 为空、无 track_artists）在迁移回填前应使专辑 / 艺术家列表为空，
    /// 回填后应恢复正常——对应「修复多次仍为空」的深层根因：迁移未补齐 album_id / track_artists。
    #[test]
    fn legacy_tracks_backfill_restores_aggregates() {
        let store = test_store();
        // 模拟旧版入库的曲目：无 album_id、无 track_artists，仅 artists_json 有数据
        store
            .conn
            .execute(
                "INSERT INTO tracks(id, title, album, duration, file_path, file_size, format, added_at, modified_at, artists_json, is_cue)
                 VALUES('t1','Song','OldAlbum',200.0,'D:\\M\\01.flac',1024,'flac',100,100,'[\"OldArtist\"]',0)",
                [],
            )
            .expect("insert legacy track");

        // 回填前：album_id 为 NULL、track_artists 为空 → 三列表空
        let before = store.aggregates().expect("aggregates");
        assert_eq!(before.albums.len(), 0, "回填前普通专辑应为空");
        assert_eq!(before.artists.len(), 0, "回填前艺术家应为空");

        crate::library::db::backfill_aggregates(&store.conn).expect("backfill");

        let after = store.aggregates().expect("aggregates");
        assert_eq!(after.albums.len(), 1, "回填后普通专辑应恢复 1 张");
        assert_eq!(after.artists.len(), 1, "回填后艺术家应恢复 1 位");
        assert_eq!(after.albums[0].name, "OldAlbum");
        assert_eq!(after.artists[0].name, "OldArtist");
    }

    /// 回归：用户编辑的标签在重扫后不被文件旧标签覆盖；恢复 override 后回到文件值。
    #[test]
    fn tag_overrides_survive_rescan_and_reset_restores_file_values() {
        let mut store = test_store();
        insert_song(
            &store,
            "t1",
            r"D:\M\01.flac",
            "File Title",
            "File Artist",
            "File Album",
            "flac",
            100,
        );
        let patch = TagPatch {
            title: Some("User Title".into()),
            genre: Some("Jazz".into()),
            ..Default::default()
        };
        store
            .update_track_tags(
                "t1",
                &patch,
                &["title".to_string(), "genre".to_string()],
            )
            .expect("update tags");
        let edited = store.get_track("t1").unwrap();
        assert_eq!(edited.title, "User Title");
        assert_eq!(edited.genre.as_deref(), Some("Jazz"));

        // 模拟重扫：解析出的仍是文件里的旧标签。
        let mut from_file = edited.clone();
        from_file.title = "File Title".into();
        from_file.genre = None;
        from_file.artists = vec!["File Artist".into()];
        store
            .apply_scan(std::slice::from_ref(&from_file), &[])
            .expect("rescan");
        let after_rescan = store.get_track("t1").unwrap();
        assert_eq!(after_rescan.title, "User Title", "重扫不应覆盖用户编辑的标题");
        assert_eq!(
            after_rescan.genre.as_deref(),
            Some("Jazz"),
            "重扫不应覆盖用户编辑的流派"
        );

        // 恢复：删除 override 后重扫应回到文件标签。
        store
            .clear_track_overrides("t1", &["title".to_string(), "genre".to_string()])
            .expect("clear overrides");
        store
            .apply_scan(std::slice::from_ref(&from_file), &[])
            .expect("rescan after reset");
        let restored = store.get_track("t1").unwrap();
        assert_eq!(restored.title, "File Title");
        assert_eq!(restored.genre, None);
    }

    /// 回归：重命名后以原 id rebind 路径，收藏 / 评分 / 歌单引用不丢失。
    #[test]
    fn rebind_track_paths_keeps_id_and_associations() {
        let mut store = test_store();
        insert_song(
            &store,
            "t1",
            r"D:\M\01.flac",
            "Title",
            "Artist",
            "Album",
            "flac",
            100,
        );
        store.set_favorite("t1", true).expect("favorite");
        store.set_rating("t1", Some(5)).expect("rating");
        store
            .rebind_track_paths(&[("t1".into(), r"D:\M\New Name.flac".into())])
            .expect("rebind");
        let track = store.get_track("t1").unwrap();
        assert_eq!(track.file_path, r"D:\M\New Name.flac");
        assert_eq!(track.rating, Some(5));
        assert!(store.favorite_ids().expect("favorite_ids").contains(&"t1".to_string()));
    }

    /// R-05 回归：SQL 失败（表缺失 / DB 损坏）必须返回可展示错误，绝不 panic。
    #[test]
    fn sql_failure_returns_error_instead_of_panicking() {
        let store = test_store();
        store.conn.execute("DROP TABLE favorites", []).expect("drop favorites");
        store.conn.execute("DROP TABLE recent", []).expect("drop recent");
        let err = store.favorite_ids().expect_err("缺表应返回错误而非 panic");
        assert!(matches!(err, AppError::Library(_)), "应为可展示的曲库错误: {err:?}");
        let err = store.recent().expect_err("缺表应返回错误而非 panic");
        assert!(matches!(err, AppError::Library(_)), "应为可展示的曲库错误: {err:?}");
    }

    /// 播放统计四元组落库 / 整组覆盖 / 合并（阶段 1 数据层闭环）。
    #[test]
    fn playback_stats_roundtrip_and_merge() {
        let mut store = test_store();
        assert!(store.all_playback_stats().is_empty());

        let base = PlaybackStats {
            canonical_id: "song::abc".into(),
            played_count: 2,
            skip_count: 1,
            updated_at: 100,
        };
        store.save_playback_stats(&base).expect("save base");
        assert_eq!(store.playback_stats("song::abc"), Some(base.clone()));

        // 远端较新：整组覆盖
        let newer = PlaybackStats {
            canonical_id: "song::abc".into(),
            played_count: 0,
            skip_count: 3,
            updated_at: 200,
        };
        assert_eq!(store.merge_playback_stats(&[newer.clone()]).expect("merge"), 1);
        assert_eq!(store.playback_stats("song::abc"), Some(newer));

        // 远端较旧：不覆盖（merge_stats 时间相同本地优先 / 较旧不替换）
        let stale = PlaybackStats {
            canonical_id: "song::abc".into(),
            played_count: 9,
            skip_count: 9,
            updated_at: 50,
        };
        store.merge_playback_stats(&[stale]).expect("merge stale");
        let kept = store.playback_stats("song::abc").unwrap();
        assert_eq!(kept.updated_at, 200);
        assert_eq!(kept.played_count, 0);

        // 新增条目 + 全部读取
        let other = PlaybackStats {
            canonical_id: "song::xyz".into(),
            played_count: 1,
            skip_count: 0,
            updated_at: 150,
        };
        store.save_playback_stats(&other).expect("save other");
        assert_eq!(store.all_playback_stats().len(), 2);
    }

    /// 响度统一增益源（一）：强制重分析候选 = **全部普通轨**，包含「已有内嵌
    /// ReplayGain 标签值」的曲目——旧的缺失筛选会漏掉它们，导致标签值与自算值混源。
    /// 顺序约定：未分析优先 → 已分析按 analyzed_at 由旧到新，保证反复调用持续推进。
    #[test]
    fn reanalyze_candidates_include_tagged_tracks_and_advance_by_age() {
        let store = test_store();
        insert_track(&store, "tagged", r"D:\M\tagged.flac", "a", false);
        insert_track(&store, "fresh", r"D:\M\fresh.flac", "a", false);
        insert_track(&store, "old", r"D:\M\old.flac", "a", false);
        insert_track(&store, "cue", r"D:\M\cd.cue", "a", true);
        insert_track(&store, "sacd", r"D:\M\disc.iso", "a", false);
        store
            .conn
            .execute(
                "UPDATE tracks SET replaygain_db = -3.0, replaygain_peak = 0.9 WHERE id = 'tagged'",
                [],
            )
            .expect("tag");
        store
            .conn
            .execute("UPDATE tracks SET is_sacd = 1 WHERE id = 'sacd'", [])
            .expect("sacd");
        for (id, at) in [("old", 10_i64), ("fresh", 90)] {
            store
                .conn
                .execute(
                    "INSERT INTO track_loudness(track_id, lufs, lra, peak_db, analyzed_at)
                     VALUES(?1, -14.0, 5.0, -0.2, ?2)",
                    params![id, at],
                )
                .expect("loudness");
        }

        // 缺失筛选：已有标签值的 tagged 被跳过（正是要修的漏项）
        let missing: Vec<String> = store
            .tracks_missing_replaygain(20)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(!missing.contains(&"tagged".to_string()));
        assert_eq!(missing.len(), 2);

        // 重分析候选：普通轨全收，CUE / SACD 虚拟轨仍排除
        let all: Vec<String> = store
            .tracks_reanalyze_candidates(20)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(all, vec!["tagged", "old", "fresh"]);

        // 分批推进：第一批吃掉未分析的 tagged + 最旧的 old，不重复占用配额
        let first: Vec<String> = store
            .tracks_reanalyze_candidates(2)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(first, vec!["tagged", "old"]);
    }

    /// 响度统一增益源（二）：重扫入库不得用内嵌标签值覆盖自算分析结果，
    /// 否则库内增益又会混源；从未分析过的曲目仍按标签值入库。
    #[test]
    fn upsert_keeps_self_computed_gain_over_embedded_tag() {
        let mut store = test_store();
        insert_track(&store, "t1", r"D:\M\t1.flac", "a", false);
        let mut track = store.get_track("t1").expect("track");
        track.replaygain_db = Some(-3.0);
        track.replaygain_peak = Some(0.90);

        // 首次入库：无响度分析结果 → 采用内嵌标签值
        {
            let tx = store.conn.transaction().expect("tx");
            upsert_track(&tx, &track).expect("upsert tag");
            tx.commit().expect("commit");
        }
        let stored = store.get_track("t1").expect("track");
        assert_eq!(stored.replaygain_db, Some(-3.0));

        // 后台分析写回自算增益
        store.set_loudness("t1", -20.0, 6.0, Some(-0.1)).expect("loudness");
        store
            .update_replaygain("t1", Some(7.0), Some(0.891_250_9))
            .expect("update rg");

        // 再扫一次（标签值仍是 -3.0）：自算值必须保留
        {
            let tx = store.conn.transaction().expect("tx");
            upsert_track(&tx, &track).expect("upsert again");
            tx.commit().expect("commit");
        }
        let kept = store.get_track("t1").expect("track");
        assert_eq!(kept.replaygain_db, Some(7.0));
        assert!((kept.replaygain_peak.unwrap() - 0.891_250_9).abs() < 1e-6);
    }
}

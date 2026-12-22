//! Интеграция с F_ckCensor: локальный IPC с приложением F_ckCensor, загрузка list_v2.json,
//! подмена аудиопотоков, текстов песен, метаданных, поиск и синхронизация лайков/истории.

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, Once, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::api::types::{parse_album, parse_track, s, str_of, Album, Card, Track, album_card};
use crate::config::{cache_dir, chain, log};

const LIST_URL: &str = "https://raw.githubusercontent.com/fcensor-data/FkCensorData/refs/heads/main/list_v2.json";
const COMMITS_URL: &str = "https://api.github.com/repos/fcensor-data/FkCensorData/commits/main";
const COMPAT_VERSION: &str = "2.0.0";
const CUSTOM_BASE: u64 = 600_000_000_000_000;
const CUSTOM_LIMIT: u64 = 1_000_000;
const BASE_CUSTOM_MAX: u64 = CUSTOM_BASE + CUSTOM_LIMIT * 2;
const SYNC_INTERVAL: Duration = Duration::from_secs(2);
const LIST_REFRESH_INTERVAL: Duration = Duration::from_secs(600);
const RECHECK_INTERVAL: Duration = Duration::from_secs(60);

static INIT: Once = Once::new();
static LOCAL_ENABLED: AtomicBool = AtomicBool::new(true);
static ENABLED: AtomicBool = AtomicBool::new(false);
static SYNC_OK: AtomicBool = AtomicBool::new(false);
static REACHABLE: AtomicBool = AtomicBool::new(true);
static LIST_LOAD_OK: AtomicBool = AtomicBool::new(false);
static LIST_LOADED_AT: AtomicI64 = AtomicI64::new(0);
static LIST_LOADING: AtomicBool = AtomicBool::new(false);
static RELOAD_SIGNAL: AtomicBool = AtomicBool::new(false);
static LIKES_REV: AtomicI64 = AtomicI64::new(0);

static DATA: RwLock<Option<ListData>> = RwLock::new(None);
static STATE: OnceLock<Mutex<SyncState>> = OnceLock::new();

fn state() -> &'static Mutex<SyncState> {
    STATE.get_or_init(Default::default)
}

#[derive(Clone, Debug)]
pub struct Replacement {
    pub url: String,
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LikeEntry {
    pub id: String,
    #[serde(default, rename = "albumId")]
    pub album_id: String,
    #[serde(default)]
    pub timestamp: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LikeOp {
    pub op: String,
    pub uid: String,
    pub id: String,
    #[serde(rename = "albumId")]
    pub album_id: String,
    pub timestamp: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub artwork: String,
    pub playing: bool,
    #[serde(rename = "trackId")]
    pub track_id: String,
    pub replaced: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(rename = "albumId", skip_serializing_if = "String::is_empty")]
    pub album_id: String,
    #[serde(rename = "artistId", skip_serializing_if = "String::is_empty")]
    pub artist_id: String,
    #[serde(rename = "durationMs", skip_serializing_if = "is_zero_u64")]
    pub duration_ms: u64,
    #[serde(rename = "positionMs")]
    pub position_ms: u64,
    #[serde(rename = "positionKnown")]
    pub position_known: bool,
    pub local: bool,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Serialize)]
struct PendingEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "trackId")]
    track_id: String,
    cover: String,
    title: String,
    artist: String,
    local: bool,
    #[serde(skip)]
    url: String,
}

#[derive(Serialize)]
struct SyncRequest {
    #[serde(rename = "ymVersion")]
    ym_version: String,
    #[serde(rename = "listCount")]
    list_count: usize,
    reachable: bool,
    #[serde(rename = "nowPlaying")]
    now_playing: Option<NowPlaying>,
    events: Vec<PendingEvent>,
    #[serde(rename = "listLoadedAt")]
    list_loaded_at: i64,
    #[serde(rename = "listLoadOk")]
    list_load_ok: bool,
    #[serde(rename = "likeOps", skip_serializing_if = "Vec::is_empty")]
    like_ops: Vec<LikeOp>,
    #[serde(rename = "likesRev")]
    likes_rev: i64,
}

#[derive(Deserialize)]
struct SyncResponse {
    #[serde(default)]
    enabled: bool,
    #[serde(default, rename = "reloadList")]
    reload_list: i64,
    #[serde(default)]
    likes: Option<HashMap<String, Vec<LikeEntry>>>,
    #[serde(default, rename = "likesRev")]
    likes_rev: i64,
}

#[derive(Deserialize)]
struct IpcInfo {
    port: u16,
    token: String,
}

#[derive(Clone, Debug)]
pub struct Insertion {
    pub release_id: String,
    pub index: Option<i64>,
}

#[derive(Default)]
struct MetaStore {
    tracks: HashMap<String, Value>,
    albums: HashMap<String, Value>,
    artists: HashMap<String, Value>,
    insertions_tracks: HashMap<String, Vec<Insertion>>,
    insertions_albums: HashMap<String, Vec<Insertion>>,
    track_albums: HashMap<String, String>,
    album_track_artists: HashMap<String, Value>,
}

struct ListData {
    replacements: HashMap<String, Replacement>,
    meta: MetaStore,
}

#[derive(Default)]
struct SyncState {
    uid: String,
    now_playing: Option<NowPlaying>,
    events: Vec<PendingEvent>,
    like_ops: Vec<LikeOp>,
    likes: HashMap<String, Vec<LikeEntry>>,
    ghosts: HashSet<String>,
    last_sha: Option<String>,
    last_etag: Option<String>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn httpsify(url: &str) -> String {
    if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

fn with_v(url: &str, v: Option<&Value>) -> String {
    let Some(v) = v else { return url.to_string() };
    let vs = match v {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return url.to_string(),
    };
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}v={vs}")
}

fn compare_versions(a: &str, b: &str) -> i32 {
    let pa: Vec<u64> = a.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    let pb: Vec<u64> = b.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    for i in 0..pa.len().max(pb.len()) {
        let na = *pa.get(i).unwrap_or(&0);
        let nb = *pb.get(i).unwrap_or(&0);
        if na != nb {
            return if na < nb { -1 } else { 1 };
        }
    }
    0
}

fn version_satisfies(actual: &str, constraint: &str) -> bool {
    let c = constraint.trim();
    if c.is_empty() {
        return true;
    }
    let (op, ver) = if let Some(v) = c.strip_prefix(">=") {
        (">=", v.trim())
    } else if let Some(v) = c.strip_prefix("<=") {
        ("<=", v.trim())
    } else if let Some(v) = c.strip_prefix("!=") {
        ("!=", v.trim())
    } else if let Some(v) = c.strip_prefix('>') {
        (">", v.trim())
    } else if let Some(v) = c.strip_prefix('<') {
        ("<", v.trim())
    } else if let Some(v) = c.strip_prefix('=') {
        ("=", v.trim())
    } else if let Some(v) = c.strip_prefix('^') {
        ("^", v.trim())
    } else if let Some(v) = c.strip_prefix('~') {
        ("~", v.trim())
    } else {
        (">=", c)
    };
    let cmp = compare_versions(actual, ver);
    match op {
        ">" => cmp > 0,
        ">=" => cmp >= 0,
        "<" => cmp < 0,
        "<=" => cmp <= 0,
        "=" => cmp == 0,
        "!=" => cmp != 0,
        "^" | "~" => {
            if cmp < 0 {
                return false;
            }
            let parts: Vec<u64> = ver.split('.').map(|x| x.parse().unwrap_or(0)).collect();
            let major = *parts.first().unwrap_or(&0);
            let minor = *parts.get(1).unwrap_or(&0);
            let patch = *parts.get(2).unwrap_or(&0);
            let upper = if op == "^" {
                if major > 0 || parts.len() == 1 {
                    format!("{}.0.0", major + 1)
                } else if minor > 0 || parts.len() == 2 {
                    format!("0.{}.0", minor + 1)
                } else {
                    format!("0.0.{}", patch + 1)
                }
            } else if parts.len() == 1 {
                format!("{}.0.0", major + 1)
            } else {
                format!("{}.{}.0", major, minor + 1)
            };
            compare_versions(actual, &upper) < 0
        }
        _ => false,
    }
}

fn source_supported(source: &Value) -> bool {
    let Some(sv) = source.get("supportedVersions") else { return true };
    if sv.is_null() {
        return true;
    }
    if let Some(arr) = sv.as_array() {
        return arr
            .iter()
            .filter_map(|x| x.as_str())
            .all(|c| version_satisfies(COMPAT_VERSION, c));
    }
    if let Some(s) = sv.as_str() {
        return s.split('&').all(|c| version_satisfies(COMPAT_VERSION, c));
    }
    true
}

fn id_of(v: &Value) -> String {
    if let Some(id) = s(Some(v)) {
        return id.split(':').next().unwrap_or("").to_string();
    }
    s(v.get("id"))
        .map(|id| id.split(':').next().unwrap_or("").to_string())
        .unwrap_or_default()
}

fn parse_list_v2(json: &Value) -> ListData {
    let mut storages: Vec<&Value> = Vec::new();
    let mut meta = MetaStore::default();

    for source in json.get("sources").and_then(Value::as_array).into_iter().flatten() {
        if !source_supported(source) {
            continue;
        }
        for (k, v) in source.get("tracks").and_then(Value::as_object).into_iter().flatten() {
            meta.tracks.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for (k, v) in source.get("albums").and_then(Value::as_object).into_iter().flatten() {
            meta.albums.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for (k, v) in source.get("artists").and_then(Value::as_object).into_iter().flatten() {
            meta.artists.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for (artist_id, ins) in source.get("artistsInsertions").and_then(Value::as_object).into_iter().flatten() {
            for item in ins.get("tracks").and_then(Value::as_array).into_iter().flatten() {
                if let Some(rid) = s(item.get("releaseId")) {
                    meta.insertions_tracks.entry(artist_id.clone()).or_default().push(Insertion {
                        release_id: rid,
                        index: item.get("index").and_then(Value::as_i64),
                    });
                }
            }
            for item in ins.get("albums").and_then(Value::as_array).into_iter().flatten() {
                if let Some(rid) = s(item.get("releaseId")) {
                    meta.insertions_albums.entry(artist_id.clone()).or_default().push(Insertion {
                        release_id: rid,
                        index: item.get("index").and_then(Value::as_i64),
                    });
                }
            }
        }
        if let Some(ts) = source.get("tracksStorages").and_then(Value::as_array) {
            let mut combined: Vec<&Value> = ts.iter().collect();
            combined.extend(storages);
            storages = combined;
        }
    }

    let mut set_duration = |track_id: &str, dur: Option<u64>| {
        if let Some(d) = dur {
            let entry = meta.tracks.entry(track_id.to_string()).or_insert_with(|| json!({}));
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("durationMs".to_string(), json!(d));
            }
        }
    };

    let mut replacements: HashMap<String, Replacement> = HashMap::new();
    for storage in storages {
        let template = storage.get("urlTemplate").and_then(Value::as_str);
        let from_template = |raw: Option<&Value>| -> Option<String> {
            let raw = raw?;
            match raw {
                Value::Number(n) => template.map(|t| t.replace("%%", &n.to_string())),
                Value::String(st) => {
                    if st.is_empty() {
                        None
                    } else if !st.contains("://") {
                        template.map(|t| t.replace("%%", st))
                    } else {
                        Some(st.clone())
                    }
                }
                _ => None,
            }
        };

        for (track_id, value) in storage.get("tracks").and_then(Value::as_object).into_iter().flatten() {
            if replacements.contains_key(track_id) {
                continue;
            }
            let (raw_url, v, dur) = if value.is_object() {
                (
                    from_template(value.get("url")),
                    value.get("v"),
                    value.get("durationMs").and_then(Value::as_u64),
                )
            } else {
                (from_template(Some(value)), None, None)
            };
            if let Some(raw) = raw_url {
                let url = httpsify(&with_v(&raw, v));
                replacements.insert(track_id.clone(), Replacement { url, duration_ms: dur });
                set_duration(track_id, dur);
            }
        }

        let Some(tpl) = template else { continue };
        for item in storage.get("trackIds").and_then(Value::as_array).into_iter().flatten() {
            let (track_id, v, dur) = if item.is_object() {
                let Some(id) = s(item.get("id")) else { continue };
                (id, item.get("v"), item.get("durationMs").and_then(Value::as_u64))
            } else {
                let Some(id) = s(Some(item)) else { continue };
                (id, None, None)
            };
            if replacements.contains_key(&track_id) {
                continue;
            }
            let url = httpsify(&with_v(&tpl.replace("%%", &track_id), v));
            replacements.insert(track_id.clone(), Replacement { url, duration_ms: dur });
            set_duration(&track_id, dur);
        }
    }

    post_process_meta(&mut meta);
    ListData { replacements, meta }
}

fn post_process_meta(meta: &mut MetaStore) {
    // Вычисляем исполнителей для удалённых альбомов по трекам
    let album_ids: Vec<String> = meta.albums.keys().cloned().collect();
    for aid in &album_ids {
        let Some(album) = meta.albums.get(aid) else { continue };
        let has_artists = album.get("artists").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
        if has_artists {
            continue;
        }
        let Some(vols) = album.get("volumes").and_then(Value::as_array) else { continue };
        let mut counts: HashMap<String, (usize, Value)> = HashMap::new();
        for vol in vols {
            for item in vol.as_array().into_iter().flatten() {
                let tid = id_of(item);
                let Some(t) = meta.tracks.get(&tid) else { continue };
                let Some(arts) = t.get("artists").and_then(Value::as_array).filter(|a| !a.is_empty()) else {
                    continue;
                };
                let key = arts
                    .iter()
                    .filter_map(|a| s(a.get("id")))
                    .collect::<Vec<_>>()
                    .join(",");
                counts
                    .entry(key)
                    .and_modify(|(c, _)| *c += 1)
                    .or_insert_with(|| (1, Value::Array(arts.clone())));
            }
        }
        if let Some((_, (_, best_arts))) = counts.into_iter().max_by_key(|(_, (c, _))| *c) {
            meta.album_track_artists.insert(aid.clone(), best_arts);
        }
    }

    // Вставки из __fckCensor.insertionIndex у треков и альбомов
    for (tid, t) in &meta.tracks {
        if let Some(idx_val) = t.pointer("/__fckCensor/insertionIndex").filter(|v| !v.is_null()) {
            let idx = idx_val.as_i64();
            for a in t.get("artists").and_then(Value::as_array).into_iter().flatten() {
                if let Some(ar_id) = s(a.get("id")) {
                    meta.insertions_tracks.entry(ar_id).or_default().push(Insertion {
                        release_id: tid.clone(),
                        index: idx,
                    });
                }
            }
        }
    }
    for aid in &album_ids {
        let Some(a) = meta.albums.get(aid) else { continue };
        if let Some(idx_val) = a.pointer("/__fckCensor/insertionIndex").filter(|v| !v.is_null()) {
            let idx = idx_val.as_i64();
            let arts = a
                .get("artists")
                .and_then(Value::as_array)
                .filter(|x| !x.is_empty())
                .or_else(|| meta.album_track_artists.get(aid).and_then(Value::as_array));
            for ar in arts.into_iter().flatten() {
                if let Some(ar_id) = s(ar.get("id")) {
                    meta.insertions_albums.entry(ar_id).or_default().push(Insertion {
                        release_id: aid.clone(),
                        index: idx,
                    });
                }
            }
        }
    }

    // Связь trackAlbums и проброс обложки альбома в трек
    for aid in &album_ids {
        let (cover, vols) = {
            let Some(album) = meta.albums.get(aid) else { continue };
            (
                album.get("coverUri").and_then(Value::as_str).map(String::from),
                album.get("volumes").and_then(Value::as_array).cloned(),
            )
        };
        let Some(vols) = vols else { continue };
        for vol in vols {
            for item in vol.as_array().into_iter().flatten() {
                let tid = id_of(item);
                if tid.is_empty() {
                    continue;
                }
                meta.track_albums.entry(tid.clone()).or_insert_with(|| aid.clone());
                if let (Some(cov), Some(t)) = (&cover, meta.tracks.get_mut(&tid)) {
                    if let Some(obj) = t.as_object_mut() {
                        if !obj.is_empty() && !obj.contains_key("coverUri") {
                            obj.insert("coverUri".into(), Value::String(cov.clone()));
                        }
                    }
                }
            }
        }
    }
}

fn cache_list_path() -> PathBuf {
    cache_dir().join("fkcensor_list.json")
}

fn load_cached_list() {
    let Ok(bytes) = std::fs::read(cache_list_path()) else { return };
    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else { return };
    let parsed = parse_list_v2(&json);
    let count = parsed.replacements.len();
    *DATA.write().unwrap() = Some(parsed);
    if count > 0 {
        LIST_LOAD_OK.store(true, Ordering::Relaxed);
    }
    log(format!("F_ckCensor: загружен локальный кэш списка ({count} треков)"));
}

fn fetch_list(http: &Client, fresh: bool) {
    if LIST_LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = now_ms();
    let res = (|| -> Result<Option<ListData>, String> {
        let mut not_modified = false;
        let sha = {
            let (prev_sha, prev_etag) = {
                let st = state().lock().unwrap();
                (st.last_sha.clone(), st.last_etag.clone())
            };
            let mut rb = http
                .get(COMMITS_URL)
                .header("Accept", "application/vnd.github.sha")
                .header("User-Agent", "yamusic-rs-fkcensor");
            if let Some(etag) = &prev_etag {
                rb = rb.header("If-None-Match", etag);
            }
            match rb.send() {
                Ok(r) if r.status().as_u16() == 200 => {
                    let etag = r
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    let body = r.text().map_err(|e| e.to_string())?;
                    let sha = body.trim().to_string();
                    if sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                        let mut st = state().lock().unwrap();
                        st.last_etag = etag.or_else(|| Some(format!("\"{sha}\"")));
                        st.last_sha = Some(sha.clone());
                        Some(sha)
                    } else {
                        prev_sha
                    }
                }
                Ok(r) if r.status().as_u16() == 304 => {
                    not_modified = true;
                    prev_sha
                }
                _ => None,
            }
        };

        if not_modified && !fresh && DATA.read().unwrap().as_ref().is_some_and(|d| !d.replacements.is_empty()) {
            return Ok(None);
        }

        let url = match sha {
            Some(sha) => format!("https://raw.githubusercontent.com/fcensor-data/FkCensorData/{sha}/list_v2.json"),
            None if fresh => format!("{LIST_URL}?t={}", now_ms()),
            None => LIST_URL.to_string(),
        };
        let resp = http.get(&url).send().map_err(|e| chain(&e))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let bytes = resp.bytes().map_err(|e| chain(&e))?;
        let json: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let parsed = parse_list_v2(&json);
        if parsed.replacements.is_empty() && DATA.read().unwrap().as_ref().is_some_and(|d| !d.replacements.is_empty()) {
            return Err("список замен пуст — оставляю прошлый".into());
        }
        let _ = std::fs::create_dir_all(cache_dir());
        let _ = std::fs::write(cache_list_path(), &bytes);
        Ok(Some(parsed))
    })();

    match res {
        Ok(Some(parsed)) => {
            let count = parsed.replacements.len();
            *DATA.write().unwrap() = Some(parsed);
            LIST_LOAD_OK.store(count > 0, Ordering::Relaxed);
            log(format!("F_ckCensor: список замен обновлён ({count} треков)"));
        }
        Ok(None) => {
            LIST_LOAD_OK.store(true, Ordering::Relaxed);
        }
        Err(e) => {
            if DATA.read().unwrap().as_ref().is_none_or(|d| d.replacements.is_empty()) {
                LIST_LOAD_OK.store(false, Ordering::Relaxed);
            }
            log(format!("F_ckCensor: не удалось загрузить list_v2.json: {e}"));
        }
    }
    LIST_LOADED_AT.store(started, Ordering::Relaxed);
    LIST_LOADING.store(false, Ordering::SeqCst);
}

fn ipc_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        paths.push(base.join("F_ckCensor").join("ipc.json"));
        paths.push(base.join("FkCensor").join("ipc.json"));
    } else if let Ok(home) = std::env::var("HOME") {
        paths.push(PathBuf::from(home).join("Library/Application Support/F_ckCensor/ipc.json"));
    }
    paths
}

fn read_ipc() -> Option<IpcInfo> {
    for p in ipc_paths() {
        if let Ok(bytes) = std::fs::read(p) {
            if let Ok(info) = serde_json::from_slice::<IpcInfo>(&bytes) {
                return Some(info);
            }
        }
    }
    None
}

fn check_url_ok(http: &Client, url: &str) -> bool {
    if let Ok(r) = http.head(url).timeout(Duration::from_secs(10)).send() {
        if r.status().is_success() || r.status().as_u16() == 405 {
            return true;
        }
    }
    http.get(url)
        .header(reqwest::header::RANGE, "bytes=0-0")
        .timeout(Duration::from_secs(10))
        .send()
        .is_ok_and(|r| r.status().is_success() || r.status().as_u16() == 206)
}

fn sync_once(http: &Client) {
    let Some(ipc) = read_ipc() else {
        if SYNC_OK.swap(false, Ordering::Relaxed) {
            log("F_ckCensor: внешнее приложение закрыто, продолжаю встроенную подмену");
        }
        ENABLED.store(false, Ordering::Relaxed);
        return;
    };

    let (now_playing, pending_events, pending_likes) = {
        let mut st = state().lock().unwrap();
        let np = st.now_playing.clone();
        let evs = std::mem::take(&mut st.events);
        let likes = st.like_ops.clone();
        (np, evs, likes)
    };

    let mut checked_events = Vec::with_capacity(pending_events.len());
    for mut e in pending_events {
        let ok = if e.kind == "replaced" {
            true
        } else if e.url.is_empty() {
            false
        } else {
            let ok = check_url_ok(http, &e.url);
            if !ok {
                REACHABLE.store(false, Ordering::Relaxed);
            }
            ok
        };
        if !ok {
            e.kind = "failed".to_string();
        }
        checked_events.push(e);
    }

    let list_count = DATA.read().unwrap().as_ref().map_or(0, |d| d.replacements.len());
    let req = SyncRequest {
        ym_version: format!("{} (RS)", env!("CARGO_PKG_VERSION")),
        list_count,
        reachable: REACHABLE.load(Ordering::Relaxed),
        now_playing,
        events: checked_events,
        list_loaded_at: LIST_LOADED_AT.load(Ordering::Relaxed),
        list_load_ok: LIST_LOAD_OK.load(Ordering::Relaxed),
        like_ops: pending_likes.clone(),
        likes_rev: LIKES_REV.load(Ordering::Relaxed),
    };

    let url = format!("http://127.0.0.1:{}/ym/sync", ipc.port);
    let resp = http
        .post(&url)
        .header("X-FkCensor-Token", &ipc.token)
        .timeout(Duration::from_secs(3))
        .json(&req)
        .send();

    match resp.and_then(|r| r.error_for_status()) {
        Ok(r) => match r.json::<SyncResponse>() {
            Ok(sr) => {
                let was_ok = SYNC_OK.swap(true, Ordering::Relaxed);
                let prev_en = ENABLED.swap(sr.enabled, Ordering::Relaxed);
                if !was_ok || prev_en != sr.enabled {
                    log(format!(
                        "F_ckCensor: связь установлена, подмена {}",
                        if sr.enabled { "включена" } else { "на паузе" }
                    ));
                }
                let mut st = state().lock().unwrap();
                if !pending_likes.is_empty() && st.like_ops.len() >= pending_likes.len() {
                    st.like_ops.drain(0..pending_likes.len());
                }
                if let Some(likes) = sr.likes {
                    st.likes = likes;
                }
                if sr.likes_rev > 0 {
                    LIKES_REV.store(sr.likes_rev, Ordering::Relaxed);
                }
                if sr.reload_list > LIST_LOADED_AT.load(Ordering::Relaxed) {
                    RELOAD_SIGNAL.store(true, Ordering::Relaxed);
                }
            }
            Err(e) => {
                log(format!("F_ckCensor: ошибка ответа /ym/sync: {e}"));
            }
        },
        Err(_) => {
            if SYNC_OK.swap(false, Ordering::Relaxed) {
                log("F_ckCensor: потеряна связь с приложением");
            }
            ENABLED.store(false, Ordering::Relaxed);
        }
    }
}

/// Запустить фоновую синхронизацию с F_ckCensor и загрузку базы замен (один раз на процесс).
pub fn ensure_started() {
    if cfg!(test) {
        return;
    }
    INIT.call_once(|| {
        load_cached_list();
        let http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        // Быстрая начальная синхронизация, чтобы узнать состояние enabled ещё до первых запросов API.
        sync_once(&http);

        std::thread::Builder::new()
            .name("fkcensor-list".into())
            .spawn(|| {
                let net_http = Client::builder()
                    .timeout(Duration::from_secs(60))
                    .user_agent("F_ckCensor-RS")
                    .build()
                    .unwrap_or_else(|_| Client::new());
                fetch_list(&net_http, false);
                let mut last_refresh = std::time::Instant::now();
                let mut last_recheck = std::time::Instant::now();
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    if RELOAD_SIGNAL.swap(false, Ordering::Relaxed) {
                        fetch_list(&net_http, true);
                        last_refresh = std::time::Instant::now();
                    } else if last_refresh.elapsed() >= LIST_REFRESH_INTERVAL {
                        fetch_list(&net_http, false);
                        last_refresh = std::time::Instant::now();
                    }
                    if !REACHABLE.load(Ordering::Relaxed) && last_recheck.elapsed() >= RECHECK_INTERVAL {
                        last_recheck = std::time::Instant::now();
                        let sample = DATA
                            .read()
                            .unwrap()
                            .as_ref()
                            .and_then(|d| d.replacements.values().next().map(|r| r.url.clone()));
                        if let Some(u) = sample {
                            if check_url_ok(&net_http, &u) {
                                REACHABLE.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            })
            .ok();

        std::thread::Builder::new()
            .name("fkcensor-ipc".into())
            .spawn(move || loop {
                std::thread::sleep(SYNC_INTERVAL);
                sync_once(&http);
            })
            .ok();
    });
}

pub fn set_local_enabled(on: bool) {
    LOCAL_ENABLED.store(on, Ordering::Relaxed);
    if on && list_count() == 0 {
        RELOAD_SIGNAL.store(true, Ordering::Relaxed);
    }
}

pub fn local_enabled() -> bool {
    LOCAL_ENABLED.load(Ordering::Relaxed)
}

pub fn request_reload() {
    RELOAD_SIGNAL.store(true, Ordering::Relaxed);
    ensure_started();
}

pub fn status_text() -> String {
    if !LOCAL_ENABLED.load(Ordering::Relaxed) {
        return "Выключено".into();
    }
    let count = list_count();
    let ipc_note = if SYNC_OK.load(Ordering::Relaxed) {
        " • IPC подключён"
    } else {
        ""
    };
    if LIST_LOADING.load(Ordering::Relaxed) && count == 0 {
        format!("Загрузка базы FkCensorData…{ipc_note}")
    } else if count > 0 {
        format!("Встроено • база: {count} треков{ipc_note}")
    } else if LIST_LOADED_AT.load(Ordering::Relaxed) > 0 && !LIST_LOAD_OK.load(Ordering::Relaxed) {
        format!("Не удалось загрузить базу — проверьте сеть{ipc_note}")
    } else {
        format!("Ожидание загрузки базы…{ipc_note}")
    }
}

pub fn enabled() -> bool {
    ensure_started();
    LOCAL_ENABLED.load(Ordering::Relaxed)
}

pub fn connected() -> bool {
    SYNC_OK.load(Ordering::Relaxed)
}

pub fn list_count() -> usize {
    DATA.read().unwrap().as_ref().map_or(0, |d| d.replacements.len())
}

pub fn is_custom_id(id: &str) -> bool {
    let base = id.split(':').next().unwrap_or(id);
    base.parse::<u64>()
        .is_ok_and(|n| (CUSTOM_BASE..BASE_CUSTOM_MAX).contains(&n))
}

pub fn is_ghost_or_custom(id: &str) -> bool {
    let base = id.split(':').next().unwrap_or(id);
    is_custom_id(base) || state().lock().unwrap().ghosts.contains(base)
}

pub fn mark_ghost(id: &str) {
    let base = id.split(':').next().unwrap_or(id).to_string();
    if !base.is_empty() {
        state().lock().unwrap().ghosts.insert(base);
    }
}

pub fn replacement_url(track_id: &str) -> Option<(String, Option<u64>)> {
    if !enabled() {
        return None;
    }
    let id = track_id.split(':').next().unwrap_or(track_id);
    let guard = DATA.read().unwrap();
    guard
        .as_ref()?
        .replacements
        .get(id)
        .map(|r| (r.url.clone(), r.duration_ms))
}

pub fn has_replacement(track_id: &str) -> bool {
    replacement_url(track_id).is_some()
}

pub fn format_from_url(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    if base.ends_with(".flac") {
        "FLAC".into()
    } else if base.ends_with(".m4a") || base.ends_with(".mp4") || base.ends_with(".aac") {
        "AAC".into()
    } else if base.ends_with(".ogg") || base.ends_with(".opus") {
        "OGG".into()
    } else {
        "MP3".into()
    }
}

pub fn lyrics_source(track_id: &str) -> Option<(String, bool)> {
    if !enabled() {
        return None;
    }
    let guard = DATA.read().unwrap();
    let t = guard.as_ref()?.meta.tracks.get(track_id)?;
    let raw = t.pointer("/__fckCensor/lyrics").and_then(Value::as_str)?;
    if raw.is_empty() {
        return None;
    }
    let url = httpsify(raw);
    let is_lrc = url
        .split(['?', '#'])
        .next()
        .unwrap_or(&url)
        .to_ascii_lowercase()
        .ends_with(".lrc");
    Some((url, is_lrc))
}

pub fn set_uid(uid: &str) {
    if !uid.is_empty() {
        state().lock().unwrap().uid = uid.to_string();
    }
}

pub fn set_now_playing(np: Option<NowPlaying>) {
    ensure_started();
    state().lock().unwrap().now_playing = np;
}

pub fn update_playback(track: Option<&Track>, playing: bool, pos_sec: f32) {
    if !enabled() {
        return;
    }
    let pos_ms = (pos_sec.max(0.0) * 1000.0) as u64;
    let tid = track.map(|t| t.id.as_str()).unwrap_or("");
    {
        let st = state().lock().unwrap();
        match (&st.now_playing, track) {
            (None, None) => return,
            (Some(prev), Some(_))
                if prev.track_id == tid
                    && prev.playing == playing
                    && prev.position_ms / 1000 == pos_ms / 1000 =>
            {
                return;
            }
            _ => {}
        }
    }
    let np = track.map(|t| NowPlaying {
        title: t.title.clone(),
        artist: t.artists.clone(),
        artwork: t.cover_url(400).unwrap_or_default(),
        playing,
        track_id: t.id.clone(),
        replaced: has_replacement(&t.id),
        album: t.album_title.clone(),
        album_id: t.album_id.clone().unwrap_or_default(),
        artist_id: t.artist_list.first().map(|a| a.id.clone()).unwrap_or_default(),
        duration_ms: t.duration_ms,
        position_ms: pos_ms,
        position_known: t.duration_ms > 0,
        local: false,
    });
    state().lock().unwrap().now_playing = np;
}

pub fn push_event(ok: bool, track: &Track, url: &str) {
    ensure_started();
    let cover = track.cover_url(400).unwrap_or_default();
    let ev = PendingEvent {
        kind: if ok { "replaced".into() } else { "failed".into() },
        track_id: track.id.clone(),
        cover,
        title: track.title.clone(),
        artist: track.artists.clone(),
        local: false,
        url: url.to_string(),
    };
    state().lock().unwrap().events.push(ev);
}

fn without_meta(v: &Value) -> Value {
    let mut c = v.clone();
    if let Some(obj) = c.as_object_mut() {
        obj.remove("__fckCensor");
    }
    c
}

fn assign_obj(dst: &mut Value, src: &Value) {
    let (Some(d), Some(s)) = (dst.as_object_mut(), src.as_object()) else { return };
    for (k, v) in s {
        d.insert(k.clone(), v.clone());
    }
}

fn build_album_spoof(meta: &MetaStore, id: &str) -> Option<Value> {
    let raw = meta.albums.get(id)?;
    let mut a = without_meta(raw);
    let obj = a.as_object_mut()?;
    if let Some(vols) = obj.get("volumes").and_then(Value::as_array) {
        let count: usize = vols
            .iter()
            .filter_map(Value::as_array)
            .map(Vec::len)
            .sum();
        obj.insert("trackCount".into(), json!(count));
        obj.insert("type".into(), json!(if count > 1 { "album" } else { "single" }));
    }
    obj.remove("volumes");
    if let Some(cov) = obj.get("coverUri").and_then(Value::as_str).map(String::from) {
        obj.entry("ogImage").or_insert_with(|| Value::String(cov.clone()));
        obj.entry("cover").or_insert_with(|| json!({ "uri": cov }));
    }
    if !obj.contains_key("artists") || obj.get("artists").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        if let Some(arts) = meta.album_track_artists.get(id) {
            obj.insert("artists".into(), arts.clone());
        }
    }
    if !obj.contains_key("year") {
        if let Some(y) = obj
            .get("releaseDate")
            .and_then(Value::as_str)
            .and_then(|d| d.get(..4))
            .and_then(|y| y.parse::<u64>().ok())
        {
            obj.insert("year".into(), json!(y));
        }
    }
    Some(a)
}

/// Подмена JSON-объекта трека перед `parse_track`.
pub fn apply_track_json<'a>(v: &'a Value) -> Cow<'a, Value> {
    if !enabled() {
        return Cow::Borrowed(v);
    }
    let Some(id_raw) = s(v.get("id")) else { return Cow::Borrowed(v) };
    let id = id_raw.split(':').next().unwrap_or(&id_raw);

    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return Cow::Borrowed(v) };

    let has_rep = data.replacements.contains_key(id);
    let raw_meta = data.meta.tracks.get(id);
    let moved_album = data.meta.track_albums.get(id);
    let track_album_spoof = v
        .pointer("/albums/0/id")
        .and_then(|x| s(Some(x)))
        .and_then(|aid| build_album_spoof(&data.meta, &aid));

    if !has_rep && raw_meta.is_none() && moved_album.is_none() && track_album_spoof.is_none() {
        return Cow::Borrowed(v);
    }

    let mut out = v.clone();
    if let Some(m) = raw_meta {
        let s_clean = without_meta(m);
        if let Some(cov) = s_clean.get("coverUri").and_then(Value::as_str).map(String::from) {
            if let Some(obj) = out.as_object_mut() {
                obj.entry("ogImage").or_insert_with(|| Value::String(cov));
            }
        }
        assign_obj(&mut out, &s_clean);
    }

    if has_rep {
        if out.get("available").and_then(Value::as_bool) == Some(false) || out.get("error").is_some() {
            mark_ghost(id);
        }
        if let Some(obj) = out.as_object_mut() {
            obj.insert("available".into(), Value::Bool(true));
            obj.remove("error");
            if let Some(rep) = data.replacements.get(id) {
                if let Some(d) = rep.duration_ms {
                    obj.insert("durationMs".into(), json!(d));
                }
            }
        }
    }

    if let Some(raw) = raw_meta {
        if let Some(lyr) = raw.pointer("/__fckCensor/lyrics").and_then(Value::as_str).filter(|l| !l.is_empty()) {
            let sync = lyr.split(['?', '#']).next().unwrap_or(lyr).to_ascii_lowercase().ends_with(".lrc");
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "lyricsInfo".into(),
                    json!({ "hasAvailableTextLyrics": true, "hasAvailableSyncLyrics": sync }),
                );
                obj.insert("lyricsAvailable".into(), Value::Bool(true));
            }
        }
    }

    // Применить подмену к вложенным альбомам
    if let Some(albums) = out.get_mut("albums").and_then(Value::as_array_mut) {
        if albums.is_empty() {
            if let Some(aid) = moved_album {
                if let Some(mut al) = build_album_spoof(&data.meta, aid) {
                    if let Some(obj) = al.as_object_mut() {
                        obj.insert("id".into(), json!(aid.parse::<u64>().unwrap_or(0)));
                        obj.entry("title").or_insert_with(|| json!(""));
                    }
                    albums.push(al);
                }
            }
        } else {
            for al in albums.iter_mut() {
                if let Some(aid) = s(al.get("id")) {
                    if let Some(sp) = build_album_spoof(&data.meta, &aid) {
                        assign_obj(al, &sp);
                    }
                }
            }
        }
        if let Some(a0) = albums.first() {
            let uri = a0
                .pointer("/cover/uri")
                .or_else(|| a0.get("coverUri"))
                .or_else(|| a0.get("ogImage"))
                .and_then(Value::as_str)
                .map(String::from);
            let s_has_cov = raw_meta.is_some_and(|r| r.get("coverUri").is_some() || r.get("ogImage").is_some());
            if !s_has_cov {
                if let Some(uri) = uri {
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert("coverUri".into(), Value::String(uri));
                    }
                }
            }
        }
    } else if let Some(aid) = moved_album {
        if let Some(mut al) = build_album_spoof(&data.meta, aid) {
            if let Some(obj) = al.as_object_mut() {
                obj.insert("id".into(), json!(aid.parse::<u64>().unwrap_or(0)));
                obj.entry("title").or_insert_with(|| json!(""));
            }
            if let Some(uri) = al.get("coverUri").and_then(Value::as_str).map(String::from) {
                if let Some(obj) = out.as_object_mut() {
                    obj.entry("coverUri").or_insert_with(|| Value::String(uri));
                }
            }
            if let Some(obj) = out.as_object_mut() {
                obj.insert("albums".into(), json!([al]));
            }
        }
    }

    // Применить подмену имён исполнителей
    if let Some(arts) = out.get_mut("artists").and_then(Value::as_array_mut) {
        for ar in arts.iter_mut() {
            if let Some(arid) = s(ar.get("id")) {
                if let Some(am) = data.meta.artists.get(&arid) {
                    assign_obj(ar, &without_meta(am));
                }
            }
        }
    }

    Cow::Owned(out)
}

/// Подмена JSON-объекта альбома перед `parse_album`.
pub fn apply_album_json<'a>(v: &'a Value) -> Cow<'a, Value> {
    if !enabled() {
        return Cow::Borrowed(v);
    }
    let Some(aid) = s(v.get("id")) else { return Cow::Borrowed(v) };
    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return Cow::Borrowed(v) };
    let Some(spoof) = build_album_spoof(&data.meta, &aid) else { return Cow::Borrowed(v) };
    let mut out = v.clone();
    if let Some(obj) = out.as_object_mut() {
        if obj.get("error").is_some() {
            obj.remove("error");
            if let Some(wave_title) = obj.get("customWave").and_then(|w| w.get("title")).cloned() {
                obj.entry("title").or_insert(wave_title);
            }
            obj.entry("available").or_insert_with(|| Value::Bool(true));
        }
    }
    assign_obj(&mut out, &spoof);
    if let Some(arts) = out.get_mut("artists").and_then(Value::as_array_mut) {
        for ar in arts.iter_mut() {
            if let Some(arid) = s(ar.get("id")) {
                if let Some(am) = data.meta.artists.get(&arid) {
                    assign_obj(ar, &without_meta(am));
                }
            }
        }
    }
    Cow::Owned(out)
}

pub fn apply_artist_json<'a>(v: &'a Value) -> Cow<'a, Value> {
    if !enabled() {
        return Cow::Borrowed(v);
    }
    let Some(arid) = s(v.get("id")) else { return Cow::Borrowed(v) };
    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return Cow::Borrowed(v) };
    let Some(am) = data.meta.artists.get(&arid) else { return Cow::Borrowed(v) };
    let mut out = v.clone();
    assign_obj(&mut out, &without_meta(am));
    Cow::Owned(out)
}

pub fn custom_track(id: &str) -> Option<Track> {
    if !enabled() || !is_custom_id(id) || !has_replacement(id) {
        return None;
    }
    synth_track(id)
}

pub fn fallback_track(id: &str) -> Option<Track> {
    if !enabled() || !has_replacement(id) {
        return None;
    }
    synth_track(id)
}

fn synth_track(id: &str) -> Option<Track> {
    let base = id.split(':').next().unwrap_or(id);
    let guard = DATA.read().unwrap();
    let data = guard.as_ref()?;
    let t = data.meta.tracks.get(base)?;
    let aid = data.meta.track_albums.get(base).cloned();
    let al = aid.as_deref().and_then(|a| build_album_spoof(&data.meta, a));
    let cover = al
        .as_ref()
        .and_then(|a| a.get("coverUri").and_then(Value::as_str).map(String::from))
        .or_else(|| t.get("coverUri").and_then(Value::as_str).map(String::from));
    let album_obj = json!({
        "id": aid.as_deref().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0),
        "title": al.as_ref().and_then(|a| a.get("title").and_then(Value::as_str)).unwrap_or(""),
        "coverUri": cover.as_deref().unwrap_or(""),
        "year": al.as_ref().and_then(|a| a.get("year")).cloned().unwrap_or(Value::Null),
        "artists": al.as_ref().and_then(|a| a.get("artists")).cloned().unwrap_or_else(|| json!([])),
        "available": true,
    });
    let dto = json!({
        "id": id,
        "title": t.get("title").and_then(Value::as_str).unwrap_or("Без названия"),
        "version": t.get("version").cloned().unwrap_or_else(|| json!("")),
        "available": true,
        "durationMs": t.get("durationMs").and_then(Value::as_u64)
            .or_else(|| data.replacements.get(id).and_then(|r| r.duration_ms))
            .unwrap_or(0),
        "artists": t.get("artists").cloned()
            .or_else(|| al.as_ref().and_then(|a| a.get("artists").cloned()))
            .unwrap_or_else(|| json!([])),
        "albums": [album_obj],
        "coverUri": cover,
        "type": "music",
    });
    parse_track(&dto)
}

pub fn album_volume_ids(album_id: &str) -> Option<Vec<Vec<String>>> {
    if !enabled() {
        return None;
    }
    let guard = DATA.read().unwrap();
    let vols = guard
        .as_ref()?
        .meta
        .albums
        .get(album_id)?
        .get("volumes")?
        .as_array()?;
    Some(
        vols.iter()
            .map(|v| v.as_array().into_iter().flatten().map(id_of).filter(|id| !id.is_empty()).collect())
            .collect(),
    )
}

pub fn revive_album(album_id: &str) -> Option<Album> {
    if !enabled() {
        return None;
    }
    let guard = DATA.read().unwrap();
    let data = guard.as_ref()?;
    let mut spoof = build_album_spoof(&data.meta, album_id)?;
    if let Some(obj) = spoof.as_object_mut() {
        obj.insert("id".into(), json!(album_id));
        obj.entry("title").or_insert_with(|| json!("Без названия"));
        obj.entry("type").or_insert_with(|| json!("album"));
        obj.entry("available").or_insert_with(|| Value::Bool(true));
    }
    parse_album(&spoof)
}

pub fn artist_track_insertions(artist_id: &str) -> Vec<Insertion> {
    if !enabled() {
        return Vec::new();
    }
    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return Vec::new() };
    let mut ins = data.meta.insertions_tracks.get(artist_id).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    ins.retain(|x| seen.insert(x.release_id.clone()));
    if let Some(order) = data
        .meta
        .artists
        .get(artist_id)
        .and_then(|a| a.pointer("/__fckCensor/popular"))
        .and_then(Value::as_array)
    {
        let rank: HashMap<String, usize> = order
            .iter()
            .enumerate()
            .filter_map(|(i, v)| s(Some(v)).map(|id| (id, i)))
            .collect();
        ins.sort_by_key(|x| rank.get(&x.release_id).copied().unwrap_or(usize::MAX));
    }
    ins
}

pub fn artist_album_insertions(artist_id: &str) -> Vec<Insertion> {
    if !enabled() {
        return Vec::new();
    }
    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return Vec::new() };
    let mut ins = data.meta.insertions_albums.get(artist_id).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    ins.retain(|x| seen.insert(x.release_id.clone()));
    ins
}

pub fn insert_at<T>(list: &mut Vec<T>, item: T, index: Option<i64>) {
    let len = list.len() as i64;
    let i = index.unwrap_or(-1);
    let pos = if i < 0 { len + i + 1 } else { i };
    let pos = pos.clamp(0, len) as usize;
    list.insert(pos, item);
}

/// Дополнительный поиск по удалённым/своим трекам и альбомам из list_v2.json.
pub fn search_extra(query: &str) -> (Vec<String>, Vec<Album>) {
    if !enabled() {
        return (Vec::new(), Vec::new());
    }
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let guard = DATA.read().unwrap();
    let Some(data) = guard.as_ref() else { return (Vec::new(), Vec::new()) };

    let mut track_ids = Vec::new();
    for (id, t) in &data.meta.tracks {
        if !data.replacements.contains_key(id) {
            continue;
        }
        let title = str_of(t, "title").to_lowercase();
        let artist_match = t
            .get("artists")
            .and_then(Value::as_array)
            .is_some_and(|arts| arts.iter().any(|a| str_of(a, "name").to_lowercase().contains(&q)));
        if title.contains(&q) || artist_match {
            track_ids.push(id.clone());
            if track_ids.len() >= 25 {
                break;
            }
        }
    }

    let mut albums = Vec::new();
    for id in data.meta.albums.keys() {
        let Some(al) = build_album_spoof(&data.meta, id) else { continue };
        let title = str_of(&al, "title").to_lowercase();
        let artist_match = al
            .get("artists")
            .and_then(Value::as_array)
            .is_some_and(|arts| arts.iter().any(|a| str_of(a, "name").to_lowercase().contains(&q)));
        if (title.contains(&q) || artist_match) && !title.is_empty() {
            let mut full = al;
            if let Some(obj) = full.as_object_mut() {
                obj.insert("id".into(), json!(id));
            }
            if let Some(parsed) = parse_album(&full) {
                albums.push(parsed);
                if albums.len() >= 15 {
                    break;
                }
            }
        }
    }
    (track_ids, albums)
}

pub fn liked_extra_ids(uid: &str) -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    state()
        .lock()
        .unwrap()
        .likes
        .get(uid)
        .map(|list| {
            list.iter()
                .filter(|l| has_replacement(&l.id))
                .map(|l| l.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub fn active_liked_extra_ids() -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    let st = state().lock().unwrap();
    let list = if !st.uid.is_empty() {
        st.likes.get(&st.uid)
    } else if st.likes.len() == 1 {
        st.likes.values().next()
    } else {
        None
    };
    list.map(|l| l.iter().filter(|x| has_replacement(&x.id)).map(|x| x.id.clone()).collect())
        .unwrap_or_default()
}

pub fn queue_like_op(uid: &str, id: &str, album_id: Option<&str>, remove: bool) {
    ensure_started();
    let op = LikeOp {
        op: if remove { "remove".into() } else { "add".into() },
        uid: uid.to_string(),
        id: id.to_string(),
        album_id: album_id.unwrap_or("").to_string(),
        timestamp: crate::api::iso_now(),
    };
    let mut st = state().lock().unwrap();
    let list = st.likes.entry(uid.to_string()).or_default();
    list.retain(|x| x.id != id);
    if !remove {
        list.insert(
            0,
            LikeEntry {
                id: id.to_string(),
                album_id: album_id.unwrap_or("").to_string(),
                timestamp: op.timestamp.clone(),
            },
        );
    }
    st.like_ops.push(op);
}

#[allow(dead_code)]
pub fn album_cards_extra(albums: &[Album]) -> Vec<Card> {
    albums.iter().map(album_card).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestGuard;

    impl Drop for TestGuard {
        fn drop(&mut self) {
            LOCAL_ENABLED.store(true, Ordering::Relaxed);
            ENABLED.store(false, Ordering::Relaxed);
            *DATA.write().unwrap() = None;
        }
    }

    #[test]
    fn semver_constraints_match_compat_version() {
        assert!(version_satisfies("2.0.0", ">=2.0.0"));
        assert!(version_satisfies("2.0.0", "^2.0.0"));
        assert!(version_satisfies("2.0.0", "~2.0.0"));
        assert!(!version_satisfies("2.0.0", ">=2.1.0"));
        assert!(version_satisfies("2.0.0", "<3.0.0"));
    }

    #[test]
    fn list_v2_restores_tracks_albums_lyrics_and_search() {
        let _guard = TestGuard;
        let sample = json!({
            "sources": [{
                "supportedVersions": ">=2.0.0",
                "tracksStorages": [{
                    "urlTemplate": "cdn.example.com/audio/%%.mp3",
                    "tracks": {
                        "999000111": { "url": "https://cdn.example.com/fixed/path.flac", "v": 2, "durationMs": 215000 },
                        "600000001000001": 600000001000001u64
                    }
                }],
                "tracks": {
                    "999000111": {
                        "title": "Restored Track",
                        "albums": [{ "id": 2000000001u64 }],
                        "__fckCensor": { "lyrics": "https://cdn.example.com/lyrics/999000111.lrc" }
                    },
                    "600000001000001": {
                        "title": "Custom Track",
                        "artists": [{ "id": 777001, "name": "Test Artist" }],
                        "albums": [{ "id": 2000000001u64 }],
                        "durationMs": 180000
                    }
                },
                "albums": {
                    "2000000001": {
                        "title": "Restored Album",
                        "coverUri": "https://cdn.example.com/cover.jpg",
                        "releaseDate": "2024-05-01T00:00:00Z",
                        "artists": [{ "id": 777001, "name": "Test Artist" }],
                        "volumes": [["999000111", "600000001000001"]]
                    }
                },
                "artists": {
                    "777001": { "name": "Spoofed Artist" }
                },
                "artistsInsertions": {
                    "777001": {
                        "tracks": [{ "releaseId": "600000001000001", "index": 0 }],
                        "albums": [{ "releaseId": "2000000001", "index": 0 }]
                    }
                }
            }]
        });

        let parsed = parse_list_v2(&sample);
        *DATA.write().unwrap() = Some(parsed);
        LOCAL_ENABLED.store(true, Ordering::Relaxed);
        ENABLED.store(true, Ordering::Relaxed);

        let (url, dur) = replacement_url("999000111:2000000001").unwrap();
        assert_eq!(url, "https://cdn.example.com/fixed/path.flac?v=2");
        assert_eq!(dur, Some(215000));
        assert_eq!(format_from_url(&url), "FLAC");

        let (custom_url, _) = replacement_url("600000001000001").unwrap();
        assert_eq!(custom_url, "https://cdn.example.com/audio/600000001000001.mp3");
        assert_eq!(format_from_url(&custom_url), "MP3");

        let raw_unavailable = json!({
            "id": "999000111",
            "title": "Blocked",
            "available": false,
            "error": "no-rights",
            "artists": [{ "id": "777001", "name": "Orig" }],
            "albums": []
        });
        let revived_track = parse_track(&raw_unavailable).unwrap();
        assert_eq!(revived_track.title, "Restored Track");
        assert_eq!(revived_track.artists, "Spoofed Artist");
        assert_eq!(revived_track.album_id.as_deref(), Some("2000000001"));
        assert_eq!(revived_track.duration_ms, 215000);
        assert!(revived_track.lyrics);

        let (lyr_url, is_lrc) = lyrics_source("999000111").unwrap();
        assert_eq!(lyr_url, "https://cdn.example.com/lyrics/999000111.lrc");
        assert!(is_lrc);

        let ct = custom_track("600000001000001").unwrap();
        assert_eq!(ct.title, "Custom Track");
        assert_eq!(ct.album_title, "Restored Album");

        let album = revive_album("2000000001").unwrap();
        assert_eq!(album.title, "Restored Album");
        assert_eq!(album.year, Some(2024));

        let vols = album_volume_ids("2000000001").unwrap();
        assert_eq!(vols, vec![vec!["999000111".to_string(), "600000001000001".to_string()]]);

        let (found_tracks, found_albums) = search_extra("custom");
        assert_eq!(found_tracks, vec!["600000001000001".to_string()]);
        assert!(found_albums.is_empty());

        let (_, found_albums2) = search_extra("restored album");
        assert_eq!(found_albums2.len(), 1);
        assert_eq!(found_albums2[0].id, "2000000001");
    }
}

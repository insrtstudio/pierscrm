//! Reels d'essai (Instagram trial reels): reels shown to non-followers first.
//!
//! Instagram only offers them in its phone app and through its API, so the CRM
//! publishes them itself: each reel is a video file on this Mac with a caption
//! and a time. When the time comes (the app has to be open), the video is put
//! on insrt for a moment (`Insrt::reel_slot`, the API only reads a video from
//! a URL), handed to Instagram as a trial reel, published, then removed from
//! insrt. Instagram cannot hold a publication for later: the CRM is the clock.
//!
//! Table `trial_reels`:
//! - file_path, caption, scheduled_at ("YYYY-MM-DD HH:MM", local time)
//! - status       planned | publishing | published | failed | missed
//! - graduation   manual (shared with followers only by hand, in the app)
//!                | auto (Instagram shares it if it does well)
//! - container_id the Instagram container, kept so a publication interrupted
//!                after Instagram accepted it is never sent twice
//! - media_id, permalink, published_at, attempts, error
//!
//! Settings: `ig_access_token` (secret), `ig_user_id`, `ig_username`,
//! `ig_token_expires_at`, `ig_token_refreshed_at`, `trial_enabled`,
//! `trial_daily_cap`, `trial_late_hours`, `trial_times`, `trial_graduation`.
//!
//! Instagram and the upload sit behind traits so the tests run on fixtures.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::residency::insrt::{self, Insrt};
use crate::db::DbPool;
use crate::AppState;

pub const EVENT: &str = "trial:changed";
const STAMP: &str = "%Y-%m-%d %H:%M";
const DEFAULT_TIMES: &str = "10:00,16:00,21:30";
const DEFAULT_CAP: i64 = 3;
const DEFAULT_LATE_HOURS: i64 = 6;
/// Attempts before a reel that keeps failing on the network is left as failed.
const MAX_ATTEMPTS: i64 = 3;
const MAX_BYTES: u64 = 300 * 1024 * 1024;
const MAX_CAPTION: usize = 2200;
const API: &str = "https://graph.instagram.com/v27.0";

pub fn migrate(conn: &Connection) {
    let _ = conn.execute(
        "CREATE TABLE IF NOT EXISTS trial_reels (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            file_path     TEXT NOT NULL,
            caption       TEXT NOT NULL DEFAULT '',
            scheduled_at  TEXT NOT NULL,
            status        TEXT NOT NULL DEFAULT 'planned',
            graduation    TEXT NOT NULL DEFAULT 'manual',
            container_id  TEXT,
            upload_key    TEXT,
            media_id      TEXT,
            permalink     TEXT,
            published_at  TEXT,
            attempts      INTEGER NOT NULL DEFAULT 0,
            error         TEXT,
            created_at    TEXT NOT NULL DEFAULT (datetime('now'))
        )",
        [],
    );
    let _ = conn.execute("CREATE INDEX IF NOT EXISTS idx_trial_reels_due ON trial_reels(status, scheduled_at)", []);
}

fn setting(conn: &Connection, key: &str) -> Option<String> {
    crate::secrets::read_setting(conn, key).filter(|v| !v.trim().is_empty())
}

fn put_setting(conn: &Connection, key: &str, value: &str) {
    let _ = crate::secrets::write_setting(conn, key, value);
}

fn setting_i64(conn: &Connection, key: &str, default: i64) -> i64 {
    setting(conn, key).and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

// ---------------- Instagram ----------------

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub user_id: String,
    pub username: String,
}

/// An error worth another try (network, Instagram busy) or not (token, file,
/// video refused).
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    Retry(String),
    Stop(String),
}

impl Fail {
    fn text(&self) -> &str {
        match self {
            Fail::Retry(m) | Fail::Stop(m) => m,
        }
    }
}

pub trait Instagram: Send + Sync {
    fn me(&self) -> Result<Account, Fail>;
    /// Create the container of a trial reel; returns its id.
    fn create_trial(&self, user_id: &str, video_url: &str, caption: &str, auto_graduate: bool) -> Result<String, Fail>;
    /// IN_PROGRESS | FINISHED | PUBLISHED | ERROR | EXPIRED
    fn container_status(&self, container_id: &str) -> Result<String, Fail>;
    /// Publish a finished container; returns the media id.
    fn publish(&self, user_id: &str, container_id: &str) -> Result<String, Fail>;
    fn permalink(&self, media_id: &str) -> Option<String>;
    /// Extend the token; returns the new one and its lifetime in seconds.
    fn refresh(&self) -> Result<(String, i64), Fail>;
}

/// Sends a local file to the place insrt handed out.
pub trait Upload: Send + Sync {
    fn put(&self, slot: &insrt::ReelSlot, path: &Path) -> Result<(), Fail>;
}

/// Reads Instagram's answer: the wanted field, or its error in plain words.
pub fn read_answer(status: u16, body: &str, field: &str) -> Result<String, Fail> {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    if let Some(err) = v.get("error") {
        let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
        let msg = err
            .get("error_user_msg")
            .and_then(|m| m.as_str())
            .filter(|m| !m.trim().is_empty())
            .or_else(|| err.get("message").and_then(|m| m.as_str()))
            .unwrap_or("erreur inconnue");
        return Err(match code {
            190 => Fail::Stop("Le jeton Instagram a expiré ou a été retiré : il faut en coller un nouveau.".into()),
            10 | 200 => Fail::Stop(format!("Instagram refuse l'accès (autorisation de publication manquante) : {}", msg)),
            // Rate limits and temporary trouble on Instagram's side.
            1 | 2 | 4 | 17 | 32 | 613 => Fail::Retry(format!("Instagram est occupé : {}", msg)),
            _ => Fail::Stop(format!("Instagram : {}", msg)),
        });
    }
    if !(200..300).contains(&status) {
        return Err(if status >= 500 { Fail::Retry(format!("Instagram : HTTP {}", status)) } else { Fail::Stop(format!("Instagram : HTTP {}", status)) });
    }
    match v.get(field) {
        Some(serde_json::Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(serde_json::Value::Number(n)) => Ok(n.to_string()),
        _ => Err(Fail::Stop(format!("Instagram : réponse sans « {} »", field))),
    }
}

pub struct HttpInstagram {
    token: String,
    http: reqwest::blocking::Client,
}

impl HttpInstagram {
    pub fn new(token: &str) -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        HttpInstagram { token: token.trim().to_string(), http }
    }

    fn answer(resp: Result<reqwest::blocking::Response, reqwest::Error>) -> Result<(u16, String), Fail> {
        // without_url: the refresh call carries the token in its query string.
        let resp = resp.map_err(|e| Fail::Retry(format!("réseau : {}", e.without_url())))?;
        let status = resp.status().as_u16();
        let body = resp.text().map_err(|e| Fail::Retry(format!("réseau : {}", e.without_url())))?;
        Ok((status, body))
    }

    fn get(&self, path: &str, fields: &str) -> Result<(u16, String), Fail> {
        let url = reqwest::Url::parse_with_params(&format!("{}/{}", API, path), &[("fields", fields)]).map_err(|e| Fail::Stop(format!("Instagram : adresse invalide ({})", e)))?;
        Self::answer(self.http.get(url).bearer_auth(&self.token).send())
    }
}

impl Instagram for HttpInstagram {
    fn me(&self) -> Result<Account, Fail> {
        let (status, body) = self.get("me", "user_id,username")?;
        Ok(Account { user_id: read_answer(status, &body, "user_id")?, username: read_answer(status, &body, "username")? })
    }

    fn create_trial(&self, user_id: &str, video_url: &str, caption: &str, auto_graduate: bool) -> Result<String, Fail> {
        let trial = serde_json::json!({ "graduation_strategy": if auto_graduate { "SS_PERFORMANCE" } else { "MANUAL" } });
        let body = serde_json::json!({ "media_type": "REELS", "video_url": video_url, "caption": caption, "trial_params": trial });
        let (status, body) = Self::answer(self.http.post(format!("{}/{}/media", API, user_id)).bearer_auth(&self.token).json(&body).send())?;
        read_answer(status, &body, "id")
    }

    fn container_status(&self, container_id: &str) -> Result<String, Fail> {
        let (status, body) = self.get(container_id, "status_code")?;
        read_answer(status, &body, "status_code")
    }

    fn publish(&self, user_id: &str, container_id: &str) -> Result<String, Fail> {
        let body = serde_json::json!({ "creation_id": container_id });
        let (status, body) = Self::answer(self.http.post(format!("{}/{}/media_publish", API, user_id)).bearer_auth(&self.token).json(&body).send())?;
        read_answer(status, &body, "id")
    }

    fn permalink(&self, media_id: &str) -> Option<String> {
        let (status, body) = self.get(media_id, "permalink").ok()?;
        read_answer(status, &body, "permalink").ok()
    }

    fn refresh(&self) -> Result<(String, i64), Fail> {
        let url = reqwest::Url::parse_with_params(
            "https://graph.instagram.com/refresh_access_token",
            &[("grant_type", "ig_refresh_token"), ("access_token", self.token.as_str())],
        )
        .map_err(|_| Fail::Stop("Instagram : adresse invalide".into()))?;
        let (status, body) = Self::answer(self.http.get(url).send())?;
        let token = read_answer(status, &body, "access_token")?;
        let secs = read_answer(status, &body, "expires_in").ok().and_then(|s| s.parse().ok()).unwrap_or(60 * 24 * 3600);
        Ok((token, secs))
    }
}

pub struct HttpUpload;

impl Upload for HttpUpload {
    fn put(&self, slot: &insrt::ReelSlot, path: &Path) -> Result<(), Fail> {
        let file = std::fs::File::open(path).map_err(|e| Fail::Stop(format!("Fichier illisible : {}", e)))?;
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15 * 60))
            .build()
            .map_err(|e| Fail::Retry(format!("réseau : {}", e)))?;
        let mut req = http.put(&slot.upload_url);
        for (k, v) in &slot.upload_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.body(file).send().map_err(|e| Fail::Retry(format!("envoi de la vidéo : {}", e.without_url())))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(Fail::Retry(format!("envoi de la vidéo : HTTP {}", resp.status().as_u16())))
        }
    }
}

// ---------------- Planning (pure) ----------------

/// "10:00, 16:00,21:30" -> sorted, de-duplicated valid times.
pub fn parse_times(raw: &str) -> Vec<NaiveTime> {
    let mut out: Vec<NaiveTime> = raw.split([',', ';', ' ']).filter_map(|t| NaiveTime::parse_from_str(t.trim(), "%H:%M").ok()).collect();
    out.sort();
    out.dedup();
    out
}

/// The next `n` free slots from `start` on: each day's `times` in order,
/// skipping the past and the slots already `taken`.
pub fn plan_slots(taken: &HashSet<String>, start: NaiveDate, now: NaiveDateTime, times: &[NaiveTime], n: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(n);
    if times.is_empty() {
        return out;
    }
    let mut day = start.max(now.date());
    // Two years of days is far more than any stock of reels: a hard stop.
    for _ in 0..730 {
        for t in times {
            let at = day.and_time(*t);
            let stamp = at.format(STAMP).to_string();
            if at > now && !taken.contains(&stamp) && out.len() < n {
                out.push(stamp);
            }
        }
        if out.len() >= n {
            break;
        }
        day = match day.succ_opt() {
            Some(d) => d,
            None => break,
        };
    }
    out
}

fn taken_slots(conn: &Connection) -> HashSet<String> {
    conn.prepare("SELECT scheduled_at FROM trial_reels WHERE status IN ('planned', 'publishing')")
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

fn times_of(conn: &Connection) -> Vec<NaiveTime> {
    let t = parse_times(&setting(conn, "trial_times").unwrap_or_else(|| DEFAULT_TIMES.into()));
    if t.is_empty() {
        parse_times(DEFAULT_TIMES)
    } else {
        t
    }
}

fn is_video(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(), Some("mp4") | Some("mov"))
}

/// Files picked by the user: videos as they are, folders opened one level.
pub fn expand_paths(paths: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in paths {
        let p = PathBuf::from(raw);
        if p.is_dir() {
            let mut inside: Vec<PathBuf> = std::fs::read_dir(&p)
                .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|f| f.is_file() && is_video(f)).collect())
                .unwrap_or_default();
            inside.sort();
            out.extend(inside);
        } else if p.is_file() && is_video(&p) {
            out.push(p);
        }
    }
    out
}

/// A caption written next to the video (`clip.txt` beside `clip.mp4`) wins
/// over the common one.
fn caption_for(path: &Path, common: &str) -> String {
    let side = std::fs::read_to_string(path.with_extension("txt")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    side.unwrap_or_else(|| common.trim().to_string()).chars().take(MAX_CAPTION).collect()
}

/// Add videos to the queue from `start`, one per free slot. Returns how many.
pub fn add(conn: &Connection, paths: &[String], start: NaiveDate, common_caption: &str, now: NaiveDateTime) -> Result<usize, String> {
    let files = expand_paths(paths);
    if files.is_empty() {
        return Err("Aucune vidéo .mp4 ou .mov dans cette sélection.".into());
    }
    for f in &files {
        let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        if size == 0 || size > MAX_BYTES {
            let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("?");
            return Err(format!("« {} » est vide ou dépasse 300 Mo.", name));
        }
    }
    let graduation = setting(conn, "trial_graduation").filter(|g| g == "auto").unwrap_or_else(|| "manual".into());
    let slots = plan_slots(&taken_slots(conn), start, now, &times_of(conn), files.len());
    for (f, at) in files.iter().zip(slots.iter()) {
        conn.execute(
            "INSERT INTO trial_reels (file_path, caption, scheduled_at, graduation) VALUES (?1, ?2, ?3, ?4)",
            params![f.to_string_lossy(), caption_for(f, common_caption), at, graduation],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(files.len().min(slots.len()))
}

// ---------------- Publication ----------------

struct Row {
    file_path: String,
    caption: String,
    graduation: String,
    container_id: Option<String>,
    upload_key: Option<String>,
    attempts: i64,
}

fn row(conn: &Connection, id: i64) -> Option<Row> {
    conn.query_row(
        "SELECT file_path, caption, graduation, container_id, upload_key, attempts FROM trial_reels WHERE id = ?1",
        params![id],
        |r| Ok(Row { file_path: r.get(0)?, caption: r.get(1)?, graduation: r.get(2)?, container_id: r.get(3)?, upload_key: r.get(4)?, attempts: r.get(5)? }),
    )
    .optional()
    .ok()
    .flatten()
}

/// Wait for Instagram to finish reading the video: a check every 10 s, five
/// minutes at most (its documented limit).
fn wait_finished(ig: &dyn Instagram, container: &str, pause: &dyn Fn(Duration)) -> Result<String, Fail> {
    for _ in 0..30 {
        match ig.container_status(container)?.as_str() {
            "IN_PROGRESS" => pause(Duration::from_secs(10)),
            other => return Ok(other.to_string()),
        }
    }
    Err(Fail::Retry("Instagram n'a pas fini de lire la vidéo en cinq minutes.".into()))
}

fn publish_steps(conn: &Connection, ig: &dyn Instagram, site: &dyn Insrt, up: &dyn Upload, id: i64, r: &Row, pause: &dyn Fn(Duration)) -> Result<Option<String>, Fail> {
    let user_id = setting(conn, "ig_user_id").ok_or_else(|| Fail::Stop("Compte Instagram non connecté.".into()))?;
    // A container left by an interrupted attempt: never publish twice.
    let mut container = None;
    if let Some(c) = r.container_id.as_deref() {
        match ig.container_status(c) {
            Ok(s) if s == "PUBLISHED" => return Ok(None),
            Ok(s) if s == "FINISHED" || s == "IN_PROGRESS" => container = Some(c.to_string()),
            Ok(_) => {}
            Err(Fail::Retry(m)) => return Err(Fail::Retry(m)),
            Err(Fail::Stop(_)) => {}
        }
    }
    let container = match container {
        Some(c) => c,
        None => {
            let path = Path::new(&r.file_path);
            if !path.is_file() {
                return Err(Fail::Stop("Le fichier vidéo n'est plus à son emplacement.".into()));
            }
            let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).unwrap_or_else(|| "mp4".into());
            let slot = site.reel_slot(&ext).map_err(Fail::Retry)?;
            let _ = conn.execute("UPDATE trial_reels SET upload_key = ?2 WHERE id = ?1", params![id, slot.key]);
            up.put(&slot, path)?;
            let c = ig.create_trial(&user_id, &slot.video_url, &r.caption, r.graduation == "auto")?;
            let _ = conn.execute("UPDATE trial_reels SET container_id = ?2 WHERE id = ?1", params![id, c]);
            c
        }
    };
    match wait_finished(ig, &container, pause)?.as_str() {
        "FINISHED" => {}
        "PUBLISHED" => return Ok(None),
        other => {
            let _ = conn.execute("UPDATE trial_reels SET container_id = NULL WHERE id = ?1", params![id]);
            return Err(Fail::Stop(format!("Instagram a refusé la vidéo ({}).", other)));
        }
    }
    let media = ig.publish(&user_id, &container)?;
    Ok(Some(media))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Outcome {
    pub id: i64,
    pub name: String,
    pub ok: bool,
    pub error: Option<String>,
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path).to_string()
}

/// Publish one reel now. The row is `publishing` while it runs; it ends
/// `published`, back to `planned` (a failure worth another try) or `failed`.
pub fn publish_one(conn: &Connection, ig: &dyn Instagram, site: &dyn Insrt, up: &dyn Upload, id: i64, now: NaiveDateTime, pause: &dyn Fn(Duration)) -> Option<Outcome> {
    let claimed = conn
        .execute(
            "UPDATE trial_reels SET status = 'publishing', attempts = attempts + 1, error = NULL WHERE id = ?1 AND status IN ('planned', 'failed', 'missed')",
            params![id],
        )
        .unwrap_or(0);
    if claimed == 0 {
        return None;
    }
    let r = row(conn, id)?;
    let name = file_name(&r.file_path);
    let res = publish_steps(conn, ig, site, up, id, &r, pause);
    // The copy on insrt has done its job (or will be sent again on a retry).
    if let Some(key) = row(conn, id).and_then(|x| x.upload_key) {
        if site.reel_delete(&key).is_ok() {
            let _ = conn.execute("UPDATE trial_reels SET upload_key = NULL WHERE id = ?1", params![id]);
        }
    }
    match res {
        Ok(media) => {
            let link = media.as_deref().and_then(|m| ig.permalink(m));
            let _ = conn.execute(
                "UPDATE trial_reels SET status = 'published', media_id = ?2, permalink = ?3, published_at = ?4, error = NULL WHERE id = ?1",
                params![id, media, link, now.format(STAMP).to_string()],
            );
            Some(Outcome { id, name, ok: true, error: None })
        }
        Err(f) => {
            let again = matches!(f, Fail::Retry(_)) && r.attempts < MAX_ATTEMPTS;
            let _ = conn.execute(
                "UPDATE trial_reels SET status = ?2, error = ?3 WHERE id = ?1",
                params![id, if again { "planned" } else { "failed" }, f.text()],
            );
            if again {
                None
            } else {
                Some(Outcome { id, name, ok: false, error: Some(f.text().to_string()) })
            }
        }
    }
}

fn published_last_day(conn: &Connection, now: NaiveDateTime) -> i64 {
    let since = (now - chrono::Duration::hours(24)).format(STAMP).to_string();
    conn.query_row("SELECT COUNT(*) FROM trial_reels WHERE status = 'published' AND published_at > ?1", params![since], |r| r.get(0)).unwrap_or(0)
}

/// One pass of the clock: reels too late are set aside as `missed`, then the
/// first one due is published (one per pass, under the daily cap).
pub fn tick_with(conn: &Connection, ig: &dyn Instagram, site: &dyn Insrt, up: &dyn Upload, now: NaiveDateTime, pause: &dyn Fn(Duration)) -> Vec<Outcome> {
    let mut out = Vec::new();
    let late = setting_i64(conn, "trial_late_hours", DEFAULT_LATE_HOURS).max(1);
    let limit = (now - chrono::Duration::hours(late)).format(STAMP).to_string();
    let missed: Vec<(i64, String)> = conn
        .prepare("SELECT id, file_path FROM trial_reels WHERE status = 'planned' AND scheduled_at < ?1")
        .and_then(|mut st| st.query_map(params![limit], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    for (id, path) in missed {
        let msg = format!("L'application était fermée à l'heure prévue (plus de {} h de retard).", late);
        let _ = conn.execute("UPDATE trial_reels SET status = 'missed', error = ?2 WHERE id = ?1", params![id, msg]);
        out.push(Outcome { id, name: file_name(&path), ok: false, error: Some(msg) });
    }
    if published_last_day(conn, now) >= setting_i64(conn, "trial_daily_cap", DEFAULT_CAP).max(1) {
        return out;
    }
    let due: Option<i64> = conn
        .query_row(
            "SELECT id FROM trial_reels WHERE status = 'planned' AND scheduled_at <= ?1 ORDER BY scheduled_at, id LIMIT 1",
            params![now.format(STAMP).to_string()],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(id) = due {
        out.extend(publish_one(conn, ig, site, up, id, now, pause));
    }
    out
}

/// Keep the 60-day token alive: extended once a week (Instagram accepts it
/// from the second day on).
pub fn refresh_token_if_due(conn: &Connection, ig: &dyn Instagram, now: NaiveDateTime) {
    let last = setting(conn, "ig_token_refreshed_at").and_then(|s| NaiveDateTime::parse_from_str(&s, STAMP).ok());
    if last.is_some_and(|l| now - l < chrono::Duration::days(7)) {
        return;
    }
    if let Ok((token, secs)) = ig.refresh() {
        put_setting(conn, "ig_access_token", &token);
        put_setting(conn, "ig_token_expires_at", &(now + chrono::Duration::seconds(secs)).format(STAMP).to_string());
        put_setting(conn, "ig_token_refreshed_at", &now.format(STAMP).to_string());
    }
}

fn instagram(conn: &Connection) -> Option<HttpInstagram> {
    setting(conn, "ig_access_token").map(|t| HttpInstagram::new(&t))
}

static BUSY: AtomicBool = AtomicBool::new(false);
struct BusyGuard;
impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

fn notify(app: &AppHandle, outcomes: &[Outcome]) {
    if outcomes.is_empty() {
        return;
    }
    let _ = app.emit(EVENT, ());
    use tauri_plugin_notification::NotificationExt;
    for o in outcomes.iter().filter(|o| !o.ok) {
        let body = format!("{} : {}", o.name, o.error.clone().unwrap_or_default());
        let _ = app.notification().builder().title("Reel d'essai non publié").body(&body).show();
    }
}

fn now_local() -> NaiveDateTime {
    chrono::Local::now().naive_local()
}

/// The clock: a pass every minute while the app is open.
pub fn start(pool: DbPool, app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(45));
        // A publication cut short by a quit: back in the queue (its container
        // is kept, so it cannot go out twice).
        if let Ok(conn) = pool.get() {
            let _ = conn.execute("UPDATE trial_reels SET status = 'planned' WHERE status = 'publishing'", []);
        }
        loop {
            if !BUSY.swap(true, Ordering::SeqCst) {
                let _guard = BusyGuard;
                if let Ok(conn) = pool.get() {
                    let on = setting(&conn, "trial_enabled").as_deref() != Some("0");
                    if let (true, Some(ig), Some(site)) = (on, instagram(&conn), insrt::client(&conn)) {
                        let now = now_local();
                        refresh_token_if_due(&conn, &ig, now);
                        let pause = |d: Duration| std::thread::sleep(d);
                        let outcomes = tick_with(&conn, &ig, site.as_ref(), &HttpUpload, now, &pause);
                        notify(&app, &outcomes);
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

// ---------------- Commands ----------------

#[derive(Serialize)]
pub struct TrialReel {
    pub id: i64,
    pub file_path: String,
    pub file_name: String,
    pub file_missing: bool,
    pub caption: String,
    pub scheduled_at: String,
    pub status: String,
    pub graduation: String,
    pub permalink: Option<String>,
    pub published_at: Option<String>,
    pub attempts: i64,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct TrialOverview {
    pub connected: bool,
    pub username: Option<String>,
    pub token_expires_at: Option<String>,
    /// The insrt API token is set (the video goes through insrt).
    pub site_ready: bool,
    pub enabled: bool,
    pub daily_cap: i64,
    pub late_hours: i64,
    pub times: Vec<String>,
    pub graduation: String,
    pub published_24h: i64,
    pub reels: Vec<TrialReel>,
}

pub fn overview(conn: &Connection, now: NaiveDateTime) -> TrialOverview {
    let reels = conn
        .prepare(
            "SELECT id, file_path, caption, scheduled_at, status, graduation, permalink, published_at, attempts, error
               FROM trial_reels ORDER BY scheduled_at, id",
        )
        .and_then(|mut st| {
            st.query_map([], |r| {
                let file_path: String = r.get(1)?;
                Ok(TrialReel {
                    id: r.get(0)?,
                    file_name: file_name(&file_path),
                    file_missing: !Path::new(&file_path).is_file(),
                    file_path,
                    caption: r.get(2)?,
                    scheduled_at: r.get(3)?,
                    status: r.get(4)?,
                    graduation: r.get(5)?,
                    permalink: r.get(6)?,
                    published_at: r.get(7)?,
                    attempts: r.get(8)?,
                    error: r.get(9)?,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    TrialOverview {
        connected: setting(conn, "ig_access_token").is_some() && setting(conn, "ig_user_id").is_some(),
        username: setting(conn, "ig_username"),
        token_expires_at: setting(conn, "ig_token_expires_at"),
        site_ready: setting(conn, "insrt_api_token").is_some(),
        enabled: setting(conn, "trial_enabled").as_deref() != Some("0"),
        daily_cap: setting_i64(conn, "trial_daily_cap", DEFAULT_CAP).max(1),
        late_hours: setting_i64(conn, "trial_late_hours", DEFAULT_LATE_HOURS).max(1),
        times: times_of(conn).iter().map(|t| t.format("%H:%M").to_string()).collect(),
        graduation: setting(conn, "trial_graduation").filter(|g| g == "auto").unwrap_or_else(|| "manual".into()),
        published_24h: published_last_day(conn, now),
        reels,
    }
}

#[tauri::command(async)]
pub fn trial_overview(state: State<'_, AppState>) -> Result<TrialOverview, String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    Ok(overview(&conn, now_local()))
}

/// Check a token against Instagram and keep it with the account it opens.
pub fn connect_with(conn: &Connection, ig: &dyn Instagram, token: &str, now: NaiveDateTime) -> Result<Account, String> {
    let acc = ig.me().map_err(|f| f.text().to_string())?;
    crate::secrets::write_setting(conn, "ig_access_token", token.trim())?;
    put_setting(conn, "ig_user_id", &acc.user_id);
    put_setting(conn, "ig_username", &acc.username);
    // A token made in Meta's dashboard lives 60 days; the weekly refresh starts tomorrow.
    put_setting(conn, "ig_token_expires_at", &(now + chrono::Duration::days(60)).format(STAMP).to_string());
    put_setting(conn, "ig_token_refreshed_at", &(now - chrono::Duration::days(6)).format(STAMP).to_string());
    Ok(acc)
}

#[tauri::command(async)]
pub fn trial_connect(state: State<'_, AppState>, token: String) -> Result<TrialOverview, String> {
    let token = token.trim().to_string();
    if token.is_empty() || token == crate::secrets::MASK {
        return Err("Colle le jeton d'accès Instagram.".into());
    }
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    connect_with(&conn, &HttpInstagram::new(&token), &token, now_local())?;
    Ok(overview(&conn, now_local()))
}

#[tauri::command(async)]
pub fn trial_disconnect(state: State<'_, AppState>) -> Result<TrialOverview, String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    for key in ["ig_access_token", "ig_user_id", "ig_username", "ig_token_expires_at", "ig_token_refreshed_at"] {
        put_setting(&conn, key, "");
    }
    Ok(overview(&conn, now_local()))
}

#[tauri::command(async)]
pub fn trial_save_settings(state: State<'_, AppState>, enabled: bool, daily_cap: i64, late_hours: i64, times: String, graduation: String) -> Result<TrialOverview, String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    let parsed = parse_times(&times);
    if parsed.is_empty() {
        return Err("Indique au moins une heure, au format 10:00.".into());
    }
    put_setting(&conn, "trial_enabled", if enabled { "1" } else { "0" });
    put_setting(&conn, "trial_daily_cap", &daily_cap.clamp(1, 20).to_string());
    put_setting(&conn, "trial_late_hours", &late_hours.clamp(1, 48).to_string());
    put_setting(&conn, "trial_times", &parsed.iter().map(|t| t.format("%H:%M").to_string()).collect::<Vec<_>>().join(","));
    put_setting(&conn, "trial_graduation", if graduation == "auto" { "auto" } else { "manual" });
    Ok(overview(&conn, now_local()))
}

#[tauri::command(async)]
pub fn trial_add(state: State<'_, AppState>, paths: Vec<String>, start_day: Option<String>, caption: Option<String>) -> Result<usize, String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    let now = now_local();
    let start = start_day.and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()).unwrap_or(now.date());
    add(&conn, &paths, start, caption.as_deref().unwrap_or(""), now)
}

#[tauri::command(async)]
pub fn trial_update(state: State<'_, AppState>, id: i64, caption: String, scheduled_at: String, graduation: String) -> Result<(), String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    let at = NaiveDateTime::parse_from_str(scheduled_at.trim(), STAMP)
        .or_else(|_| NaiveDateTime::parse_from_str(scheduled_at.trim(), "%Y-%m-%dT%H:%M"))
        .map_err(|_| "Date ou heure illisible.".to_string())?;
    let caption: String = caption.trim().chars().take(MAX_CAPTION).collect();
    // Moving a reel that failed or was missed puts it back in the queue.
    let n = conn
        .execute(
            "UPDATE trial_reels SET caption = ?2, scheduled_at = ?3, graduation = ?4,
                    status = CASE WHEN status IN ('failed', 'missed') THEN 'planned' ELSE status END,
                    attempts = CASE WHEN status IN ('failed', 'missed') THEN 0 ELSE attempts END,
                    error = CASE WHEN status IN ('failed', 'missed') THEN NULL ELSE error END
              WHERE id = ?1 AND status IN ('planned', 'failed', 'missed')",
            params![id, caption, at.format(STAMP).to_string(), if graduation == "auto" { "auto" } else { "manual" }],
        )
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("Ce reel est déjà publié ou en cours de publication.".into());
    }
    Ok(())
}

/// Put a failed or missed reel on the next free slot.
#[tauri::command(async)]
pub fn trial_replan(state: State<'_, AppState>, id: i64) -> Result<String, String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    let now = now_local();
    let slot = plan_slots(&taken_slots(&conn), now.date(), now, &times_of(&conn), 1).into_iter().next().ok_or("Aucun créneau libre.")?;
    let n = conn
        .execute(
            "UPDATE trial_reels SET status = 'planned', scheduled_at = ?2, attempts = 0, error = NULL WHERE id = ?1 AND status IN ('failed', 'missed')",
            params![id, slot],
        )
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("Ce reel n'est pas à replanifier.".into());
    }
    Ok(slot)
}

#[tauri::command(async)]
pub fn trial_delete(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let conn = state.pool.get().map_err(|e| e.to_string())?;
    let n = conn.execute("DELETE FROM trial_reels WHERE id = ?1 AND status != 'publishing'", params![id]).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("Ce reel est en cours de publication.".into());
    }
    Ok(())
}

/// Publish one reel right away (the button on a line). Runs in the
/// background; the page refreshes on `trial:changed`.
#[tauri::command]
pub fn trial_publish_now(app: AppHandle, state: State<'_, AppState>, id: i64) -> Result<(), String> {
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("Une publication est déjà en cours.".into());
    }
    let pool = state.pool.clone();
    std::thread::spawn(move || {
        let _guard = BusyGuard;
        let Ok(conn) = pool.get() else { return };
        let (Some(ig), Some(site)) = (instagram(&conn), insrt::client(&conn)) else {
            let _ = conn.execute("UPDATE trial_reels SET error = 'Compte Instagram ou jeton insrt manquant.' WHERE id = ?1", params![id]);
            let _ = app.emit(EVENT, ());
            return;
        };
        // Past the daily attempts on purpose: the user asked for this one.
        let _ = conn.execute("UPDATE trial_reels SET attempts = 0 WHERE id = ?1", params![id]);
        let _ = app.emit(EVENT, ());
        let pause = |d: Duration| std::thread::sleep(d);
        let mut outcomes = Vec::new();
        // A network hiccup puts the reel back to `planned`: try again here.
        for _ in 0..MAX_ATTEMPTS {
            if let Some(o) = publish_one(&conn, &ig, site.as_ref(), &HttpUpload, id, now_local(), &pause) {
                outcomes.push(o);
                break;
            }
            let planned: bool = conn.query_row("SELECT status = 'planned' FROM trial_reels WHERE id = ?1", params![id], |r| r.get(0)).unwrap_or(false);
            if !planned {
                break;
            }
            std::thread::sleep(Duration::from_secs(20));
        }
        notify(&app, &outcomes);
        let _ = app.emit(EVENT, ());
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::residency::insrt::{ActivityPage, PressKit, PressLink, Recipient, ReelSlot};
    use std::sync::Mutex;

    fn setup() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate_for_tests(&c).unwrap();
        c.execute("INSERT INTO settings (key, value) VALUES ('ig_user_id', '178')", []).unwrap();
        c
    }

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, STAMP).unwrap()
    }

    #[derive(Default)]
    struct FakeIg {
        calls: Mutex<Vec<String>>,
        statuses: Mutex<Vec<&'static str>>,
        fail_publish: Mutex<Option<Fail>>,
    }
    impl FakeIg {
        fn said(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }
    impl Instagram for FakeIg {
        fn me(&self) -> Result<Account, Fail> {
            Ok(Account { user_id: "178".into(), username: "madebypiers".into() })
        }
        fn create_trial(&self, user_id: &str, video_url: &str, caption: &str, auto: bool) -> Result<String, Fail> {
            self.calls.lock().unwrap().push(format!("create {} {} [{}] auto={}", user_id, video_url, caption, auto));
            Ok("c1".into())
        }
        fn container_status(&self, _: &str) -> Result<String, Fail> {
            let mut s = self.statuses.lock().unwrap();
            Ok(if s.is_empty() { "FINISHED" } else { s.remove(0) }.to_string())
        }
        fn publish(&self, _: &str, container: &str) -> Result<String, Fail> {
            self.calls.lock().unwrap().push(format!("publish {}", container));
            match self.fail_publish.lock().unwrap().take() {
                Some(f) => Err(f),
                None => Ok("m1".into()),
            }
        }
        fn permalink(&self, media: &str) -> Option<String> {
            Some(format!("https://www.instagram.com/reel/{}/", media))
        }
        fn refresh(&self) -> Result<(String, i64), Fail> {
            Ok(("new-token".into(), 5_184_000))
        }
    }

    #[derive(Default)]
    struct FakeSite {
        deleted: Mutex<Vec<String>>,
    }
    impl Insrt for FakeSite {
        fn press_kits(&self, _: &str) -> Result<Vec<PressKit>, String> {
            Ok(vec![])
        }
        fn press_link(&self, _: &str, _: i64, _: &Recipient, _: &str) -> Result<PressLink, String> {
            Err("no".into())
        }
        fn activity(&self, _: &str, _: &str) -> Result<ActivityPage, String> {
            Err("no".into())
        }
        fn reel_slot(&self, ext: &str) -> Result<ReelSlot, String> {
            Ok(ReelSlot { key: format!("crm-reels/k.{}", ext), upload_url: "https://put".into(), upload_headers: Default::default(), video_url: "https://get/k".into() })
        }
        fn reel_delete(&self, key: &str) -> Result<(), String> {
            self.deleted.lock().unwrap().push(key.to_string());
            Ok(())
        }
    }

    struct FakeUp;
    impl Upload for FakeUp {
        fn put(&self, _: &ReelSlot, _: &Path) -> Result<(), Fail> {
            Ok(())
        }
    }

    fn video(dir: &Path, name: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, b"video").unwrap();
        p.to_string_lossy().to_string()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pierscrm-trial-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn status(c: &Connection, id: i64) -> (String, Option<String>) {
        c.query_row("SELECT status, error FROM trial_reels WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    const NO_WAIT: &dyn Fn(Duration) = &|_| {};

    #[test]
    fn slots_fill_each_day_and_skip_the_past_and_the_taken() {
        let times = parse_times("21:30, 10:00;16:00 nope");
        assert_eq!(times.len(), 3);
        let mut taken = HashSet::new();
        taken.insert("2027-01-02 10:00".to_string());
        let got = plan_slots(&taken, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), at("2027-01-01 12:00"), &times, 4);
        assert_eq!(got, vec!["2027-01-01 16:00", "2027-01-01 21:30", "2027-01-02 16:00", "2027-01-02 21:30"]);
        // A start day in the past starts today.
        let got = plan_slots(&HashSet::new(), NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), at("2027-01-01 22:00"), &times, 1);
        assert_eq!(got, vec!["2027-01-02 10:00"]);
        assert!(plan_slots(&taken, NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), at("2027-01-01 12:00"), &[], 3).is_empty());
    }

    #[test]
    fn adding_a_folder_reads_side_captions_and_takes_free_slots() {
        let c = setup();
        let d = tmp("add");
        video(&d, "b.mp4");
        video(&d, "a.mov");
        std::fs::write(d.join("a.txt"), "  Caption of A \n").unwrap();
        std::fs::write(d.join("notes.pdf"), "x").unwrap();
        let n = add(&c, &[d.to_string_lossy().to_string()], NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), "Common", at("2027-01-01 08:00")).unwrap();
        assert_eq!(n, 2);
        let rows: Vec<(String, String, String)> = c
            .prepare("SELECT file_path, caption, scheduled_at FROM trial_reels ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(rows[0].0.ends_with("a.mov"));
        assert_eq!((rows[0].1.as_str(), rows[0].2.as_str()), ("Caption of A", "2027-01-01 10:00"));
        assert_eq!((rows[1].1.as_str(), rows[1].2.as_str()), ("Common", "2027-01-01 16:00"));
        // A second batch never lands on a slot already taken.
        add(&c, &[video(&d, "c.mp4")], NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), "", at("2027-01-01 08:00")).unwrap();
        let third: String = c.query_row("SELECT scheduled_at FROM trial_reels ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        assert_eq!(third, "2027-01-01 21:30");
        assert!(add(&c, &[d.join("notes.pdf").to_string_lossy().to_string()], NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), "", at("2027-01-01 08:00")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_due_reel_is_sent_as_a_trial_published_and_cleaned_up() {
        let c = setup();
        let d = tmp("pub");
        add(&c, &[video(&d, "one.mp4")], NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), "Hello", at("2027-01-01 08:00")).unwrap();
        let (ig, site) = (FakeIg::default(), FakeSite::default());
        *ig.statuses.lock().unwrap() = vec!["IN_PROGRESS", "FINISHED"];
        // Not due yet: nothing leaves.
        assert!(tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 09:59"), NO_WAIT).is_empty());
        assert!(ig.said().is_empty());
        let out = tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 10:01"), NO_WAIT);
        assert_eq!(out.len(), 1);
        assert!(out[0].ok);
        assert_eq!(ig.said(), vec!["create 178 https://get/k [Hello] auto=false", "publish c1"]);
        assert_eq!(*site.deleted.lock().unwrap(), vec!["crm-reels/k.mp4"]);
        let (link, when): (String, String) = c.query_row("SELECT permalink, published_at FROM trial_reels", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(link, "https://www.instagram.com/reel/m1/");
        assert_eq!(when, "2027-01-01 10:01");
        // Published: the next pass has nothing to do.
        assert!(tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 10:02"), NO_WAIT).is_empty());
        assert_eq!(ig.said().len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_interrupted_publication_never_goes_out_twice() {
        let c = setup();
        let d = tmp("twice");
        add(&c, &[video(&d, "one.mp4")], NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), "", at("2027-01-01 08:00")).unwrap();
        let (ig, site) = (FakeIg::default(), FakeSite::default());
        // The publish call fails on the network although Instagram took it.
        *ig.fail_publish.lock().unwrap() = Some(Fail::Retry("réseau : coupé".into()));
        assert!(tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 10:00"), NO_WAIT).is_empty());
        assert_eq!(status(&c, 1), ("planned".into(), Some("réseau : coupé".into())));
        // Next pass: the container says PUBLISHED, so nothing is sent again.
        *ig.statuses.lock().unwrap() = vec!["PUBLISHED"];
        let out = tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 10:01"), NO_WAIT);
        assert!(out[0].ok);
        assert_eq!(ig.said().iter().filter(|s| s.starts_with("create")).count(), 1);
        assert_eq!(ig.said().iter().filter(|s| s.starts_with("publish")).count(), 1);
        assert_eq!(status(&c, 1).0, "published");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failures_missing_files_late_reels_and_the_daily_cap() {
        let c = setup();
        let d = tmp("fail");
        let start = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        add(&c, &[video(&d, "a.mp4"), video(&d, "b.mp4"), video(&d, "c.mp4"), video(&d, "d.mp4")], start, "", at("2027-01-01 08:00")).unwrap();
        let (ig, site) = (FakeIg::default(), FakeSite::default());
        // A refusal that will not change on a retry: failed at once, and told.
        *ig.fail_publish.lock().unwrap() = Some(Fail::Stop("Instagram : vidéo refusée".into()));
        let out = tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 10:00"), NO_WAIT);
        assert_eq!(out[0].error.as_deref(), Some("Instagram : vidéo refusée"));
        assert_eq!(status(&c, 1).0, "failed");
        // The file is gone.
        std::fs::remove_file(d.join("b.mp4")).unwrap();
        let out = tick_with(&c, &ig, &site, &FakeUp, at("2027-01-01 16:00"), NO_WAIT);
        assert!(out[0].error.as_deref().unwrap().contains("fichier"));
        // The app was closed all night: the 21:30 reel is set aside, the next
        // morning's one goes out.
        let out = tick_with(&c, &ig, &site, &FakeUp, at("2027-01-02 10:00"), NO_WAIT);
        assert_eq!(status(&c, 3).0, "missed");
        assert_eq!(out.len(), 2);
        assert_eq!(status(&c, 4).0, "published");
        // Daily cap of 1: a reel due now waits.
        c.execute("INSERT INTO settings (key, value) VALUES ('trial_daily_cap', '1')", []).unwrap();
        add(&c, &[video(&d, "e.mp4")], start, "", at("2027-01-02 10:00")).unwrap();
        assert!(tick_with(&c, &ig, &site, &FakeUp, at("2027-01-02 16:00"), NO_WAIT).is_empty());
        assert_eq!(status(&c, 5).0, "planned");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn instagram_answers_in_plain_words() {
        assert_eq!(read_answer(200, r#"{"id":"17"}"#, "id"), Ok("17".into()));
        assert_eq!(read_answer(200, r#"{"user_id":178,"username":"x"}"#, "user_id"), Ok("178".into()));
        assert!(matches!(read_answer(400, r#"{"error":{"message":"Invalid OAuth access token","code":190}}"#, "id"), Err(Fail::Stop(m)) if m.contains("jeton")));
        assert!(matches!(read_answer(400, r#"{"error":{"message":"Application request limit reached","code":4}}"#, "id"), Err(Fail::Retry(_))));
        assert!(matches!(read_answer(400, r#"{"error":{"message":"x","code":100,"error_user_msg":"La vidéo est trop courte"}}"#, "id"), Err(Fail::Stop(m)) if m.contains("trop courte")));
        assert!(matches!(read_answer(502, "<html>", "id"), Err(Fail::Retry(_))));
        assert!(matches!(read_answer(200, "{}", "id"), Err(Fail::Stop(_))));
    }

    #[test]
    fn connecting_keeps_the_account_and_the_token_is_extended_weekly() {
        let c = setup();
        let ig = FakeIg::default();
        let acc = connect_with(&c, &ig, "tok", at("2027-01-01 10:00")).unwrap();
        assert_eq!(acc.username, "madebypiers");
        let o = overview(&c, at("2027-01-01 10:00"));
        assert!(o.connected);
        assert_eq!(o.token_expires_at.as_deref(), Some("2027-03-02 10:00"));
        // Too early the same day, due the next one.
        refresh_token_if_due(&c, &ig, at("2027-01-01 20:00"));
        assert_eq!(setting(&c, "ig_token_refreshed_at").as_deref(), Some("2026-12-26 10:00"));
        refresh_token_if_due(&c, &ig, at("2027-01-02 11:00"));
        assert_eq!(setting(&c, "ig_token_refreshed_at").as_deref(), Some("2027-01-02 11:00"));
        assert_eq!(setting(&c, "ig_token_expires_at").as_deref(), Some("2027-03-03 11:00"));
    }
}

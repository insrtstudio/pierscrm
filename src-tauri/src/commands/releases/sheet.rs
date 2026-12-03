//! The distributor sheet of a release, and what stands in its way.
//!
//! The fields, which of them are required, the accepted audio and cover
//! formats and the lead times are those of Virgin Music Group's Central
//! (the Ingrooves CMS), as its help centre states them (read 2026-12-03):
//!  - "Metadata Fields and Requirements" for the required fields;
//!  - style guide 5 (title and version), 7 (single-track products), 10
//!    (publisher and PRO), 14 (C and P lines), "Writers", "Change Request
//!    Guidelines" (legal names, no compound artist);
//!  - "Audio Validation Rules" and "Cover Image Validation Rules";
//!  - "Spotify Required Lead Time": a new product is submitted 10 business
//!    days or more before its release date.
//!
//! `check` turns all of that into a list of issues, worst first: the first
//! one is the problem to deal with now.

use super::{Card, Release};
use chrono::{Datelike, NaiveDate, Weekday};
use regex::Regex;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Fields Central refuses to submit without (the two files included).
pub const REQUIRED: &[&str] = &[
    "title",
    "artists",
    "primary_language",
    "label",
    "catalog",
    "upc",
    "genre",
    "price_tier",
    "release_date",
    "c_line",
    "p_line",
    "isrc",
    "audio_language",
    "explicit",
    "writers",
    "publisher",
    "pro",
    "audio_file",
    "cover_file",
];

/// Written in the UPC or ISRC field when the distributor assigns the code.
pub const AUTO: &str = "auto";
/// Business days Virgin asks for between a submission and the release day.
pub const SUBMIT_DAYS: i64 = 10;

const SETTING: &str = "release_sheet_defaults";
/// What rarely changes from one release to the next, kept from the last sheet.
const KEPT: &[&str] = &[
    "primary_language",
    "label",
    "catalog",
    "price_tier",
    "c_line",
    "p_line",
    "audio_language",
    "explicit",
    "writers",
    "producers",
    "publisher",
    "pro",
    "contributors",
];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Issue {
    pub code: &'static str,
    /// 3 the release date is at risk, 2 the distributor will reject it,
    /// 1 something is missing or late, 0 advice.
    pub level: u8,
    /// The sheet field it is about.
    pub field: Option<&'static str>,
    pub detail: Option<String>,
    pub n: Option<i64>,
    pub date: Option<String>,
}

impl Issue {
    fn new(code: &'static str, level: u8) -> Self {
        Issue { code, level, field: None, detail: None, n: None, date: None }
    }
    fn on(mut self, field: &'static str) -> Self {
        self.field = Some(field);
        self
    }
    fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }
    fn n(mut self, n: i64) -> Self {
        self.n = Some(n);
        self
    }
    fn date(mut self, d: NaiveDate) -> Self {
        self.date = Some(d.format("%Y-%m-%d").to_string());
        self
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Health {
    pub release_id: i64,
    pub issues: Vec<Issue>,
}

// ---------------------------------------------------------------------------
// Dates
// ---------------------------------------------------------------------------

fn is_business(d: NaiveDate) -> bool {
    !matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
}

/// The day `n` business days before `d`.
pub fn business_days_before(d: NaiveDate, n: i64) -> NaiveDate {
    let mut day = d;
    let mut left = n;
    while left > 0 {
        day = day.pred_opt().unwrap_or(day);
        if is_business(day) {
            left -= 1;
        }
    }
    day
}

/// Business days from `from` (excluded) to `to` (included), negative when `to` is past.
pub fn business_days_between(from: NaiveDate, to: NaiveDate) -> i64 {
    let (a, b, sign) = if to >= from { (from, to, 1) } else { (to, from, -1) };
    let mut n = 0;
    let mut day = a;
    while day < b {
        day = day.succ_opt().unwrap_or(b);
        if is_business(day) {
            n += 1;
        }
    }
    n * sign
}

fn parse_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

/// The submission left: the distributor card is done, or its "Soumis" step is ticked.
fn submitted(card: &Card) -> bool {
    card.col == "done"
        || card.data["checklist"]
            .as_array()
            .is_some_and(|steps| steps.iter().any(|s| s["done"].as_bool() == Some(true) && s["label"].as_str().is_some_and(|l| l.starts_with("Soumis"))))
}

fn sheet_issues(r: &Release, fields: &Value, out: &mut Vec<Issue>) {
    let f = |k: &str| fields[k].as_str().unwrap_or("").trim().to_string();
    for key in REQUIRED {
        if f(key).is_empty() {
            out.push(Issue::new("missing", 1).on(key));
        }
    }

    // Style guide 5: nothing but the title in the title.
    let version_words = re(r"(?i)[\(\[][^\)\]]*\b(mix|edit|remix|version|remaster(ed)?|live|extended|instrumental|dub|rework|bootleg)\b[^\)\]]*[\)\]]");
    let feat = re(r"(?i)\b(feat\.?|ft\.?|featuring)(\s|$)");
    let generic = re(r"(?i)\b(original mix|album version|previously unreleased)\b");
    let suffix = re(r"(?i)(\s-\s*(single|ep)\s*$|[\(\[]\s*(single|ep)\s*[\)\]])");
    let title = f("title");
    if let Some(m) = version_words.find(&title) {
        out.push(Issue::new("title_version", 2).on("title").detail(m.as_str()));
    }
    for key in ["title", "version"] {
        let v = f(key);
        if feat.is_match(&v) {
            out.push(Issue::new("title_feat", 2).on(key));
        }
        if let Some(m) = generic.find(&v).or_else(|| suffix.find(&v)) {
            out.push(Issue::new("title_extra", 2).on(key).detail(m.as_str().trim()));
        }
    }

    // One artist per artist field.
    let compound = re(r"(?i)(\s(&|x|vs\.?|feat\.?|ft\.?|and|et)\s|,)");
    if let Some(a) = r.artists.iter().find(|a| compound.is_match(a)) {
        out.push(Issue::new("compound_artist", 1).on("artists").detail(a.clone()));
    }
    if r.artists.len() >= 4 {
        out.push(Issue::new("four_artists", 0).on("artists"));
    }

    // Writers: legal names, first name then last name, each with a role.
    let role = re(r"\(([^)]*)\)\s*$");
    for w in f("writers").split([';', '\n']).map(str::trim).filter(|w| !w.is_empty()) {
        let name = role.replace(w, "").trim().to_string();
        let stage = r.artists.iter().any(|a| a.eq_ignore_ascii_case(&name));
        if name.split_whitespace().count() < 2 || stage {
            out.push(Issue::new("writer_name", 2).on("writers").detail(name));
        } else if !role.is_match(w) {
            out.push(Issue::new("writer_role", 1).on("writers").detail(name));
        }
    }

    // Style guide 10 and 14.
    let line = re(r"^(©|℗|\([cCpP]\))?\s*\d{4}\s+\S");
    for key in ["c_line", "p_line"] {
        let v = f(key);
        if !v.is_empty() && !line.is_match(&v) {
            out.push(Issue::new("line_format", 2).on(key));
        }
    }
    for key in ["publisher", "pro"] {
        let v = f(key);
        if v.contains('(') || re(r"(\s&\s|/|;)").is_match(&v) {
            out.push(Issue::new("one_per_field", 2).on(key));
        }
    }

    let isrc = f("isrc");
    if !isrc.is_empty() && isrc != AUTO && !re(r"(?i)^[a-z]{2}-?[a-z0-9]{3}-?\d{2}-?\d{5}$").is_match(&isrc) {
        out.push(Issue::new("isrc_format", 2).on("isrc"));
    }
    let upc = f("upc");
    if !upc.is_empty() && upc != AUTO && !re(r"^\d{12,13}$").is_match(&upc) {
        out.push(Issue::new("upc_format", 2).on("upc"));
    }

    if let (Some(pre), Some(day)) = (parse_day(&f("preorder_date")), r.release_date.as_deref().and_then(parse_day)) {
        if pre >= day {
            out.push(Issue::new("preorder_after", 2).on("preorder_date"));
        }
    }

    // Files, from what `probe` read in them.
    let audio: Vec<String> = f("audio_info").split('|').map(str::to_string).collect();
    if audio.len() >= 6 {
        let num = |i: usize| audio[i].parse::<i64>().unwrap_or(0);
        if !["wav", "aiff", "flac"].contains(&audio[0].as_str()) {
            out.push(Issue::new("audio_format", 2).on("audio_file").detail(audio[0].to_uppercase()));
        } else {
            if audio[5] != "pcm" || ![16, 24].contains(&num(2)) {
                out.push(Issue::new("audio_bits", 2).on("audio_file").detail(if audio[5] == "float" { format!("{} bits flottant", num(2)) } else { format!("{} bits", num(2)) }));
            }
            if ![44100, 48000, 88200, 96000, 176400, 192000].contains(&num(1)) {
                out.push(Issue::new("audio_rate", 2).on("audio_file").detail(format!("{} Hz", num(1))));
            }
            if !(1..=2).contains(&num(3)) {
                out.push(Issue::new("audio_channels", 2).on("audio_file").n(num(3)));
            }
        }
    }
    let cover: Vec<String> = f("cover_info").split('|').map(str::to_string).collect();
    if cover.len() >= 4 {
        let num = |i: usize| cover[i].parse::<i64>().unwrap_or(0);
        let size = format!("{} x {}", num(1), num(2));
        if !["jpeg", "tiff"].contains(&cover[0].as_str()) {
            out.push(Issue::new("cover_type", 2).on("cover_file").detail(cover[0].to_uppercase()));
        } else if num(1) > 0 {
            if num(1) != num(2) {
                out.push(Issue::new("cover_square", 2).on("cover_file").detail(size));
            } else if num(1) < 1500 {
                out.push(Issue::new("cover_small", 2).on("cover_file").detail(size));
            } else if num(1) < 3000 {
                out.push(Issue::new("cover_reco", 0).on("cover_file").detail(size));
            }
            if num(3) != 3 {
                out.push(Issue::new("cover_rgb", 2).on("cover_file"));
            }
        }
    }

    if f("contributors").is_empty() {
        out.push(Issue::new("no_contributors", 0).on("contributors"));
    }
}

/// Everything that stands between a release and its day, worst first.
pub fn check(r: &Release, cards: &[Card], today: NaiveDate) -> Vec<Issue> {
    let mut out = Vec::new();
    let Some(day) = r.release_date.as_deref().and_then(parse_day) else {
        return out;
    };
    let mine: Vec<&Card> = cards.iter().filter(|c| c.release_id == r.id).collect();
    let distri = mine.iter().find(|c| c.kind == "distri");
    let sent = distri.is_some_and(|c| submitted(c));

    if !sent {
        if let Some(meta) = mine.iter().find(|c| c.kind == "meta") {
            sheet_issues(r, &meta.data["fields"], &mut out);
        }
        if distri.is_some() && today <= day {
            let by = business_days_before(day, SUBMIT_DAYS);
            let left = business_days_between(today, by);
            if today > by {
                out.push(Issue::new("submit_late", 3).n(business_days_between(today, day)).date(by));
            } else if left <= 5 {
                out.push(Issue::new("submit_soon", 1).n(left).date(by));
            }
        }
    }
    if today <= day {
        let days = (day - today).num_days();
        if days < 7 && mine.iter().any(|c| c.kind == "pitch" && c.col != "done") {
            out.push(Issue::new("pitch_late", 1).n(days));
        }
        if r.listen_url.is_none() && mine.iter().any(|c| super::CAMPAIGN_KINDS.contains(&c.kind.as_str()) && c.col != "done") {
            out.push(Issue::new("no_link", 1));
        }
    }
    let today_s = today.format("%Y-%m-%d").to_string();
    let late: Vec<&&Card> = mine.iter().filter(|c| c.col != "done" && c.due_date < today_s).collect();
    if let Some(first) = late.iter().min_by(|a, b| a.due_date.cmp(&b.due_date)) {
        out.push(Issue::new("late_steps", 1).n(late.len() as i64).detail(first.title.clone()));
    }

    out.sort_by(|a, b| b.level.cmp(&a.level));
    out
}

// ---------------------------------------------------------------------------
// Usual values
// ---------------------------------------------------------------------------

fn kept(conn: &Connection) -> Map<String, Value> {
    crate::secrets::read_setting(conn, SETTING)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// "INSRT019" gives "INSRT020": the trailing number goes up by one, same width.
fn next_catalog(last: &str) -> String {
    let digits = last.chars().rev().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return String::new();
    }
    let (head, tail) = last.split_at(last.len() - digits);
    match tail.parse::<u64>() {
        Ok(n) => format!("{head}{:0width$}", n + 1, width = digits),
        Err(_) => String::new(),
    }
}

/// What a sheet starts with: the release itself, then the usual values of the label.
pub fn starting_fields(conn: &Connection, r: &Release) -> Value {
    let mut fields = Map::new();
    let day = r.release_date.clone().unwrap_or_default();
    let year = day.get(..4).unwrap_or("").to_string();
    for (k, v) in kept(conn) {
        let Some(v) = v.as_str().map(str::trim).filter(|v| !v.is_empty()) else { continue };
        let v = match k.as_str() {
            "catalog" => next_catalog(v),
            // The year of a C or P line follows the release.
            "c_line" | "p_line" if year.len() == 4 => re(r"\d{4}").replace(v, year.as_str()).to_string(),
            _ => v.to_string(),
        };
        if !v.is_empty() {
            fields.insert(k, json!(v));
        }
    }
    fields.insert("title".into(), json!(r.name));
    fields.insert("artists".into(), json!(r.artists.join(", ")));
    fields.insert("genre".into(), json!(r.genre));
    fields.insert("release_date".into(), json!(day));
    fields.entry("label".to_string()).or_insert(json!("insrt"));
    fields.entry("upc".to_string()).or_insert(json!(AUTO));
    fields.entry("isrc".to_string()).or_insert(json!(AUTO));
    Value::Object(fields)
}

/// Keeps the stable values of a sheet for the next release.
pub fn remember(conn: &Connection, fields: &Value) {
    let mut all = kept(conn);
    let mut changed = false;
    for key in KEPT {
        if let Some(v) = fields[*key].as_str().map(str::trim).filter(|v| !v.is_empty()) {
            if all.get(*key).and_then(Value::as_str) != Some(v) {
                all.insert((*key).to_string(), json!(v));
                changed = true;
            }
        }
    }
    if changed {
        let _ = crate::secrets::write_setting(conn, SETTING, &Value::Object(all).to_string());
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

fn u16le(b: &[u8]) -> u32 {
    u16::from_le_bytes([b[0], b[1]]) as u32
}
fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
fn u16be(b: &[u8]) -> u32 {
    u16::from_be_bytes([b[0], b[1]]) as u32
}
fn u32be(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Walks the chunks of a RIFF or IFF file: (id, size, the first bytes of the chunk).
fn chunks(file: &mut std::fs::File, big_endian: bool) -> Vec<([u8; 4], u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 12u64;
    for _ in 0..200 {
        let mut head = [0u8; 8];
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(&mut head).is_err() {
            break;
        }
        let size = if big_endian { u32be(&head[4..]) } else { u32le(&head[4..]) } as u64;
        let mut body = vec![0u8; size.min(64) as usize];
        if file.read_exact(&mut body).is_err() {
            break;
        }
        out.push(([head[0], head[1], head[2], head[3]], size, body));
        pos += 8 + size + (size & 1);
    }
    out
}

/// "wav|44100|24|2|366|pcm": container, rate, bits, channels, seconds, pcm or float.
fn audio(path: &Path, head: &[u8]) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    if head.len() >= 12 && (&head[..4] == b"RIFF" || &head[..4] == b"RF64") && &head[8..12] == b"WAVE" {
        let all = chunks(&mut file, false);
        let fmt = &all.iter().find(|c| &c.0 == b"fmt " && c.2.len() >= 16)?.2;
        let mut tag = u16le(&fmt[0..]);
        if tag == 0xFFFE && fmt.len() >= 26 {
            tag = u16le(&fmt[24..]);
        }
        let (channels, rate, byte_rate, bits) = (u16le(&fmt[2..]), u32le(&fmt[4..]), u32le(&fmt[8..]), u16le(&fmt[14..]));
        let data = all.iter().find(|c| &c.0 == b"data").map(|c| c.1).unwrap_or(0);
        let secs = if byte_rate > 0 { data / byte_rate as u64 } else { 0 };
        return Some(format!("wav|{rate}|{bits}|{channels}|{secs}|{}", if tag == 3 { "float" } else { "pcm" }));
    }
    if head.len() >= 12 && &head[..4] == b"FORM" && (&head[8..12] == b"AIFF" || &head[8..12] == b"AIFC") {
        let all = chunks(&mut file, true);
        let comm = &all.iter().find(|c| &c.0 == b"COMM" && c.2.len() >= 18)?.2;
        let (channels, frames, bits) = (u16be(&comm[0..]), u32be(&comm[2..]) as f64, u16be(&comm[6..]));
        // The sample rate is an 80-bit extended float.
        let exponent = (u16be(&comm[8..]) & 0x7FFF) as i32;
        let mantissa = u64::from_be_bytes(comm[10..18].try_into().ok()?) as f64;
        let rate = mantissa * 2f64.powi(exponent - 16383 - 63);
        let secs = if rate > 0.0 { (frames / rate) as u64 } else { 0 };
        let float = comm.len() >= 22 && (&comm[18..22] == b"fl32" || &comm[18..22] == b"FL32" || &comm[18..22] == b"fl64");
        return Some(format!("aiff|{}|{bits}|{channels}|{secs}|{}", rate.round() as u64, if float { "float" } else { "pcm" }));
    }
    if head.len() >= 26 && &head[..4] == b"fLaC" {
        let s = &head[8..];
        let rate = (u32be(&[0, s[10], s[11], s[12]]) >> 4) as u64;
        let channels = ((s[12] >> 1) & 0x07) + 1;
        let bits = (((s[12] & 0x01) << 4) | (s[13] >> 4)) + 1;
        let samples = (((s[13] & 0x0F) as u64) << 32) | u32be(&s[14..18]) as u64;
        let secs = if rate > 0 { samples / rate } else { 0 };
        return Some(format!("flac|{rate}|{bits}|{channels}|{secs}|pcm"));
    }
    None
}

/// "jpeg|3000|3000|3": type, width, height, colour channels.
fn image(path: &Path, head: &[u8]) -> Option<String> {
    if head.starts_with(&[0xFF, 0xD8]) {
        let bytes = std::fs::read(path).ok()?;
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            if marker == 0xFF {
                i += 1;
                continue;
            }
            if (0xD0..=0xD9).contains(&marker) || marker == 0x01 {
                i += 2;
                continue;
            }
            let len = u16be(&bytes[i + 2..]) as usize;
            if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
                return Some(format!("jpeg|{}|{}|{}", u16be(&bytes[i + 7..]), u16be(&bytes[i + 5..]), bytes[i + 9]));
            }
            i += 2 + len;
        }
        return Some("jpeg|0|0|3".into());
    }
    if head.starts_with(b"\x89PNG") && head.len() >= 24 {
        return Some(format!("png|{}|{}|3", u32be(&head[16..]), u32be(&head[20..])));
    }
    let little = head.starts_with(b"II*\0");
    if little || head.starts_with(b"MM\0*") {
        let bytes = std::fs::read(path).ok()?;
        let r16 = |b: &[u8]| if little { u16le(b) } else { u16be(b) };
        let r32 = |b: &[u8]| if little { u32le(b) } else { u32be(b) };
        let ifd = r32(bytes.get(4..8)?) as usize;
        let count = r16(bytes.get(ifd..ifd + 2)?) as usize;
        let (mut w, mut h, mut samples) = (0, 0, 3);
        for n in 0..count {
            let e = bytes.get(ifd + 2 + n * 12..ifd + 14 + n * 12)?;
            let value = if r16(&e[2..]) == 3 { r16(&e[8..]) } else { r32(&e[8..]) };
            match r16(e) {
                256 => w = value,
                257 => h = value,
                277 => samples = value,
                _ => {}
            }
        }
        return Some(format!("tiff|{w}|{h}|{samples}"));
    }
    None
}

/// Reads what a master or a cover is, from its first bytes.
pub fn probe(path: &Path) -> Result<String, String> {
    let mut head = vec![0u8; 64];
    let mut file = std::fs::File::open(path).map_err(|_| "Fichier introuvable.".to_string())?;
    let n = file.read(&mut head).map_err(|e| e.to_string())?;
    head.truncate(n);
    if let Some(info) = audio(path, &head).or_else(|| image(path, &head)) {
        return Ok(info);
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    Ok(match ext.as_str() {
        "mp3" | "m4a" | "aac" | "ogg" | "opus" | "wma" => format!("{ext}|0|0|0|0|lossy"),
        "gif" | "webp" | "heic" | "bmp" | "pdf" | "psd" => format!("{ext}|0|0|3"),
        _ => String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(s: &str) -> NaiveDate {
        parse_day(s).unwrap()
    }

    fn release(date: &str) -> Release {
        Release { id: 1, name: "Night Shift".into(), artist: "Piers".into(), artists: vec!["Piers".into()], release_date: Some(date.into()), listen_url: Some("https://x".into()), ..Default::default() }
    }

    fn card(kind: &str, due: &str, col: &str, data: Value) -> Card {
        Card { id: 1, release_id: 1, release_name: String::new(), kind: kind.into(), title: kind.into(), due_date: due.into(), col: col.into(), pos: 0, data, targets: 0, drafts: 0, sent: 0, replies: 0, followups_due: 0 }
    }

    fn full_sheet() -> Value {
        json!({ "title": "Night Shift", "artists": "Piers", "primary_language": "English", "label": "insrt", "catalog": "INSRT020", "upc": "auto",
            "genre": "Tech house", "price_tier": "T3", "release_date": "2027-03-12", "c_line": "2027 insrt", "p_line": "2027 insrt", "isrc": "auto",
            "audio_language": "English", "explicit": "no", "writers": "Jean Dupont (Composer)", "publisher": "insrt", "pro": "SACEM",
            "audio_file": "/m.wav", "audio_info": "wav|44100|24|2|366|pcm", "cover_file": "/c.jpg", "cover_info": "jpeg|3000|3000|3", "contributors": "Jean Dupont (Drums)" })
    }

    fn codes(issues: &[Issue]) -> Vec<&'static str> {
        issues.iter().map(|i| i.code).collect()
    }

    #[test]
    fn business_days_skip_weekends() {
        // Friday 12 March 2027, ten business days back is Friday 26 February.
        assert_eq!(business_days_before(day("2027-03-12"), 10), day("2027-02-26"));
        assert_eq!(business_days_between(day("2027-02-26"), day("2027-03-12")), 10);
        assert_eq!(business_days_between(day("2027-03-12"), day("2027-02-26")), -10);
        assert_eq!(business_days_between(day("2027-03-12"), day("2027-03-12")), 0);
    }

    #[test]
    fn a_clean_sheet_far_from_the_date_has_nothing_to_say() {
        let cards = vec![card("meta", "2027-02-05", "done", json!({ "fields": full_sheet() })), card("distri", "2027-02-12", "todo", json!({}))];
        assert!(check(&release("2027-03-12"), &cards, day("2027-01-10")).is_empty());
        // No date, no plan, nothing to check.
        let mut r = release("2027-03-12");
        r.release_date = None;
        assert!(check(&r, &cards, day("2027-01-10")).is_empty());
    }

    #[test]
    fn the_sheet_is_held_to_the_distributor_rules() {
        let mut sheet = full_sheet();
        for (k, v) in [
            ("title", "Night Shift (Extended Mix)"),
            ("version", "Original Mix"),
            ("writers", "Piers; Jean Dupont"),
            ("c_line", "insrt 2027"),
            ("isrc", "FR-123"),
            ("upc", "12345"),
            ("pro", "SACEM / ASCAP"),
            ("preorder_date", "2027-03-12"),
            ("audio_info", "wav|44100|32|2|366|float"),
            ("cover_info", "jpeg|1400|1400|4"),
            ("genre", ""),
            ("contributors", ""),
        ] {
            sheet[k] = json!(v);
        }
        let cards = vec![card("meta", "2027-02-05", "doing", json!({ "fields": sheet }))];
        let got = check(&release("2027-03-12"), &cards, day("2027-01-10"));
        let c = codes(&got);
        for code in ["title_version", "title_extra", "writer_name", "writer_role", "line_format", "isrc_format", "upc_format", "one_per_field", "preorder_after", "audio_bits", "cover_small", "cover_rgb", "missing", "no_contributors"] {
            assert!(c.contains(&code), "{code} missing from {c:?}");
        }
        // Worst first, advice last.
        assert_eq!(got.first().unwrap().level, 2);
        assert_eq!(got.last().unwrap().code, "no_contributors");
        assert_eq!(got.iter().find(|i| i.code == "missing").unwrap().field, Some("genre"));
    }

    #[test]
    fn the_submission_deadline_comes_first_and_stops_once_submitted() {
        let sheet = json!({ "fields": full_sheet() });
        let mut cards = vec![card("meta", "2027-02-05", "done", sheet), card("distri", "2027-02-12", "todo", json!({ "checklist": [{ "label": "Soumis pour revue", "done": false }] }))];
        // Deadline is 26 February: a week before, a warning with the days left.
        let soon = check(&release("2027-03-12"), &cards, day("2027-02-22"));
        assert_eq!((soon[0].code, soon[0].n, soon[0].date.as_deref()), ("submit_soon", Some(4), Some("2027-02-26")));
        // Past it, it is the first problem, with the business days left before the release.
        let late = check(&release("2027-03-12"), &cards, day("2027-03-03"));
        assert_eq!((late[0].code, late[0].level, late[0].n), ("submit_late", 3, Some(7)));
        assert!(codes(&late).contains(&"late_steps"));
        // Once submitted, neither the deadline nor the sheet is checked again.
        cards[1].data = json!({ "checklist": [{ "label": "Soumis pour revue", "done": true }] });
        cards[0].data["fields"]["genre"] = json!("");
        assert_eq!(codes(&check(&release("2027-03-12"), &cards, day("2027-03-03"))), vec!["late_steps"]);
    }

    #[test]
    fn a_late_pitch_and_a_missing_link_are_flagged() {
        let mut r = release("2027-03-12");
        r.listen_url = None;
        let cards = vec![card("pitch", "2027-02-19", "todo", json!({})), card("dj", "2027-02-19", "doing", json!({}))];
        let c = codes(&check(&r, &cards, day("2027-03-08")));
        assert!(c.contains(&"pitch_late") && c.contains(&"no_link") && c.contains(&"late_steps"));
    }

    #[test]
    fn the_next_catalogue_number_keeps_its_shape() {
        assert_eq!(next_catalog("INSRT019"), "INSRT020");
        assert_eq!(next_catalog("insrt099"), "insrt100");
        assert_eq!(next_catalog("INSRT"), "");
    }

    #[test]
    fn files_are_read_from_their_headers() {
        let dir = std::env::temp_dir().join(format!("pierscrm-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 24-bit stereo WAV at 44.1 kHz, two seconds long.
        let mut wav = Vec::new();
        let data_len: u32 = 44100 * 6 * 2;
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(44100u32.to_le_bytes());
        wav.extend((44100u32 * 6).to_le_bytes());
        wav.extend(6u16.to_le_bytes());
        wav.extend(24u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        let p = dir.join("m.wav");
        std::fs::write(&p, &wav).unwrap();
        assert_eq!(probe(&p).unwrap(), "wav|44100|24|2|2|pcm");
        // A JPEG whose frame header says 3000 x 3000, three channels.
        let jpg: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x0B, 0xB8, 0x0B, 0xB8, 0x03, 0, 0, 0, 0];
        let p = dir.join("c.jpg");
        std::fs::write(&p, &jpg).unwrap();
        assert_eq!(probe(&p).unwrap(), "jpeg|3000|3000|3");
        let p = dir.join("m.mp3");
        std::fs::write(&p, b"ID3").unwrap();
        assert_eq!(probe(&p).unwrap(), "mp3|0|0|0|0|lossy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

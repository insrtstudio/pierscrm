//! Client of the insrt.studio CRM API (press kits, personal private EPK links,
//! link activity). Contract (v1):
//!
//! - `GET  {base}/api/crm/v1/press-kits?artist=<slug>` -> `{"pressKits":[{id,title,artistSlug,updatedAt}]}`
//! - `POST {base}/api/crm/v1/press-links` `{pressKitId, externalRef:"crm:<contact_id>", recipient:{name,email,organisation}, locale}`
//!   -> `{linkId, token, url}` (idempotent per externalRef)
//! - `GET  {base}/api/crm/v1/press-links/activity?since=<ISO>&pressKitId=<id>` -> `{"events":[...], "next": ISO}`
//! - `POST {base}/api/crm/v1/gigs` `{externalRef:"crm-event:<event_id>", artistSlug, date, startTime, venue, city,
//!   country, ticketUrl, status, published}` -> the stored gig (upsert per externalRef, see crate::commands::insrt_gigs)
//! - `POST {base}/api/crm/v1/press-kits` `{id?, artistSlug, title, content}` -> `{id, title, created}`
//!   (found by id, else by artist + title, else created; `content` replaces the kit's, see crate::commands::routing)
//! - `GET  {base}/api/crm/v1/unsubscribes?since=<ISO>` -> `{"unsubscribes":[{token,source,at}], "next": ISO}`
//!   (one-click unsubscribes recorded on `{base}/u/<token>`, see crate::commands::deliverability)
//!
//! - `POST {base}/api/crm/v1/reel-uploads` `{extension}` -> `{key, uploadUrl, uploadHeaders, videoUrl, expiresAt}`
//!   and `DELETE {base}/api/crm/v1/reel-uploads?key=<key>` (a short-lived home for a video Instagram
//!   has to fetch, see crate::commands::trial_reels)
//!
//! `Authorization: Bearer <insrt_api_token>` (a secret, see crate::secrets).
//! The HTTP side sits behind the `Insrt` trait so tests run on fixtures.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

pub const DEFAULT_BASE: &str = "https://insrt.studio";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PressKit {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artist_slug: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PressLink {
    pub link_id: String,
    #[serde(default)]
    pub token: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    pub id: String,
    #[serde(default)]
    pub link_id: Option<String>,
    #[serde(default)]
    pub external_ref: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub at: String,
    #[serde(default)]
    pub track_title: Option<String>,
    #[serde(default)]
    pub seconds: Option<f64>,
    #[serde(default)]
    pub completion: Option<f64>,
    #[serde(default)]
    pub rating: Option<f64>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ActivityPage {
    #[serde(default)]
    pub events: Vec<ActivityEvent>,
    #[serde(default)]
    pub next: Option<String>,
}

/// One gig as insrt stores it (`POST /api/crm/v1/gigs`). The whole gig is
/// sent on every change; only `published` + `status: confirmed` + upcoming
/// shows on the artist page.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GigPush {
    pub external_ref: String,
    pub artist_slug: String,
    /// YYYY-MM-DD
    pub date: String,
    /// HH:MM
    pub start_time: Option<String>,
    pub venue: String,
    pub city: Option<String>,
    pub country: Option<String>,
    pub ticket_url: Option<String>,
    /// confirmed | cancelled
    pub status: String,
    pub published: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GigAck {
    pub id: String,
    pub external_ref: String,
    pub published: bool,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// A press kit written from the CRM (`POST /api/crm/v1/press-kits`). The
/// whole `content` replaces the kit's (same JSON shape as the back office).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PressKitUpsert {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub artist_slug: String,
    pub title: String,
    pub content: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PressKitAck {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created: bool,
}

/// One one-click unsubscribe recorded on insrt (`/u/<token>`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Unsubscribe {
    pub token: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub at: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct UnsubscribePage {
    #[serde(default)]
    pub unsubscribes: Vec<Unsubscribe>,
    #[serde(default)]
    pub next: Option<String>,
}

/// Where to PUT a video and the URL Instagram reads it from (`POST reel-uploads`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReelSlot {
    pub key: String,
    pub upload_url: String,
    #[serde(default)]
    pub upload_headers: std::collections::BTreeMap<String, String>,
    pub video_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recipient {
    pub name: String,
    pub email: String,
    pub organisation: String,
}

pub trait Insrt: Send + Sync {
    fn press_kits(&self, artist_slug: &str) -> Result<Vec<PressKit>, String>;
    fn press_link(&self, press_kit_id: &str, contact_id: i64, recipient: &Recipient, locale: &str) -> Result<PressLink, String>;
    fn activity(&self, since: &str, press_kit_id: &str) -> Result<ActivityPage, String>;
    /// Upsert one gig on insrt (artist page dates). Defaulted so the fixture
    /// clients of the residency tests need not implement it.
    fn push_gig(&self, gig: &GigPush) -> Result<GigAck, String> {
        let _ = gig;
        Err("insrt: publication des dates indisponible.".into())
    }
    /// Create or update a press kit's content. Defaulted like `push_gig`.
    fn upsert_press_kit(&self, kit: &PressKitUpsert) -> Result<PressKitAck, String> {
        let _ = kit;
        Err("insrt: mise à jour du dossier presse indisponible.".into())
    }
    /// What the page of a kit shows right now (tracks, live numbers, videos,
    /// bio...) and a link to look at it: `GET press-kits/<id>/page`, passed
    /// through as the site sends it. Defaulted like `push_gig`.
    fn kit_page(&self, press_kit_id: &str) -> Result<serde_json::Value, String> {
        let _ = press_kit_id;
        Err("insrt: aperçu de la page indisponible.".into())
    }
    /// One-click unsubscribes recorded after `since`. Defaulted like `push_gig`.
    fn unsubscribes(&self, since: &str) -> Result<UnsubscribePage, String> {
        let _ = since;
        Err("insrt: désinscriptions indisponibles.".into())
    }
    /// A short-lived place for one video (`mp4` or `mov`). Defaulted like `push_gig`.
    fn reel_slot(&self, extension: &str) -> Result<ReelSlot, String> {
        let _ = extension;
        Err("insrt: dépôt de vidéo indisponible.".into())
    }
    /// Remove a video left by `reel_slot`. Defaulted like `push_gig`.
    fn reel_delete(&self, key: &str) -> Result<(), String> {
        let _ = key;
        Err("insrt: dépôt de vidéo indisponible.".into())
    }
}

// ---------------- JSON parsing (pure, tested on fixtures) ----------------

pub fn parse_press_kits(raw: &str) -> Result<Vec<PressKit>, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct R {
        #[serde(default)]
        press_kits: Vec<PressKit>,
    }
    serde_json::from_str::<R>(raw).map(|r| r.press_kits).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

pub fn parse_press_link(raw: &str) -> Result<PressLink, String> {
    serde_json::from_str(raw).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

pub fn parse_activity(raw: &str) -> Result<ActivityPage, String> {
    serde_json::from_str(raw).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

pub fn parse_press_kit_ack(raw: &str) -> Result<PressKitAck, String> {
    serde_json::from_str(raw).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

pub fn parse_unsubscribes(raw: &str) -> Result<UnsubscribePage, String> {
    serde_json::from_str(raw).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

pub fn parse_gig_ack(raw: &str) -> Result<GigAck, String> {
    serde_json::from_str(raw).map_err(|e| format!("insrt: réponse illisible ({})", e))
}

/// `crm-event:<event_id>`, the insrt key of a CRM gig.
pub fn gig_ref(event_id: i64) -> String {
    format!("crm-event:{}", event_id)
}

/// `crm:<contact_id>` -> contact id.
pub fn contact_of_ref(external_ref: &str) -> Option<i64> {
    external_ref.trim().strip_prefix("crm:")?.trim().parse().ok()
}

/// Lowercase ASCII slug of an artist name ("Piers" -> "piers").
pub fn slug(name: &str) -> String {
    let n = crate::db::normalise(name);
    if n.is_empty() {
        "artist".into()
    } else {
        n
    }
}

// ---------------- HTTP ----------------

pub struct HttpInsrt {
    base: String,
    token: String,
    http: reqwest::blocking::Client,
}

impl HttpInsrt {
    pub fn new(base: &str, token: &str) -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        HttpInsrt { base: base.trim().trim_end_matches('/').to_string(), token: token.trim().to_string(), http }
    }

    fn url(&self, path: &str, q: &[(&str, &str)]) -> Result<reqwest::Url, String> {
        reqwest::Url::parse_with_params(&format!("{}{}", self.base, path), q).map_err(|e| format!("insrt: adresse invalide ({})", e))
    }

    fn check(resp: reqwest::blocking::Response) -> Result<String, String> {
        let status = resp.status().as_u16();
        let body = resp.text().map_err(|e| e.to_string())?;
        match status {
            200..=299 => Ok(body),
            401 | 403 => Err("Jeton insrt invalide (Réglages, Intégrations).".into()),
            404 if body.contains("press_kit_not_found") => Err("insrt: press kit introuvable.".into()),
            404 if body.contains("artist_not_found") => Err("insrt: artiste introuvable sur le site (vérifier son nom).".into()),
            // A bare 404 means the CRM API itself is missing: site not deployed yet.
            404 => Err("insrt: l'API CRM n'est pas encore en ligne sur le site (déploiement en attente).".into()),
            400 => Err(format!("insrt: requête refusée ({})", body.chars().take(80).collect::<String>())),
            _ => Err(format!("insrt: HTTP {}", status)),
        }
    }
}

impl Insrt for HttpInsrt {
    fn press_kits(&self, artist_slug: &str) -> Result<Vec<PressKit>, String> {
        let resp = self
            .http
            .get(self.url("/api/crm/v1/press-kits", &[("artist", artist_slug)])?)
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_press_kits(&Self::check(resp)?)
    }

    fn press_link(&self, press_kit_id: &str, contact_id: i64, recipient: &Recipient, locale: &str) -> Result<PressLink, String> {
        let body = serde_json::json!({
            "pressKitId": press_kit_id,
            "externalRef": format!("crm:{}", contact_id),
            "recipient": recipient,
            "locale": if locale == "en" { "en" } else { "fr" },
        });
        let resp = self
            .http
            .post(format!("{}/api/crm/v1/press-links", self.base))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_press_link(&Self::check(resp)?)
    }

    fn kit_page(&self, press_kit_id: &str) -> Result<serde_json::Value, String> {
        let resp = self
            .http
            .get(format!("{}/api/crm/v1/press-kits/{}/page", self.base, press_kit_id))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        serde_json::from_str(&Self::check(resp)?).map_err(|e| format!("insrt: réponse illisible ({})", e))
    }

    fn activity(&self, since: &str, press_kit_id: &str) -> Result<ActivityPage, String> {
        let resp = self
            .http
            .get(self.url("/api/crm/v1/press-links/activity", &[("since", since), ("pressKitId", press_kit_id)])?)
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_activity(&Self::check(resp)?)
    }

    fn push_gig(&self, gig: &GigPush) -> Result<GigAck, String> {
        let resp = self
            .http
            .post(format!("{}/api/crm/v1/gigs", self.base))
            .bearer_auth(&self.token)
            .json(gig)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_gig_ack(&Self::check(resp)?)
    }

    fn upsert_press_kit(&self, kit: &PressKitUpsert) -> Result<PressKitAck, String> {
        let resp = self
            .http
            .post(format!("{}/api/crm/v1/press-kits", self.base))
            .bearer_auth(&self.token)
            .json(kit)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_press_kit_ack(&Self::check(resp)?)
    }

    fn unsubscribes(&self, since: &str) -> Result<UnsubscribePage, String> {
        let resp = self
            .http
            .get(self.url("/api/crm/v1/unsubscribes", &[("since", since)])?)
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        parse_unsubscribes(&Self::check(resp)?)
    }

    fn reel_slot(&self, extension: &str) -> Result<ReelSlot, String> {
        let resp = self
            .http
            .post(format!("{}/api/crm/v1/reel-uploads", self.base))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "extension": extension }))
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        serde_json::from_str(&Self::check(resp)?).map_err(|e| format!("insrt: réponse illisible ({})", e))
    }

    fn reel_delete(&self, key: &str) -> Result<(), String> {
        let resp = self
            .http
            .delete(self.url("/api/crm/v1/reel-uploads", &[("key", key)])?)
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| format!("insrt: {}", e))?;
        Self::check(resp).map(|_| ())
    }
}

/// The configured client, or None when no token is set (emails then carry the
/// campaign's plain asset links).
pub fn client(conn: &Connection) -> Option<Box<dyn Insrt>> {
    let token = crate::secrets::read_setting(conn, "insrt_api_token").filter(|t| !t.trim().is_empty())?;
    let base = crate::secrets::read_setting(conn, "insrt_api_base")
        .filter(|b| b.trim().starts_with("http"))
        .unwrap_or_else(|| DEFAULT_BASE.to_string());
    Some(Box::new(HttpInsrt::new(&base, &token)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_fixtures() {
        let kits = parse_press_kits(
            r#"{"pressKits":[{"id":"pk_1","title":"Piers EPK 2026","artistSlug":"piers","updatedAt":"2026-10-20T10:00:00Z"}]}"#,
        )
        .unwrap();
        assert_eq!(kits[0].id, "pk_1");
        assert_eq!(kits[0].artist_slug.as_deref(), Some("piers"));
        let link = parse_press_link(r#"{"linkId":"ln_9","token":"t0k","url":"https://insrt.studio/p/t0k"}"#).unwrap();
        assert_eq!(link.url, "https://insrt.studio/p/t0k");
        let page = parse_activity(
            r#"{"events":[
                {"id":"ev1","linkId":"ln_9","externalRef":"crm:42","type":"listen","at":"2026-10-28T14:00:00Z","trackTitle":"Mix ADE","seconds":240,"completion":0.4},
                {"id":"ev2","linkId":"ln_9","externalRef":"crm:42","type":"view","at":"2026-10-28T13:59:00Z"},
                {"id":"ev3","externalRef":"crm:42","type":"feedback","at":"2026-10-28T15:00:00Z","rating":5,"comment":"Top"}
            ],"next":"2026-10-28T15:00:01Z"}"#,
        )
        .unwrap();
        assert_eq!(page.events.len(), 3);
        assert_eq!(page.events[0].kind, "listen");
        assert_eq!(page.events[0].seconds, Some(240.0));
        assert_eq!(page.events[2].comment.as_deref(), Some("Top"));
        assert_eq!(page.next.as_deref(), Some("2026-10-28T15:00:01Z"));
        assert!(parse_activity("<html>").is_err());
        assert_eq!(contact_of_ref("crm:42"), Some(42));
        assert_eq!(contact_of_ref("hubspot:1"), None);
        assert_eq!(slug("Piers"), "piers");
    }

    #[test]
    fn gig_contract_fixtures() {
        let gig = GigPush {
            external_ref: gig_ref(42),
            artist_slug: "piers".into(),
            date: "2027-03-14".into(),
            start_time: Some("23:30".into()),
            venue: "Le Club".into(),
            city: Some("Paris".into()),
            country: Some("FR".into()),
            ticket_url: None,
            status: "confirmed".into(),
            published: true,
        };
        let v = serde_json::to_value(&gig).unwrap();
        assert_eq!(v["externalRef"], "crm-event:42");
        assert_eq!(v["artistSlug"], "piers");
        assert_eq!(v["startTime"], "23:30");
        assert_eq!(v["ticketUrl"], serde_json::Value::Null);
        assert_eq!(v["published"], true);
        let ack = parse_gig_ack(
            r#"{"id":"0b9c","externalRef":"crm-event:42","artistSlug":"piers","date":"2027-03-14","startTime":"23:30","venue":"Le Club",
                "city":"Paris","country":"FR","ticketUrl":null,"status":"confirmed","published":true,"updatedAt":"2026-10-29T18:50:06.548Z","created":true}"#,
        )
        .unwrap();
        assert_eq!(ack.id, "0b9c");
        assert_eq!(ack.external_ref, "crm-event:42");
        assert!(ack.published && ack.created);
        // An update has no surprise fields to trip over.
        let again = parse_gig_ack(r#"{"id":"0b9c","externalRef":"crm-event:42","published":false}"#).unwrap();
        assert!(!again.created && !again.published);
        assert!(parse_gig_ack(r#"{"error":"artist_not_found"}"#).is_err());
        assert!(parse_gig_ack("<html>").is_err());
    }

    #[test]
    fn unsubscribe_contract_fixtures() {
        let page = parse_unsubscribes(
            r#"{"unsubscribes":[{"token":"0123456789abcdef012345672d669e2ca689da42fee1b4f4663e15c4","source":"one_click","at":"2026-10-31T12:00:00.123Z"}],"next":"2026-10-31T12:00:00.123Z"}"#,
        )
        .unwrap();
        assert_eq!(page.unsubscribes.len(), 1);
        assert_eq!(page.unsubscribes[0].source.as_deref(), Some("one_click"));
        assert_eq!(page.next.as_deref(), Some("2026-10-31T12:00:00.123Z"));
        assert!(parse_unsubscribes(r#"{"unsubscribes":[],"next":"x"}"#).unwrap().unsubscribes.is_empty());
        assert!(parse_unsubscribes("<html>").is_err());
    }
}

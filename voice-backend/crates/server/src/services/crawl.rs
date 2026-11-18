//! Website imports: read a site's pages into a knowledge base.
//!
//! The crawl reads robots.txt, the sitemap and then links from the start page,
//! staying on the same site, 4 pages at a time. HTML pages become Markdown
//! documents (`services::webpage`), same-site PDFs are stored as they are.
//! Once every page is read, lines repeated on most pages (menus, footers)
//! are removed, thin and duplicate pages are skipped, and each page is
//! stored and embedded like an upload. A page imported before (same URL) is
//! replaced, not copied.
//!
//! Footers and maps are not page text, so the phone numbers, emails,
//! addresses, map pins and footer found across the site are gathered into
//! one "Contact and location" document. Map pins are named with the town
//! they are in (OpenStreetMap, free; skipped with fake providers).
//!
//! The server fetches addresses a user typed, so every connection, redirects
//! included, goes only to public internet addresses (see
//! [`webpage::public_ip`]); `CRAWL_ALLOW_PRIVATE` lifts that in local tests.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use common::{
    ids::{KbId, TenantId},
    AppError, ErrorCode,
};
use futures_util::future::join_all;
use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    redirect, Client, Url,
};
use serde::Serialize;
use serde_json::json;

use super::{
    kb_docs::{self, NewDocument},
    kb_optimise,
    util::sha256_hex,
    webpage::{self, Contacts, LinkKind, Page},
};
use crate::state::AppState;

/// Most pages one crawl may read.
pub const MAX_PAGES: u32 = 200;
/// Pages read when the request does not say.
pub const DEFAULT_PAGES: u32 = 50;
/// Pages fetched at once.
const PARALLEL: usize = 4;
/// Largest HTML page read.
const MAX_HTML_BYTES: usize = 3 * 1024 * 1024;
/// Largest PDF read (the upload limit).
const MAX_PDF_BYTES: usize = 20 * 1024 * 1024;
/// Largest sitemap or robots.txt read.
const MAX_META_BYTES: usize = 5 * 1024 * 1024;
/// Child sitemaps read from a sitemap index.
const MAX_CHILD_SITEMAPS: usize = 5;
/// A crawl stops reading new pages after this long.
const MAX_CRAWL_TIME: Duration = Duration::from_secs(10 * 60);
/// Pages with less text than this are skipped.
const MIN_TEXT_CHARS: usize = 150;
/// Skipped pages kept on the crawl row.
const MAX_SKIPPED_KEPT: usize = 50;

/// Resolves names to public addresses only.
struct PublicResolver {
    allow_private: bool,
}

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let allow_private = self.allow_private;
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| allow_private || webpage::public_ip(a.ip()))
                .collect();
            if addrs.is_empty() {
                return Err(format!("{host} is not a public internet address").into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Refuses URLs a crawl must not fetch, before any connection: anything
/// but http(s), and IP addresses outside the public internet (names are
/// checked when they are resolved).
pub fn check_url(url: &Url, allow_private: bool) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https addresses can be imported".to_owned());
    }
    match url.host() {
        None => Err("the address has no host".to_owned()),
        Some(url::Host::Domain(d)) if !d.contains('.') && !allow_private => {
            Err("the address must be a public website".to_owned())
        }
        Some(url::Host::Ipv4(ip)) if !allow_private && !webpage::public_ip(ip.into()) => {
            Err("the address must be a public website".to_owned())
        }
        Some(url::Host::Ipv6(ip)) if !allow_private && !webpage::public_ip(ip.into()) => {
            Err("the address must be a public website".to_owned())
        }
        _ => Ok(()),
    }
}

/// The HTTP client for one crawl.
pub fn client(allow_private: bool) -> Result<Client, AppError> {
    Client::builder()
        .user_agent("Mozilla/5.0 (compatible; VoiceAgentsKnowledgeImport/1.0)")
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(5))
        .no_proxy()
        .dns_resolver(Arc::new(PublicResolver { allow_private }))
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if let Err(e) = check_url(attempt.url(), allow_private) {
                attempt.error(e)
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| {
            AppError::new(
                ErrorCode::Internal,
                format!("could not build the web client: {e}"),
            )
        })
}

/// What one fetch gave.
enum Fetched {
    Html { url: Url, body: String },
    Pdf { url: Url, bytes: Vec<u8> },
    Skip(String),
}

/// Reads a response body up to `limit` bytes; `None` when it is larger.
async fn read_capped(mut res: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    if res.content_length().is_some_and(|n| n as usize > limit) {
        return None;
    }
    let mut out = Vec::new();
    loop {
        match res.chunk().await {
            Ok(Some(chunk)) => {
                if out.len() + chunk.len() > limit {
                    return None;
                }
                out.extend_from_slice(&chunk);
            }
            Ok(None) => return Some(out),
            Err(_) => return None,
        }
    }
}

async fn fetch(client: &Client, url: &Url, site: &str) -> Fetched {
    let res = match client.get(url.clone()).send().await {
        Ok(r) => r,
        Err(e) => {
            let why = if e.is_timeout() {
                "took too long to answer".to_owned()
            } else if e.is_redirect() {
                "redirects too often or to a blocked address".to_owned()
            } else if e.is_connect() {
                "could not connect".to_owned()
            } else {
                "could not be read".to_owned()
            };
            return Fetched::Skip(why);
        }
    };
    let final_url = res.url().clone();
    if webpage::site_of(&final_url) != site {
        return Fetched::Skip("goes to another site".to_owned());
    }
    if !res.status().is_success() {
        return Fetched::Skip(format!("answered {}", res.status().as_u16()));
    }
    let ctype = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ctype.contains("application/pdf") {
        return match read_capped(res, MAX_PDF_BYTES).await {
            Some(bytes) => Fetched::Pdf {
                url: final_url,
                bytes,
            },
            None => Fetched::Skip("PDF larger than 20 MB".to_owned()),
        };
    }
    if !(ctype.is_empty() || ctype.contains("text/html") || ctype.contains("xhtml")) {
        return Fetched::Skip(format!(
            "not a web page ({})",
            ctype.split(';').next().unwrap_or("")
        ));
    }
    match read_capped(res, MAX_HTML_BYTES).await {
        Some(bytes) => Fetched::Html {
            url: final_url,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        },
        None => Fetched::Skip("page larger than 3 MB".to_owned()),
    }
}

/// Reads a small text file (robots.txt, sitemap); `None` on any failure.
async fn fetch_text(client: &Client, url: &Url) -> Option<String> {
    let res = client.get(url.clone()).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    read_capped(res, MAX_META_BYTES)
        .await
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A page that was not imported, and why.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skipped {
    /// The page.
    pub url: String,
    /// Why, in plain words.
    pub reason: String,
}

/// Everything a crawl read, before saving.
#[derive(Debug, Default)]
pub struct Collected {
    /// HTML pages, in the order read.
    pub pages: Vec<(Url, Page)>,
    /// PDFs.
    pub pdfs: Vec<(Url, Vec<u8>)>,
    /// Pages not read.
    pub skipped: Vec<Skipped>,
}

/// Reads up to `max_pages` pages of the site of `start`. `progress` is
/// called after each batch with (pages read, pages skipped); returning
/// `false` stops the crawl.
pub async fn collect<F, Fut>(
    client: &Client,
    start: &Url,
    max_pages: u32,
    mut progress: F,
) -> Collected
where
    F: FnMut(usize, usize) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let site = webpage::site_of(start);
    let started = Instant::now();
    let mut out = Collected::default();
    let mut queue: VecDeque<(Url, LinkKind)> = VecDeque::new();
    let mut seen: HashSet<String> = HashSet::new();
    let push = |u: &Url, queue: &mut VecDeque<(Url, LinkKind)>, seen: &mut HashSet<String>| {
        let (u, kind) = webpage::classify(u, &site);
        if kind != LinkKind::Skip && seen.insert(u.to_string()) {
            queue.push_back((u, kind));
        }
    };
    push(start, &mut queue, &mut seen);

    // robots.txt, then the sitemaps it names (or /sitemap.xml).
    let origin = start.join("/").unwrap_or_else(|_| start.clone());
    let robots = match origin.join("/robots.txt") {
        Ok(u) => fetch_text(client, &u)
            .await
            .map(|t| webpage::Robots::parse(&t))
            .unwrap_or_default(),
        Err(_) => webpage::Robots::default(),
    };
    let mut sitemaps: Vec<String> = robots.sitemaps.clone();
    if sitemaps.is_empty() {
        if let Ok(u) = origin.join("/sitemap.xml") {
            sitemaps.push(u.to_string());
        }
    }
    let mut children = 0usize;
    let mut i = 0usize;
    while i < sitemaps.len() && queue.len() < max_pages as usize * 3 {
        let Ok(u) = Url::parse(&sitemaps[i]) else {
            i += 1;
            continue;
        };
        i += 1;
        if webpage::site_of(&u) != site {
            continue;
        }
        let Some(xml) = fetch_text(client, &u).await else {
            continue;
        };
        let (urls, index) = webpage::parse_sitemap(&xml);
        for found in urls {
            if index {
                if children < MAX_CHILD_SITEMAPS {
                    children += 1;
                    sitemaps.push(found);
                }
            } else if let Ok(page) = Url::parse(&found) {
                push(&page, &mut queue, &mut seen);
            }
        }
    }

    let mut read = 0usize;
    // Final addresses already read (two links can redirect to one page).
    let mut done: HashSet<String> = HashSet::new();
    while read < max_pages as usize && started.elapsed() < MAX_CRAWL_TIME {
        let mut batch = Vec::new();
        while batch.len() < PARALLEL && read + batch.len() < max_pages as usize {
            let Some((u, kind)) = queue.pop_front() else {
                break;
            };
            let path = match u.query() {
                Some(q) => format!("{}?{q}", u.path()),
                None => u.path().to_owned(),
            };
            if !robots.allowed(&path) {
                out.skipped.push(Skipped {
                    url: u.to_string(),
                    reason: "blocked by the site's robots.txt".to_owned(),
                });
                continue;
            }
            batch.push((u, kind));
        }
        if batch.is_empty() {
            break;
        }
        let results = join_all(batch.iter().map(|(u, _)| fetch(client, u, &site))).await;
        for ((asked, _), got) in batch.into_iter().zip(results) {
            match got {
                Fetched::Html { url, body } => {
                    if !done.insert(url.to_string()) {
                        out.skipped.push(Skipped {
                            url: asked.to_string(),
                            reason: format!("leads to {url}, already read"),
                        });
                        continue;
                    }
                    read += 1;
                    let page = webpage::parse_html(&body, &url);
                    for link in &page.links {
                        push(link, &mut queue, &mut seen);
                    }
                    // A redirect target is not queued again.
                    seen.insert(url.to_string());
                    out.pages.push((url, page));
                }
                Fetched::Pdf { url, bytes } => {
                    if !done.insert(url.to_string()) {
                        continue;
                    }
                    read += 1;
                    out.pdfs.push((url, bytes));
                }
                Fetched::Skip(reason) => out.skipped.push(Skipped {
                    url: asked.to_string(),
                    reason,
                }),
            }
        }
        if !progress(read, out.skipped.len()).await {
            break;
        }
    }
    out
}

/// A page ready to store.
#[derive(Debug)]
pub struct Prepared {
    /// Where it came from.
    pub url: Url,
    /// Document name.
    pub filename: String,
    /// MIME type.
    pub content_type: &'static str,
    /// The document.
    pub data: Vec<u8>,
}

/// Cleans what [`collect`] read: drops boilerplate, thin and duplicate
/// pages, and names every document.
pub fn prepare(c: Collected) -> (Vec<Prepared>, Vec<Skipped>) {
    let mut skipped = c.skipped;
    let mut lines: Vec<Vec<String>> = c.pages.iter().map(|(_, p)| p.lines.clone()).collect();
    webpage::drop_boilerplate(&mut lines);
    let mut out = Vec::new();
    let mut texts: HashMap<String, String> = HashMap::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut name_for = |base: String| {
        let mut name = base.clone();
        let mut n = 2;
        while !names.insert(name.clone()) {
            let (stem, ext) = base.rsplit_once('.').unwrap_or((&base, "md"));
            name = format!("{stem}-{n}.{ext}");
            n += 1;
        }
        name
    };
    for ((url, mut page), kept) in c.pages.into_iter().zip(lines) {
        page.lines = kept;
        if page.text_len() < MIN_TEXT_CHARS {
            skipped.push(Skipped {
                url: url.to_string(),
                reason: if page.needs_js {
                    "no text found (the site needs JavaScript to show it)".to_owned()
                } else {
                    "too little text".to_owned()
                },
            });
            continue;
        }
        let hash = sha256_hex(page.lines.join("\n").as_bytes());
        if let Some(first) = texts.get(&hash) {
            skipped.push(Skipped {
                url: url.to_string(),
                reason: format!("same text as {first}"),
            });
            continue;
        }
        texts.insert(hash, url.to_string());
        out.push(Prepared {
            filename: name_for(webpage::file_name(&url, false)),
            content_type: "text/markdown",
            data: page.markdown(&url).into_bytes(),
            url,
        });
    }
    for (url, bytes) in c.pdfs {
        let hash = sha256_hex(&bytes);
        if let Some(first) = texts.get(&hash) {
            skipped.push(Skipped {
                url: url.to_string(),
                reason: format!("same file as {first}"),
            });
            continue;
        }
        texts.insert(hash, url.to_string());
        out.push(Prepared {
            filename: name_for(webpage::file_name(&url, true)),
            content_type: "application/pdf",
            data: bytes,
            url,
        });
    }
    (out, skipped)
}

/// Reverse geocoding for map pins (free; at most one request a second).
const GEOCODE_URL: &str = "https://nominatim.openstreetmap.org/reverse";
/// Most map pins named per import.
const MAX_PINS: usize = 5;

/// The details found on all pages, merged in reading order.
pub fn site_contacts(c: &Collected) -> Contacts {
    let mut all = Contacts::default();
    for (_, page) in &c.pages {
        all.merge(&page.contacts);
    }
    all.maps.truncate(MAX_PINS);
    all
}

/// "Hassan, Karnataka 573201, India" for a pin, from OpenStreetMap.
async fn place_name(client: &Client, lat: f64, lng: f64) -> Option<String> {
    let url = Url::parse_with_params(
        GEOCODE_URL,
        &[
            ("format", "jsonv2"),
            ("lat", &format!("{lat:.6}")),
            ("lon", &format!("{lng:.6}")),
            ("zoom", "14"),
            ("accept-language", "en"),
        ],
    )
    .ok()?;
    let res = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let body = read_capped(res, 64 * 1024).await?;
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    place_from_osm(v.get("address")?)
}

/// The spoken part of an OpenStreetMap address: area, town, state, PIN code, country.
pub fn place_from_osm(a: &serde_json::Value) -> Option<String> {
    let get = |k: &str| {
        a.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let area = ["suburb", "neighbourhood", "quarter"]
        .iter()
        .find_map(|k| get(k));
    let town = [
        "city",
        "town",
        "village",
        "municipality",
        "county",
        "state_district",
    ]
    .iter()
    .find_map(|k| get(k));
    let mut parts: Vec<String> = Vec::new();
    for p in [area, town].into_iter().flatten() {
        if !parts.iter().any(|x| x == p) {
            parts.push(p.to_owned());
        }
    }
    match (get("state"), get("postcode")) {
        (Some(st), Some(pc)) => parts.push(format!("{st} {pc}")),
        (Some(st), None) => parts.push(st.to_owned()),
        (None, Some(pc)) => parts.push(pc.to_owned()),
        (None, None) => {}
    }
    if let Some(c) = get("country") {
        parts.push(c.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The "Contact and location" document, or `None` when the site gave
/// nothing. `places[i]` names `c.maps[i]`.
pub fn contact_document(site: &Url, c: &Contacts, places: &[Option<String>]) -> Option<Prepared> {
    if c.is_empty() {
        return None;
    }
    let host = webpage::site_of(site);
    let mut md = format!(
        "# Contact and location\n\nHow to reach {host} and where it is, from the website's contact links, footer and map.\n\nSource: {site}\n"
    );
    let mut section = |title: &str, items: Vec<String>| {
        if !items.is_empty() {
            md.push_str(&format!("\n## {title}\n\n"));
            for i in items {
                md.push_str(&format!("- {i}\n"));
            }
        }
    };
    section("Phone", c.phones.clone());
    section("WhatsApp", c.whatsapp.clone());
    section("Email", c.emails.clone());
    section("Address", c.addresses.clone());
    section(
        "Location on the map",
        c.maps
            .iter()
            .enumerate()
            .map(|(i, pin)| {
                let name = pin
                    .name
                    .clone()
                    .unwrap_or_else(|| "The business".to_owned());
                match places.get(i).cloned().flatten() {
                    Some(place) => format!("{name} is located in {place} (map: {})", pin.link()),
                    None => format!("{name} is at this map location: {}", pin.link()),
                }
            })
            .collect(),
    );
    section("From the website footer", c.footer.clone());
    let mut url = site.clone();
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(Some("contact"));
    Some(Prepared {
        url,
        filename: "contact-and-location.md".to_owned(),
        content_type: "text/markdown",
        data: md.into_bytes(),
    })
}

/// One crawl to run.
#[derive(Debug, Clone)]
pub struct Job {
    /// `kb_crawls.id`.
    pub id: uuid::Uuid,
    /// Owner.
    pub tenant: TenantId,
    /// Knowledge base the pages go into.
    pub kb: KbId,
    /// Where to start.
    pub start: Url,
    /// Most pages to read.
    pub max_pages: u32,
}

/// Updates the crawl row; `false` when it is gone (the knowledge base was
/// deleted), which stops the crawl.
async fn report(state: &AppState, job: &Job, fields: serde_json::Value) -> bool {
    let r = sqlx::query(
        "UPDATE kb_crawls SET \
           status = COALESCE($2->>'status', status), \
           pages_found = COALESCE(($2->>'pages_found')::int, pages_found), \
           pages_saved = COALESCE(($2->>'pages_saved')::int, pages_saved), \
           pages_skipped = COALESCE(($2->>'pages_skipped')::int, pages_skipped), \
           pages_optimised = COALESCE(($2->>'pages_optimised')::int, pages_optimised), \
           ai_cost_inr = COALESCE(($2->>'ai_cost_inr')::float8, ai_cost_inr), \
           ai_notes = COALESCE($2->'ai_notes', ai_notes), \
           ai_pages = COALESCE($2->'ai_pages', ai_pages), \
           missing = CASE WHEN $2 ? 'missing' THEN $2->'missing' ELSE missing END, \
           skipped = COALESCE($2->'skipped', skipped), \
           error = COALESCE($2->>'error', error), \
           finished_at = CASE WHEN $2->>'status' IN ('done', 'failed') THEN now() ELSE finished_at END, \
           updated_at = now() \
         WHERE id = $1",
    )
    .bind(job.id)
    .bind(fields)
    .execute(&state.db)
    .await;
    match r {
        Ok(r) => r.rows_affected() > 0,
        Err(e) => {
            tracing::warn!(error = %e, crawl = %job.id, "could not update crawl progress");
            true
        }
    }
}

/// Runs a crawl to the end, recording progress on its row.
pub async fn run(state: AppState, job: Job) {
    let allow_private = state.config.crawl_private_ok();
    let client = match client(allow_private) {
        Ok(c) => c,
        Err(e) => {
            report(
                &state,
                &job,
                json!({ "status": "failed", "error": e.to_string() }),
            )
            .await;
            return;
        }
    };
    let collected = collect(&client, &job.start, job.max_pages, |read, skipped| {
        let state = state.clone();
        let job = job.clone();
        async move {
            report(
                &state,
                &job,
                json!({ "pages_found": read, "pages_skipped": skipped }),
            )
            .await
        }
    })
    .await;
    let read = collected.pages.len() + collected.pdfs.len();
    let contacts = site_contacts(&collected);
    let first_site = collected.pages.first().map(|(u, _)| u.clone());
    let (mut prepared, skipped) = prepare(collected);
    if let Some(site) = first_site.clone() {
        // Fake providers mean an offline test: no outside lookups.
        let mut places = Vec::new();
        for pin in &contacts.maps {
            let place = if state.config.provider_mode == common::config::ProviderMode::Fake {
                None
            } else {
                let p = place_name(&client, pin.lat, pin.lng).await;
                // OpenStreetMap asks for at most one request a second.
                tokio::time::sleep(Duration::from_millis(1100)).await;
                p
            };
            places.push(place);
        }
        if let Some(doc) = contact_document(&site, &contacts, &places) {
            prepared.insert(0, doc);
        }
    }
    let kept: Vec<&Skipped> = skipped.iter().take(MAX_SKIPPED_KEPT).collect();
    if !report(
        &state,
        &job,
        json!({ "status": "optimising", "pages_found": read, "pages_skipped": skipped.len(), "skipped": kept }),
    )
    .await
    {
        return;
    }

    // The AI rewrites each page into a clean note, 3 at a time; a rewrite
    // that loses or invents a fact is dropped and the page kept as read.
    let site_name = first_site
        .as_ref()
        .map(webpage::site_of)
        .unwrap_or_default();
    let mut optimised = 0usize;
    let mut ai_cost = 0.0f64;
    let mut ai_notes: Vec<serde_json::Value> = Vec::new();
    let mut ai_pages: Vec<serde_json::Value> = Vec::new();
    // Key details the site does not state (None: not checked).
    let mut missing: Option<Vec<String>> = None;
    let attempted: Vec<bool> = prepared
        .iter()
        .map(|p| p.content_type == "text/markdown" && p.filename != "contact-and-location.md")
        .collect();
    let rewrites: Vec<kb_optimise::Rewrite> = {
        use futures_util::stream::{self, StreamExt};
        // Owned inputs: the task is spawned, so nothing may borrow `prepared`.
        let inputs: Vec<(bool, String)> = prepared
            .iter()
            .map(|p| {
                (
                    p.content_type == "text/markdown" && p.filename != "contact-and-location.md",
                    String::from_utf8_lossy(&p.data).into_owned(),
                )
            })
            .collect();
        let tenant = job.tenant;
        let results = stream::iter(inputs.into_iter().map(|(rewrite, text)| {
            let state = state.clone();
            async move {
                if rewrite {
                    kb_optimise::page(&state, tenant, &text).await
                } else {
                    kb_optimise::Rewrite {
                        text: None,
                        note: None,
                        cost_inr: 0.0,
                    }
                }
            }
        }))
        .buffered(3);
        futures_util::pin_mut!(results);
        let mut all = Vec::new();
        while let Some(r) = results.next().await {
            if r.text.is_some() {
                optimised += 1;
            }
            all.push(r);
            // Also the heartbeat: a long site must not look stopped.
            if !report(&state, &job, json!({ "pages_optimised": optimised })).await {
                return;
            }
        }
        all
    };
    for ((page, r), tried) in prepared.iter_mut().zip(rewrites).zip(attempted) {
        ai_cost += r.cost_inr;
        if tried {
            ai_pages.push(json!({
                "name": page.filename,
                "url": page.url.to_string(),
                "result": if r.text.is_some() { "optimised" } else { "kept" },
                "reason": r.note,
                "cost_inr": r.cost_inr,
            }));
        }
        if let Some(text) = r.text {
            page.data = text.into_bytes();
        } else if let Some(note) = r.note {
            if ai_notes.len() < MAX_SKIPPED_KEPT {
                ai_notes.push(json!({ "url": page.url.to_string(), "reason": note }));
            }
        }
    }
    // One overview of the whole business, from the final notes.
    let notes: Vec<String> = prepared
        .iter()
        .filter(|p| p.content_type == "text/markdown")
        .map(|p| String::from_utf8_lossy(&p.data).into_owned())
        .collect();
    if let Some(site) = &first_site {
        match kb_optimise::overview(&state, job.tenant, &site_name, &notes).await {
            Ok((
                kb_optimise::Overview {
                    text,
                    missing: gaps,
                },
                cost,
            )) => {
                ai_cost += cost;
                missing = gaps;
                ai_pages.insert(
                    0,
                    json!({ "name": "business-overview.md", "url": site.to_string(), "result": "overview", "reason": null, "cost_inr": cost }),
                );
                let mut url = site.clone();
                url.set_path("/");
                url.set_query(None);
                url.set_fragment(Some("overview"));
                prepared.insert(
                    0,
                    Prepared {
                        url,
                        filename: "business-overview.md".to_owned(),
                        content_type: "text/markdown",
                        data: text.into_bytes(),
                    },
                );
            }
            Err((why, cost)) => {
                ai_cost += cost;
                ai_pages.insert(
                    0,
                    json!({ "name": "business-overview.md", "url": site.to_string(), "result": "no_overview", "reason": why, "cost_inr": cost }),
                );
                ai_notes.push(json!({ "url": site.to_string(), "reason": format!("no business overview: {why}") }));
            }
        }
    }
    if !report(
        &state,
        &job,
        json!({ "status": "saving", "pages_optimised": optimised, "ai_cost_inr": ai_cost, "ai_notes": ai_notes, "ai_pages": ai_pages, "missing": missing }),
    )
    .await
    {
        return;
    }

    let mut saved = 0usize;
    let mut failed = 0usize;
    for page in prepared {
        if save(&state, &job, page).await {
            saved += 1;
        } else {
            failed += 1;
        }
        if !report(&state, &job, json!({ "pages_saved": saved })).await {
            return;
        }
    }

    let done = if saved == 0 {
        let hint = if failed > 0 {
            "pages were read but none could be added".to_owned()
        } else if read == 0 {
            "no page could be read; check the address".to_owned()
        } else {
            "no page had enough text to import".to_owned()
        };
        json!({ "status": "failed", "pages_saved": 0, "error": hint })
    } else if failed > 0 {
        json!({ "status": "done", "pages_saved": saved, "error": format!("{failed} page(s) could not be added") })
    } else {
        json!({ "status": "done", "pages_saved": saved })
    };
    report(&state, &job, done).await;
    tracing::info!(crawl = %job.id, kb = %job.kb, read, saved, failed, optimised, ai_cost, "website import finished");
}

/// Stores and embeds one page, then removes its older copy. `false` when
/// it could not be added (the older copy then stays).
async fn save(state: &AppState, job: &Job, page: Prepared) -> bool {
    let url = page.url.to_string();
    let stored = kb_docs::store(
        state,
        job.tenant,
        job.kb,
        NewDocument {
            filename: &page.filename,
            content_type: Some(page.content_type),
            data: page.data.clone(),
            source_url: Some(&url),
        },
    )
    .await;
    let doc = match stored {
        Ok(doc) => doc,
        Err(e) => {
            tracing::warn!(error = %e, %url, "could not store an imported page");
            return false;
        }
    };
    // One at a time: embedding is CPU work shared with live calls.
    if state
        .kb
        .ingest(job.tenant, job.kb, doc, &page.filename, page.data)
        .await
        .is_err()
    {
        return false;
    }
    if let Err(e) = kb_docs::remove_by_source(state, job.kb, &url, Some(doc)).await {
        tracing::warn!(error = %e, %url, "could not remove the older copy of a page");
    }
    true
}

/// Crawls marked running without progress for 5 minutes belong to a
/// server that stopped (a page fetch or embedding takes seconds).
pub async fn fail_interrupted(state: &AppState) {
    if let Err(e) = sqlx::query(
        "UPDATE kb_crawls SET status = 'failed', error = 'the server restarted during the import; start it again', \
           finished_at = now() WHERE status IN ('crawling', 'optimising', 'saving') AND updated_at < now() - interval '5 minutes'",
    )
    .execute(&state.db)
    .await
    {
        tracing::warn!(error = %e, "could not close interrupted website imports");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn urls_a_crawl_refuses() {
        for bad in [
            "ftp://example.com/",
            "http://127.0.0.1/",
            "http://10.0.0.5/admin",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "http://localhost/",
            "file:///etc/passwd",
        ] {
            assert!(check_url(&url(bad), false).is_err(), "{bad}");
        }
        assert!(check_url(&url("https://chefpy.com/"), false).is_ok());
        // Local tests may use loopback.
        assert!(check_url(&url("http://127.0.0.1:8080/"), true).is_ok());
    }

    fn page(lines: &[&str]) -> Page {
        Page {
            title: "T".into(),
            description: String::new(),
            lines: lines.iter().map(|s| (*s).to_owned()).collect(),
            links: vec![],
            needs_js: false,
            contacts: Contacts::default(),
        }
    }

    #[test]
    fn contact_details_become_one_document() {
        // Shaped like chefpy.com/contact.php: the address is only a map pin,
        // phone and email are only in the footer.
        let html = r#"<html><body><main><h1>Contact Us</h1><p>We are here to help, book a chef or ask about catering for your event any day of the week.</p>
            <iframe src="https://www.google.com/maps/embed?pb=!1m18!1m12!1m3!1d3517.8!2d76.1162152!3d13.0161568!2m3!1f0!2f0!3f0!3m2!1i1024!2i768!4f13.1!3m3!1m2!1s0x3ba549723ad914ff%3A0xe17a01ed0027245c!2sFOOD%20CHAIN%20SYSTEM%20%7C%20KHANA%20BANAO!5e1!3m2!1sen!2sin"></iframe>
            <a href="tel:+91 94227 99299">Call</a> <a href="https://wa.me/919422799299?text=Hi">WhatsApp</a></main>
            <footer><p>Book professional chefs.</p><p>Contact +91 9422799299 info@khanabanao.com</p><a href="mailto:info@khanabanao.com?subject=Hi">Mail</a><a href="tel:+919422799299">Call</a></footer>
            <script type="application/ld+json">{"@type":"LocalBusiness","name":"Khanabanao","address":{"streetAddress":"12 BM Road","addressLocality":"Hassan","postalCode":"573201"}}</script>
            </body></html>"#;
        let site = url("https://chefpy.com/contact.php");
        let p = webpage::parse_html(html, &site);
        assert_eq!(p.contacts.phones, ["+919422799299"]);
        assert_eq!(p.contacts.whatsapp, ["+919422799299"]);
        assert_eq!(p.contacts.emails, ["info@khanabanao.com"]);
        assert_eq!(p.contacts.addresses, ["12 BM Road, Hassan, 573201"]);
        let pin = &p.contacts.maps[0];
        assert_eq!(pin.name.as_deref(), Some("FOOD CHAIN SYSTEM | KHANA BANAO"));
        assert!((pin.lat - 13.016_156_8).abs() < 1e-6 && (pin.lng - 76.116_215_2).abs() < 1e-6);
        assert!(p
            .contacts
            .footer
            .iter()
            .any(|l| l.contains("info@khanabanao.com")));
        // The footer is not page text.
        assert!(!p
            .lines
            .iter()
            .any(|l| l.contains("Book professional chefs")));

        let collected = Collected {
            pages: vec![(site.clone(), p.clone()), (url("https://chefpy.com/"), p)],
            ..Collected::default()
        };
        let all = site_contacts(&collected);
        assert_eq!(all.maps.len(), 1, "same pin on two pages is one place");
        let doc = contact_document(
            &site,
            &all,
            &[Some("Hassan, Karnataka 573201, India".into())],
        )
        .unwrap();
        let md = String::from_utf8(doc.data).unwrap();
        assert_eq!(doc.filename, "contact-and-location.md");
        assert_eq!(doc.url.as_str(), "https://chefpy.com/#contact");
        assert!(
            md.contains(
                "FOOD CHAIN SYSTEM | KHANA BANAO is located in Hassan, Karnataka 573201, India"
            ),
            "{md}"
        );
        assert!(md.contains("## Email\n\n- info@khanabanao.com"), "{md}");
        assert!(
            md.contains("https://www.google.com/maps?q=13.016157,76.116215"),
            "{md}"
        );
        assert!(contact_document(&site, &Contacts::default(), &[]).is_none());
    }

    #[test]
    fn map_links_and_osm_addresses() {
        let pin =
            webpage::map_pin("https://www.google.com/maps/place/Chef+Studio/@18.5204,73.8567,15z")
                .unwrap();
        assert_eq!(
            (pin.name.as_deref(), pin.lat, pin.lng),
            (Some("Chef Studio"), 18.5204, 73.8567)
        );
        assert!(webpage::map_pin("https://maps.google.com/?q=18.52,73.85").is_some());
        assert!(webpage::map_pin("https://example.com/maps?q=1,2").is_none());
        let a = json!({ "town": "Hassan", "county": "Hassan taluk", "state": "Karnataka", "postcode": "573201", "country": "India" });
        assert_eq!(
            place_from_osm(&a).as_deref(),
            Some("Hassan, Karnataka 573201, India")
        );
        let b = json!({ "suburb": "Baner", "city": "Pune", "state": "Maharashtra", "country": "India" });
        assert_eq!(
            place_from_osm(&b).as_deref(),
            Some("Baner, Pune, Maharashtra, India")
        );
    }

    #[test]
    fn prepare_skips_thin_and_duplicate_pages() {
        let long = "Our chefs cook fresh food at your home for birthdays, weddings and house parties across Pune and Mumbai, with menus for every budget.";
        let c = Collected {
            pages: vec![
                (
                    url("https://x.com/"),
                    page(&[
                        "## Welcome",
                        long,
                        "More words about the service on offer here.",
                    ]),
                ),
                (
                    url("https://x.com/index.php"),
                    page(&[
                        "## Welcome",
                        long,
                        "More words about the service on offer here.",
                    ]),
                ),
                (url("https://x.com/terms"), page(&["Short."])),
            ],
            pdfs: vec![(url("https://x.com/menu.pdf"), b"%PDF-1.4".to_vec())],
            skipped: vec![],
        };
        let (prepared, skipped) = prepare(c);
        let names: Vec<&str> = prepared.iter().map(|p| p.filename.as_str()).collect();
        assert_eq!(names, ["home.md", "menu.pdf"]);
        assert!(String::from_utf8_lossy(&prepared[0].data).contains("Source: https://x.com/"));
        let reasons: Vec<&str> = skipped.iter().map(|s| s.reason.as_str()).collect();
        assert_eq!(reasons, ["same text as https://x.com/", "too little text"]);
    }
}

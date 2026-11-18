//! Website imports against a small local site: robots.txt, sitemap-less
//! link following, same-site PDFs, skipped pages and the address guard.
//! No internet and no providers.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::{
    http::header,
    response::{IntoResponse, Redirect},
    routing::get,
    Router,
};
use reqwest::Url;
use serde_json::json;
use server::services::crawl::{self, Skipped};
use support::{call, start, ROOT};

const FOOTER: &str = "<footer>© Chefpy 2026</footer><p>Call us on 94227 99299 for bookings</p>";

fn html(title: &str, body: &str) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!("<html><head><title>{title}</title></head><body><nav><a href=\"/\">Home</a> <a href=\"/menus.php\">Menus</a></nav>{body}{FOOTER}</body></html>"),
    )
}

fn home(long: &str) -> impl IntoResponse {
    html(
        "Chefpy",
        &format!(
            "<h1>Book a chef</h1><p>{long}</p>\
             <a href=\"/about?utm_source=x\">About</a> <a href=\"/private/secret\">Secret</a>\
             <a href=\"/brochure.pdf\">Brochure</a> <a href=\"https://instagram.com/chefpy\">Insta</a>\
             <a href=\"/chef/chef-login.php\">Chef login</a> <a href=\"/old\">Old page</a>\
             <a href=\"/thin\">Thin</a> <a href=\"/index.php\">Home again</a> <a href=\"/missing\">Gone</a>"
        ),
    )
}

async fn site() -> Url {
    let long = "Our professional chefs cook fresh food in your own kitchen for birthday parties, weddings, house parties and corporate events, with menus that fit every budget and guest count.";
    let app = Router::new()
        .route("/robots.txt", get(|| async { "User-agent: *\nDisallow: /private/\n" }))
        .route(
            "/",
            get(move || async move { home(long) }),
        )
        .route(
            "/index.php",
            get(move || async move { home(long) }),
        )
        .route(
            "/unused",
            get(move || async move {
                html(
                    "Chefpy",
                    &format!(
                        "<h1>Book a chef</h1><p>{long}</p>\
                         <a href=\"/about?utm_source=x\">About</a> <a href=\"/private/secret\">Secret</a>\
                         <a href=\"/brochure.pdf\">Brochure</a> <a href=\"https://instagram.com/chefpy\">Insta</a>\
                         <a href=\"/chef/chef-login.php\">Chef login</a> <a href=\"/old\">Old page</a>\
                         <a href=\"/thin\">Thin</a> <a href=\"/index.php\">Home again</a> <a href=\"/missing\">Gone</a>"
                    ),
                )
            }),
        )
        .route(
            "/about",
            get(move || async move {
                html("About us", &format!("<h2>About</h2><p>Founded in Pune in 2024. {long}</p>"))
            }),
        )
        .route(
            "/menus.php",
            get(|| async {
                html(
                    "Menus",
                    "<h2>Menus</h2><table><tr><th>Menu</th><th>Price per plate</th></tr><tr><td>North Indian</td><td>₹450</td></tr><tr><td>South Indian</td><td>₹400</td></tr></table><p>All menus include a starter, two main courses, bread, rice and one dessert. Live counters cost extra.</p>",
                )
            }),
        )
        .route("/old", get(|| async { Redirect::permanent("/about") }))
        .route("/thin", get(|| async { html("Thin", "<p>Coming soon.</p>") }))
        .route(
            "/brochure.pdf",
            get(|| async { ([(header::CONTENT_TYPE, "application/pdf")], b"%PDF-1.4 fake".to_vec()) }),
        )
        .route("/private/secret", get(|| async { html("Secret", "<p>never read</p>") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Url::parse(&format!("http://{addr}/")).unwrap()
}

fn reason<'a>(skipped: &'a [Skipped], path: &str) -> Option<&'a str> {
    skipped
        .iter()
        .find(|s| Url::parse(&s.url).unwrap().path() == path)
        .map(|s| s.reason.as_str())
}

#[tokio::test]
async fn crawls_a_site_into_documents() {
    let start = site().await;
    let client = crawl::client(true).unwrap();
    let mut batches = 0;
    let collected = crawl::collect(&client, &start, 20, |_, _| {
        batches += 1;
        async { true }
    })
    .await;
    assert!(batches >= 2);
    let read: Vec<String> = collected
        .pages
        .iter()
        .map(|(u, _)| u.path().to_owned())
        .collect();
    for path in ["/", "/about", "/menus.php", "/index.php", "/thin"] {
        assert!(read.contains(&path.to_owned()), "{path} not read: {read:?}");
    }
    // The redirect landed on a page already read once: read twice is fine,
    // the duplicate is dropped when preparing.
    assert_eq!(collected.pdfs.len(), 1);
    assert_eq!(
        reason(&collected.skipped, "/private/secret"),
        Some("blocked by the site's robots.txt")
    );
    assert_eq!(reason(&collected.skipped, "/missing"), Some("answered 404"));
    // Never queued: other sites and sign-in pages.
    assert!(collected
        .skipped
        .iter()
        .all(|s| !s.url.contains("instagram") && !s.url.contains("login")));
    assert!(!read.iter().any(|p| p.contains("login")));

    let (prepared, skipped) = crawl::prepare(collected);
    let mut names: Vec<&str> = prepared.iter().map(|p| p.filename.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["about.md", "brochure.pdf", "home.md", "menus.md"],
        "{skipped:?}"
    );
    assert_eq!(reason(&skipped, "/thin"), Some("too little text"));
    assert!(reason(&skipped, "/index.php")
        .unwrap()
        .starts_with("same text as"));
    let doc = |name: &str| {
        let p = prepared.iter().find(|p| p.filename == name).unwrap();
        String::from_utf8(p.data.clone()).unwrap()
    };
    let menus = doc("menus.md");
    assert!(menus.contains("North Indian | ₹450"), "{menus}");
    // The footer and phone strip on every page are gone; the menu bar too.
    assert!(!menus.contains("94227") && !menus.contains("©"), "{menus}");
    // The tracking parameter was dropped from the About link.
    assert!(doc("about.md").contains(&format!("Source: {start}about\n")));
    // /old redirects to /about, which is read once.
    assert!(
        reason(&skipped, "/old").unwrap().ends_with("already read")
            || !read.contains(&"/old".to_owned())
    );
}

#[tokio::test]
async fn private_addresses_are_refused() {
    let start = site().await;
    // Without the local-test switch, a name that resolves to loopback is refused…
    let local = Url::parse(&format!("http://localhost:{}/", start.port().unwrap())).unwrap();
    let c = crawl::collect(&crawl::client(false).unwrap(), &local, 5, |_, _| async {
        true
    })
    .await;
    assert!(c.pages.is_empty());
    assert_eq!(
        c.skipped.first().map(|s| s.reason.as_str()),
        Some("could not connect")
    );
    // …and so is an IP address, before any connection.
    assert!(crawl::check_url(&start, false).is_err());
}

#[tokio::test]
async fn crawl_requests_are_checked() {
    let h = start().await;
    let (_, kb) = call(
        &h.app,
        "POST",
        "/v1/knowledge-bases",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Site" })),
    )
    .await;
    let path = format!("/v1/knowledge-bases/{}/crawl", kb["id"].as_str().unwrap());
    for (body, status, needle) in [
        (json!({ "url": "ftp://example.com" }), 400, "http and https"),
        (
            json!({ "url": "http://169.254.169.254/latest" }),
            400,
            "public website",
        ),
        (
            json!({ "url": "http://localhost:8080" }),
            400,
            "public website",
        ),
        (
            json!({ "url": "chefpy.com", "max_pages": 500 }),
            400,
            "max_pages",
        ),
        // Valid, but this test server has no embedding model.
        (json!({ "url": "chefpy.com" }), 501, "embedding model"),
    ] {
        let (st, resp) = call(&h.app, "POST", &path, Some(ROOT), &[], Some(body.clone())).await;
        assert_eq!(st.as_u16(), status, "{body} → {resp}");
        assert!(
            resp["error"]["message"].as_str().unwrap().contains(needle),
            "{body} → {resp}"
        );
    }
    let (st, list) = call(
        &h.app,
        "GET",
        &path.replace("/crawl", "/crawls"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(list["crawls"], json!([]));
}

#[tokio::test]
async fn missing_details_and_optimising_one_document() {
    let h = start().await;
    let (_, kb) = call(
        &h.app,
        "POST",
        "/v1/knowledge-bases",
        Some(ROOT),
        &[],
        Some(json!({ "name": "Notes" })),
    )
    .await;
    let kb_id = kb["id"].as_str().unwrap().to_owned();
    let details = format!("/v1/knowledge-bases/{kb_id}/details");

    // No website import yet: the checklist, nothing found missing.
    let (st, body) = call(&h.app, "GET", &details, Some(ROOT), &[], None).await;
    assert_eq!(st, 200, "{body}");
    assert!(body["checklist"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "Working hours"));
    assert!(body["missing"].is_null());

    for (bad, needle) in [
        (json!({ "details": { "Working hours": 9 } }), "must be text"),
        (json!({ "details": { "": "x" } }), "1-60 characters"),
        (json!({ "detail": {} }), "invalid JSON"),
    ] {
        let (st, body) = call(&h.app, "PUT", &details, Some(ROOT), &[], Some(bad)).await;
        assert_eq!(st, 400, "{body}");
        assert!(
            body["error"]["message"].as_str().unwrap().contains(needle),
            "{body}"
        );
    }
    // Only blank answers: saved as empty, nothing to add to the knowledge base.
    let (st, body) = call(
        &h.app,
        "PUT",
        &details,
        Some(ROOT),
        &[],
        Some(json!({ "details": { "Working hours": "  " } })),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["details"], json!({}));

    // A finished import that found gaps: the latest one is reported.
    sqlx::query(
        "INSERT INTO kb_crawls (id, tenant_id, kb_id, url, max_pages, status, missing) \
         VALUES ($1, $2, $3, 'https://example.com/', 10, 'done', '[\"Working hours\", \"Prices\"]')",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(common::ids::DEFAULT_TENANT.0)
    .bind(uuid::Uuid::parse_str(&kb_id).unwrap())
    .execute(&h.pool)
    .await
    .unwrap();
    let (_, body) = call(&h.app, "GET", &details, Some(ROOT), &[], None).await;
    assert_eq!(body["missing"], json!(["Working hours", "Prices"]));

    // Optimising a document: the fake AI's answer is not a note, so the
    // document stays as it is; the attempt shows in the cost breakdown.
    let doc = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO kb_documents (id, tenant_id, kb_id, filename, status) VALUES ($1, $2, $3, 'menu.txt', 'ready')",
    )
    .bind(doc)
    .bind(common::ids::DEFAULT_TENANT.0)
    .bind(uuid::Uuid::parse_str(&kb_id).unwrap())
    .execute(&h.pool)
    .await
    .unwrap();
    let zero = format!("[{}]", vec!["0"; 1024].join(","));
    sqlx::query(
        "INSERT INTO kb_chunks (id, tenant_id, kb_id, document_id, seq, content, token_count, embedding) \
         VALUES ($1, $2, $3, $4, 0, 'Veg thali Rs 450 per plate. Call 94227 99299.', 12, $5::vector)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(common::ids::DEFAULT_TENANT.0)
    .bind(uuid::Uuid::parse_str(&kb_id).unwrap())
    .bind(doc)
    .bind(zero)
    .execute(&h.pool)
    .await
    .unwrap();
    let optimise = format!("/v1/knowledge-bases/{kb_id}/documents/{doc}/optimise");
    let (st, body) = call(&h.app, "POST", &optimise, Some(ROOT), &[], None).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["optimised"], false);
    assert!(
        body["reason"].as_str().is_some_and(|r| !r.is_empty()),
        "{body}"
    );
    let (st, body) = call(
        &h.app,
        "POST",
        &format!(
            "/v1/knowledge-bases/{kb_id}/documents/{}/optimise",
            uuid::Uuid::now_v7()
        ),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(st, 404, "{body}");
    let (_, crawls) = call(
        &h.app,
        "GET",
        &format!("/v1/knowledge-bases/{kb_id}/crawls"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    let runs = crawls["document_runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{crawls}");
    assert_eq!(runs[0]["name"], "menu.txt");
    assert_eq!(runs[0]["result"], "kept");
}

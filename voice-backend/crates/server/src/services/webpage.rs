//! Turning web pages into knowledge base text, for website imports
//! (`services::crawl`): readable Markdown from HTML, which links to follow,
//! robots.txt rules and which addresses a crawl may reach. No I/O here.

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::LazyLock,
};

use reqwest::Url;
use scraper::{node::Node, ElementRef, Html, Selector};

/// Elements whose text is never page content.
const SKIPPED_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "nav", "header", "footer", "aside", "form", "iframe",
    "template", "button", "select", "input", "textarea", "canvas", "video", "audio", "object",
    "dialog", "head", "map",
];

/// Elements that start a new line of text.
const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "main",
    "li",
    "ul",
    "ol",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "tr",
    "table",
    "blockquote",
    "dd",
    "dt",
    "dl",
    "figcaption",
    "figure",
    "address",
    "pre",
    "hr",
    "br",
    "tbody",
    "thead",
    "body",
    "details",
    "summary",
];

/// File types never fetched.
const SKIPPED_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "svg", "ico", "bmp", "avif", "css", "js", "mjs", "json",
    "xml", "woff", "woff2", "ttf", "otf", "eot", "mp4", "webm", "mov", "avi", "mp3", "wav", "ogg",
    "m4a", "zip", "rar", "7z", "gz", "tar", "exe", "dmg", "apk", "doc", "docx", "xls", "xlsx",
    "ppt", "pptx", "csv", "rss", "atom",
];

/// Path words of pages that are never knowledge (sign-in, carts, admin).
const SKIPPED_PATH_WORDS: &[&str] = &[
    "login",
    "signin",
    "sign-in",
    "signup",
    "sign-up",
    "register",
    "logout",
    "cart",
    "checkout",
    "wp-admin",
    "wp-login",
    "my-account",
    "account",
    "password",
    "admin",
];

/// Query parameters dropped from links (tracking).
const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "msclkid", "mc_cid", "mc_eid", "ref", "igshid",
];

/// A page as readable text.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// `<title>`, or the first heading.
    pub title: String,
    /// `<meta name="description">`.
    pub description: String,
    /// Content lines in order: headings as `## …`, list items as `- …`.
    pub lines: Vec<String>,
    /// Links found on the page, absolute, before any filtering.
    pub links: Vec<Url>,
    /// The page has scripts but almost no text: it probably needs
    /// JavaScript to show its content.
    pub needs_js: bool,
}

impl Page {
    /// Characters of content text.
    pub fn text_len(&self) -> usize {
        self.lines.iter().map(|l| l.chars().count()).sum()
    }

    /// The document stored in the knowledge base.
    pub fn markdown(&self, url: &Url) -> String {
        let mut out = String::new();
        if !self.title.is_empty() {
            out.push_str(&format!("# {}\n\n", self.title));
        }
        if !self.description.is_empty() {
            out.push_str(&format!("{}\n\n", self.description));
        }
        out.push_str(&format!("Source: {url}\n\n"));
        let mut prev_item = false;
        for line in &self.lines {
            let item = line.starts_with("- ");
            if !out.ends_with("\n\n") && !(item && prev_item) {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
            prev_item = item;
        }
        out.trim_end().to_owned() + "\n"
    }
}

fn sel(s: &str) -> Option<Selector> {
    Selector::parse(s).ok()
}

static TITLE: LazyLock<Option<Selector>> = LazyLock::new(|| sel("title"));
static DESCRIPTION: LazyLock<Option<Selector>> =
    LazyLock::new(|| sel(r#"meta[name="description"], meta[property="og:description"]"#));
static MAIN: LazyLock<Option<Selector>> = LazyLock::new(|| sel(r#"main, [role="main"], article"#));
static BODY: LazyLock<Option<Selector>> = LazyLock::new(|| sel("body"));
static LINKS: LazyLock<Option<Selector>> = LazyLock::new(|| sel("a[href]"));
static SCRIPTS: LazyLock<Option<Selector>> = LazyLock::new(|| sel("script"));
static BASE: LazyLock<Option<Selector>> = LazyLock::new(|| sel("base[href]"));

/// Collapses whitespace runs into single spaces.
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reads an HTML page fetched from `url`.
pub fn parse_html(html: &str, url: &Url) -> Page {
    let doc = Html::parse_document(html);
    let first = |s: &LazyLock<Option<Selector>>| s.as_ref().and_then(|s| doc.select(s).next());
    let base = first(&BASE)
        .and_then(|b| b.value().attr("href"))
        .and_then(|h| url.join(h).ok())
        .unwrap_or_else(|| url.clone());

    let mut title = first(&TITLE)
        .map(|t| squash(&t.text().collect::<String>()))
        .unwrap_or_default();
    let description = first(&DESCRIPTION)
        .and_then(|m| m.value().attr("content"))
        .map(squash)
        .unwrap_or_default();

    let links = LINKS
        .as_ref()
        .map(|s| {
            doc.select(s)
                .filter_map(|a| a.value().attr("href"))
                .filter_map(|h| base.join(h.trim()).ok())
                .collect()
        })
        .unwrap_or_default();

    // The main content when the page marks it, else the whole body. A
    // `main` that holds little of the page (a hero banner) is not trusted.
    let body = first(&BODY);
    let body_lines = body.map(|b| block_lines(b)).unwrap_or_default();
    let body_len: usize = body_lines.iter().map(|l| l.len()).sum();
    let mut lines = body_lines;
    if let Some(main) = first(&MAIN) {
        let main_lines = block_lines(main);
        let main_len: usize = main_lines.iter().map(|l| l.len()).sum();
        if main_len * 2 >= body_len && main_len > 0 {
            lines = main_lines;
        }
    }
    if title.is_empty() {
        title = lines
            .iter()
            .find(|l| l.starts_with('#'))
            .map(|l| l.trim_start_matches('#').trim().to_owned())
            .unwrap_or_default();
    }
    let scripts = SCRIPTS.as_ref().map_or(0, |s| doc.select(s).count());
    let text: usize = lines.iter().map(|l| l.chars().count()).sum();
    Page {
        title,
        description,
        lines,
        links,
        needs_js: scripts > 0 && text < 50,
    }
}

/// Text lines of an element, in reading order.
fn block_lines(root: ElementRef<'_>) -> Vec<String> {
    let mut b = Lines::default();
    walk(root, &mut b);
    b.flush();
    // Repeated identical neighbours (sliders, duplicated mobile menus).
    b.lines.dedup();
    b.lines
}

#[derive(Default)]
struct Lines {
    lines: Vec<String>,
    cur: String,
    prefix: &'static str,
}

impl Lines {
    fn text(&mut self, t: &str) {
        let t = squash(t);
        if t.is_empty() {
            return;
        }
        if !self.cur.is_empty() && !self.cur.ends_with(' ') {
            self.cur.push(' ');
        }
        self.cur.push_str(&t);
    }

    fn flush(&mut self) {
        let line = self.cur.trim().trim_end_matches('|').trim().to_owned();
        if !line.is_empty() && line.chars().any(char::is_alphanumeric) {
            self.lines.push(format!("{}{line}", self.prefix));
        }
        self.cur.clear();
        self.prefix = "";
    }
}

fn hidden(el: &scraper::node::Element) -> bool {
    if el.attr("hidden").is_some() || el.attr("aria-hidden") == Some("true") {
        return true;
    }
    let style = el
        .attr("style")
        .unwrap_or("")
        .replace(' ', "")
        .to_ascii_lowercase();
    if style.contains("display:none") || style.contains("visibility:hidden") {
        return true;
    }
    // Cookie banners and pop-ups.
    let marks = format!(
        "{} {}",
        el.attr("id").unwrap_or(""),
        el.attr("class").unwrap_or("")
    )
    .to_ascii_lowercase();
    marks.contains("cookie")
        || marks.contains("gdpr")
        || marks.contains("popup")
        || marks.contains("modal")
}

fn walk(el: ElementRef<'_>, b: &mut Lines) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => b.text(t),
            Node::Element(e) => {
                let tag = e.name();
                if SKIPPED_TAGS.contains(&tag) || hidden(e) {
                    continue;
                }
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                if tag == "td" || tag == "th" {
                    walk(child_el, b);
                    b.cur.push_str(" | ");
                    continue;
                }
                if tag == "img" {
                    continue;
                }
                let block = BLOCK_TAGS.contains(&tag);
                if block {
                    b.flush();
                    b.prefix = match tag {
                        "h1" | "h2" => "## ",
                        "h3" | "h4" | "h5" | "h6" => "### ",
                        "li" | "dt" => "- ",
                        _ => "",
                    };
                }
                walk(child_el, b);
                if block {
                    b.flush();
                }
            }
            _ => {}
        }
    }
}

/// Removes lines found on at least half of the pages (menus, footers,
/// contact strips), once there are enough pages to tell. Headings and
/// long lines are kept.
pub fn drop_boilerplate(pages: &mut [Vec<String>]) {
    if pages.len() < 4 {
        return;
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for page in pages.iter() {
        let unique: HashSet<String> = page.iter().map(|l| l.to_lowercase()).collect();
        for l in unique {
            *counts.entry(l).or_default() += 1;
        }
    }
    let threshold = (pages.len() / 2).max(3);
    for page in pages.iter_mut() {
        page.retain(|l| {
            l.starts_with('#')
                || l.chars().count() > 300
                || counts.get(&l.to_lowercase()).copied().unwrap_or(0) < threshold
        });
    }
}

/// `www.example.com` and `example.com` are one site.
pub fn site_of(url: &Url) -> String {
    url.host_str()
        .unwrap_or("")
        .to_ascii_lowercase()
        .trim_start_matches("www.")
        .to_owned()
}

/// What kind of link `url` is for a crawl of `site`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// A page to read.
    Page,
    /// A PDF on the site (brochures, menus, price lists).
    Pdf,
    /// Not followed.
    Skip,
}

/// Normalizes a link (no fragment, no tracking parameters) and says
/// whether a crawl of `site` follows it.
pub fn classify(url: &Url, site: &str) -> (Url, LinkKind) {
    let mut u = url.clone();
    u.set_fragment(None);
    if !matches!(u.scheme(), "http" | "https") || site_of(&u) != site {
        return (u, LinkKind::Skip);
    }
    let kept: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !k.starts_with("utm_") && !TRACKING_PARAMS.contains(&k.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(kept);
    }
    let path = u.path().to_ascii_lowercase();
    let words: Vec<&str> = path
        .split(['/', '.', '_', '?'])
        .flat_map(|seg| std::iter::once(seg).chain(seg.split('-')))
        .collect();
    if SKIPPED_PATH_WORDS.iter().any(|w| {
        words.contains(w) || path.contains(&format!("{w}.")) || path.contains(&format!("-{w}"))
    }) {
        return (u, LinkKind::Skip);
    }
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|f| f.rsplit_once('.'))
        .map(|(_, e)| e);
    match ext {
        Some("pdf") => (u, LinkKind::Pdf),
        Some(e) if SKIPPED_EXTENSIONS.contains(&e) => (u, LinkKind::Skip),
        _ => (u, LinkKind::Page),
    }
}

/// A stable document name for a page: its path as a slug.
pub fn file_name(url: &Url, pdf: bool) -> String {
    let path = url.path().trim_matches('/');
    let stem = path
        .trim_end_matches(".pdf")
        .trim_end_matches(".php")
        .trim_end_matches(".html")
        .trim_end_matches(".htm")
        .trim_end_matches(".aspx");
    let mut slug: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let mut slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() || slug == "index" {
        slug = "home".to_owned();
    }
    if let Some(q) = url.query() {
        let q: String = q
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(40)
            .collect();
        slug = format!("{slug}-{q}");
    }
    slug.truncate(120);
    format!("{slug}.{}", if pdf { "pdf" } else { "md" })
}

/// robots.txt rules for every crawler (`User-agent: *`).
#[derive(Debug, Clone, Default)]
pub struct Robots {
    allow: Vec<String>,
    disallow: Vec<String>,
    /// Sitemap URLs listed in the file.
    pub sitemaps: Vec<String>,
}

impl Robots {
    /// Parses a robots.txt file.
    pub fn parse(text: &str) -> Self {
        let mut r = Robots::default();
        let mut in_star = false;
        let mut last_was_agent = false;
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "user-agent" => {
                    // Consecutive agent lines form one group.
                    if !last_was_agent {
                        in_star = false;
                    }
                    in_star |= value == "*";
                    last_was_agent = true;
                    continue;
                }
                "sitemap" => r.sitemaps.push(value.to_owned()),
                "allow" if in_star && !value.is_empty() => r.allow.push(value.to_owned()),
                "disallow" if in_star && !value.is_empty() => r.disallow.push(value.to_owned()),
                _ => {}
            }
            last_was_agent = false;
        }
        r
    }

    /// Whether `path` (with its query) may be fetched: the longest
    /// matching rule wins, Allow on a tie.
    pub fn allowed(&self, path: &str) -> bool {
        let best = |rules: &[String]| {
            rules
                .iter()
                .filter(|p| pattern_matches(p, path))
                .map(String::len)
                .max()
        };
        match (best(&self.allow), best(&self.disallow)) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(d)) => a >= d,
        }
    }
}

/// robots.txt pattern match: a prefix, with `*` for any run and a final `$`.
fn pattern_matches(pattern: &str, path: &str) -> bool {
    let (pattern, anchored) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            if !path.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if let Some(found) = path[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    !anchored || pos == path.len() || parts.last().is_some_and(|p| p.is_empty())
}

static LOC: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<loc>\s*(.*?)\s*</loc>").ok());

/// URLs in a sitemap, and whether it is an index of other sitemaps.
pub fn parse_sitemap(xml: &str) -> (Vec<String>, bool) {
    let index = xml.contains("<sitemapindex");
    let urls = LOC
        .as_ref()
        .map(|re| {
            re.captures_iter(xml)
                .map(|c| c[1].replace("&amp;", "&"))
                .collect()
        })
        .unwrap_or_default();
    (urls, index)
}

/// Whether a crawl may connect to `ip`: public unicast addresses only (no
/// private networks, loopback, link-local, cloud metadata, CGNAT,
/// multicast or reserved ranges).
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_v4(v4);
            }
            public_v6(v6)
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64/10
        || (a == 192 && b == 0 && c == 0) // 192.0.0/24
        || (a == 198 && (b == 18 || b == 19)) // benchmarking
        || a >= 240)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg[0] & 0xfe00) == 0xfc00 // unique local
        || (seg[0] & 0xffc0) == 0xfe80 // link-local
        || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
        || (seg[0] == 0x0064 && seg[1] == 0xff9b)) // NAT64 to anything
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    const PAGE: &str = r#"<!doctype html><html><head>
      <title> Chef for Party | Chefpy </title>
      <meta name="description" content="Book a professional chef for your party.">
      <script>var x = 1;</script><style>.a{}</style></head>
      <body>
        <header><nav><a href="/">Home</a><a href="menus.php">Menus</a></nav></header>
        <div class="cookie-banner">We use cookies</div>
        <h1>Chef for <b>Party</b></h1>
        <p>Our   chefs cook   at your home.<br>Prices start at ₹2,999.</p>
        <ul><li>Birthday parties</li><li>House parties</li></ul>
        <table><tr><th>Guests</th><th>Price</th></tr><tr><td>1–10</td><td>₹2,999</td></tr></table>
        <div style="display: none">Hidden text</div>
        <a href="booking.php?utm_source=x#top">Book now</a>
        <footer>© Chefpy 2026 · Call 94227</footer>
      </body></html>"#;

    #[test]
    fn html_becomes_readable_markdown() {
        let base = url("https://www.chefpy.com/chef-for-party.php");
        let p = parse_html(PAGE, &base);
        assert_eq!(p.title, "Chef for Party | Chefpy");
        assert_eq!(p.description, "Book a professional chef for your party.");
        assert_eq!(
            p.lines,
            [
                "## Chef for Party",
                "Our chefs cook at your home.",
                "Prices start at ₹2,999.",
                "- Birthday parties",
                "- House parties",
                "Guests | Price",
                "1–10 | ₹2,999",
                "Book now",
            ]
        );
        assert!(!p.needs_js);
        let md = p.markdown(&base);
        assert!(md.starts_with("# Chef for Party | Chefpy\n\nBook a professional chef"));
        assert!(md.contains("Source: https://www.chefpy.com/chef-for-party.php"));
        assert!(md.contains("- Birthday parties\n- House parties"));
        assert!(!md.contains("cookies") && !md.contains("Hidden") && !md.contains("var x"));
        let links: Vec<String> = p.links.iter().map(Url::to_string).collect();
        assert!(links.contains(&"https://www.chefpy.com/menus.php".to_owned()));
    }

    #[test]
    fn a_script_only_page_needs_javascript() {
        let p = parse_html(
            r#"<html><body><div id="root"></div><script src="/app.js"></script></body></html>"#,
            &url("https://spa.example.com/"),
        );
        assert!(p.needs_js);
        assert_eq!(p.text_len(), 0);
    }

    #[test]
    fn links_are_cleaned_and_filtered() {
        let site = "chefpy.com";
        let check = |s: &str| classify(&url(s), site);
        let (u, k) = check("https://www.chefpy.com/booking.php?utm_source=fb&city=pune#form");
        assert_eq!(
            (u.as_str(), k),
            (
                "https://www.chefpy.com/booking.php?city=pune",
                LinkKind::Page
            )
        );
        assert_eq!(
            check("https://chefpy.com/menus/brochure.PDF").1,
            LinkKind::Pdf
        );
        for skip in [
            "https://chefpy.com/chef/chef-login.php",
            "https://chefpy.com/assets/css/style.css",
            "https://chefpy.com/img/a.webp",
            "https://instagram.com/chefpy",
            "mailto:info@chefpy.com",
            "tel:9422799299",
            "https://chefpy.com/wp-admin/",
            "https://chefpy.com/cart",
        ] {
            assert_eq!(check(skip).1, LinkKind::Skip, "{skip}");
        }
        // Words that only contain a skipped word are fine.
        assert_eq!(
            check("https://chefpy.com/become-a-chef.php").1,
            LinkKind::Page
        );
        assert_eq!(
            check("https://chefpy.com/accountancy-services").1,
            LinkKind::Page
        );
    }

    #[test]
    fn file_names_follow_the_path() {
        assert_eq!(file_name(&url("https://chefpy.com/"), false), "home.md");
        assert_eq!(
            file_name(&url("https://chefpy.com/index.php"), false),
            "home.md"
        );
        assert_eq!(
            file_name(&url("https://chefpy.com/chef-for-party.php"), false),
            "chef-for-party.md"
        );
        assert_eq!(file_name(&url("https://x.com/a/B_c/"), false), "a-b-c.md");
        assert_eq!(file_name(&url("https://x.com/menu.pdf"), true), "menu.pdf");
        assert_eq!(file_name(&url("https://x.com/p?id=4"), false), "p-id-4.md");
    }

    #[test]
    fn boilerplate_lines_are_removed() {
        let mut pages: Vec<Vec<String>> = (0..5)
            .map(|i| {
                vec![
                    "## Heading".to_owned(),
                    format!("Unique text {i}"),
                    "Call us on 94227 99299".to_owned(),
                ]
            })
            .collect();
        pages[4].pop();
        drop_boilerplate(&mut pages);
        assert_eq!(pages[0], ["## Heading", "Unique text 0"]);
        // Too few pages to tell: untouched.
        let mut few = vec![vec!["Footer".to_owned()], vec!["Footer".to_owned()]];
        drop_boilerplate(&mut few);
        assert_eq!(few[0], ["Footer"]);
    }

    #[test]
    fn robots_rules() {
        let r = Robots::parse(
            "User-agent: Googlebot\nDisallow: /\n\nUser-agent: *\nDisallow: /private/\nDisallow: /*.php$\nAllow: /private/menu\nSitemap: https://x.com/sitemap.xml\n",
        );
        assert!(r.allowed("/about"));
        assert!(!r.allowed("/private/x"));
        assert!(r.allowed("/private/menu"));
        assert!(!r.allowed("/booking.php"));
        assert!(r.allowed("/booking.php?x=1"));
        assert_eq!(r.sitemaps, ["https://x.com/sitemap.xml"]);
        assert!(Robots::parse("").allowed("/anything"));
        // Rules for another crawler only do not apply.
        assert!(Robots::parse("User-agent: Bingbot\nDisallow: /\n").allowed("/a"));
    }

    #[test]
    fn sitemaps() {
        let (urls, index) = parse_sitemap(
            "<urlset><url><loc> https://x.com/a?b=1&amp;c=2 </loc></url><url><loc>https://x.com/b</loc></url></urlset>",
        );
        assert_eq!(urls, ["https://x.com/a?b=1&c=2", "https://x.com/b"]);
        assert!(!index);
        assert!(
            parse_sitemap(
                "<sitemapindex><sitemap><loc>https://x.com/s1.xml</loc></sitemap></sitemapindex>"
            )
            .1
        );
    }

    #[test]
    fn only_public_addresses() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
        ] {
            assert!(!public_ip(bad.parse().unwrap()), "{bad}");
        }
        for good in ["8.8.8.8", "103.21.244.1", "2606:4700::1111"] {
            assert!(public_ip(good.parse().unwrap()), "{good}");
        }
    }
}

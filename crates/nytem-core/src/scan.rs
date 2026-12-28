//! A safe security scan of a live website you own or are allowed to test.
//!
//! Nytem acts as a security reviewer, not an attacker. It sends ordinary GET requests to pages
//! the site already serves and reads what comes back: the response headers, the cookies, the
//! HTML, and a few well-known paths that should not be public. From that it reports loopholes a
//! visitor could already see, each with why it matters and how to fix it.
//!
//! It never does the things an attacker does: no injection payloads, no login or path guessing,
//! no fuzzing, no form posting. Every request is a plain GET to the site's own host, so the scan
//! cannot break in or change anything. A check proves only what it can see from outside.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// How much one finding matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Something a visitor can already reach that exposes code, secrets or the whole site.
    High,
    /// A missing protection that makes a known attack easier.
    Medium,
    /// Worth tidying, but not a hole by itself.
    Low,
}

impl Risk {
    pub fn word(&self) -> &'static str {
        match self {
            Risk::High => "high",
            Risk::Medium => "medium",
            Risk::Low => "low",
        }
    }
}

/// One thing the scan saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub risk: Risk,
    /// Where it was seen, such as the page or the path.
    pub at: String,
    /// What it is, in a few words.
    pub what: String,
    /// Why it matters: what someone could do with it.
    pub why: String,
    /// The smallest honest fix.
    pub fix: String,
}

/// One response the scan read.
#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    /// Header names in lower case, with their values. A header can appear more than once.
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The address the response came from, after redirects were followed.
    pub final_url: String,
}

impl Response {
    /// The first value of a header, by its lower-case name.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.headers.iter().any(|(n, _)| n == name)
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Something that can fetch a URL. The real one uses the network; tests use a fake one.
pub trait Fetch {
    /// A GET of `url`, following redirects that stay on the same host. `None` when nothing could
    /// be read (the host did not answer).
    fn get(&self, url: &str) -> Option<Response>;
}

/// The paths a well-run site should not serve. Each is a plain GET; a 200 that looks like the
/// real thing is a finding. The list is short and fixed: the scan does not guess or crawl.
const EXPOSED: &[(&str, &str, &str)] = &[
    (
        "/.git/HEAD",
        "ref:",
        "The site's Git repository is downloadable, so anyone can get the full source and its history.",
    ),
    (
        "/.git/config",
        "[core]",
        "The site's Git repository is downloadable, so anyone can get the full source and its history.",
    ),
    (
        "/.env",
        "=",
        "The environment file is downloadable, and these files usually hold keys, passwords and database details.",
    ),
];

/// Scans the site at `base`. `base` must be an http or https URL. The report is ordered from the
/// highest risk down.
pub fn scan_site(fetch: &dyn Fetch, base: &str) -> Result<Vec<Finding>, String> {
    let origin = Origin::parse(base)?;
    let main = fetch
        .get(&origin.url)
        .ok_or_else(|| format!("{} did not answer.", origin.host))?;
    let seen = Origin::parse(&main.final_url).unwrap_or_else(|_| origin.clone());

    let mut findings = Vec::new();
    transport(&seen, &main, &mut findings);
    headers(&seen, &main, &mut findings);
    cookies(&seen, &main, &mut findings);
    disclosure(&main, &mut findings);
    listing(&seen, &main, &mut findings);
    mixed_content(&seen, &main, &mut findings);
    exposed(fetch, &seen, &mut findings);

    findings.sort_by(|a, b| a.risk.cmp(&b.risk).then(a.what.cmp(&b.what)));
    Ok(findings)
}

/// Counts of findings at each risk level: (high, medium, low).
pub fn counts(findings: &[Finding]) -> (usize, usize, usize) {
    let mut c = (0, 0, 0);
    for finding in findings {
        match finding.risk {
            Risk::High => c.0 += 1,
            Risk::Medium => c.1 += 1,
            Risk::Low => c.2 += 1,
        }
    }
    c
}

/// A full Markdown report of a scan: the site, when it ran, a summary, then every finding grouped
/// by risk with where it is, why it matters and the fix. `when` is the date or time as text, so the
/// report is the caller's to timestamp.
pub fn report(url: &str, when: &str, findings: &[Finding]) -> String {
    let (high, medium, low) = counts(findings);
    let mut out = String::new();
    out.push_str("# Security scan report\n\n");
    out.push_str(&format!("- **Site:** {url}\n"));
    out.push_str(&format!("- **Scanned:** {when}\n"));
    out.push_str(&format!(
        "- **Findings:** {} ({high} high, {medium} medium, {low} low)\n\n",
        findings.len()
    ));
    if has_zap(findings) {
        out.push_str(
            "This report combines two scans. Findings marked (ZAP) come from an OWASP ZAP active \
             scan, which tests the site by sending requests to it. The rest come from Nytem's \
             defensive scan, which only reads what the site already serves. Together they cover \
             more than either alone, but still cannot prove the whole site is safe.\n\n",
        );
    } else {
        out.push_str(
            "This is a defensive scan. Nytem sent only ordinary GET requests to pages the site \
             already serves. It did not send attacks, log in, or try to break in. It reports what \
             a visitor can already see, so it cannot prove the whole site is safe. For deeper, \
             attack-style testing, use a dedicated scanner such as OWASP ZAP.\n\n",
        );
    }

    if findings.is_empty() {
        out.push_str("## No findings\n\nThis scan found no loopholes in what it checks (security headers, cookies, TLS, version disclosure, directory listing, mixed content, and a few exposed paths).\n");
        return out;
    }

    for (risk, heading) in [
        (Risk::High, "High risk"),
        (Risk::Medium, "Medium risk"),
        (Risk::Low, "Low risk"),
    ] {
        let group: Vec<&Finding> = findings.iter().filter(|f| f.risk == risk).collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(&format!("## {heading}\n\n"));
        for finding in group {
            out.push_str(&format!("### {}\n\n", finding.what));
            out.push_str(&format!("- **Where:** {}\n", finding.at));
            out.push_str(&format!("- **Why it matters:** {}\n", finding.why));
            out.push_str(&format!("- **Fix:** {}\n\n", finding.fix));
        }
    }
    out.push_str("---\n\nFix each finding in the site's own code or server settings, then scan again to confirm it is gone.\n");
    out
}

/// Escapes the five characters that matter in HTML text, so a finding cannot break the page.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A full HTML report of a scan, styled to print cleanly to PDF from a browser. Same content as
/// the Markdown report: the site, when it ran, a summary, then every finding grouped by risk.
pub fn report_html(url: &str, when: &str, findings: &[Finding]) -> String {
    let (high, medium, low) = counts(findings);
    let mut body = String::new();
    if findings.is_empty() {
        body.push_str("<section><h2>No findings</h2><p>This scan found no loopholes in what it checks (security headers, cookies, TLS, version disclosure, directory listing, mixed content, and a few exposed paths).</p></section>");
    } else {
        for (risk, heading, class) in [
            (Risk::High, "High risk", "high"),
            (Risk::Medium, "Medium risk", "medium"),
            (Risk::Low, "Low risk", "low"),
        ] {
            let group: Vec<&Finding> = findings.iter().filter(|f| f.risk == risk).collect();
            if group.is_empty() {
                continue;
            }
            body.push_str(&format!("<h2>{heading}</h2>"));
            for finding in group {
                body.push_str(&format!(
                    "<section class=\"finding {class}\">\
                     <h3><span class=\"badge\">{badge}</span> {what}</h3>\
                     <p><strong>Where:</strong> {at}</p>\
                     <p><strong>Why it matters:</strong> {why}</p>\
                     <p><strong>Fix:</strong> {fix}</p></section>",
                    badge = finding.risk.word(),
                    what = escape(&finding.what),
                    at = escape(&finding.at),
                    why = escape(&finding.why),
                    fix = escape(&finding.fix),
                ));
            }
        }
    }
    let note = if has_zap(findings) {
        "This report combines two scans. Findings marked (ZAP) come from an OWASP ZAP active scan, \
         which tests the site by sending requests to it. The rest come from Nytem's defensive scan, \
         which only reads what the site already serves. Together they cover more than either alone, \
         but still cannot prove the whole site is safe."
    } else {
        "This is a defensive scan. Nytem sent only ordinary GET requests to pages the site already \
         serves. It did not send attacks, log in, or try to break in. It reports what a visitor can \
         already see, so it cannot prove the whole site is safe. For deeper, attack-style testing, \
         use a dedicated scanner such as OWASP ZAP."
    };
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Security scan report — {url_attr}</title>\n<style>\n\
         :root {{ color-scheme: light; }}\n\
         body {{ font: 15px/1.6 -apple-system, Segoe UI, Roboto, Helvetica, Arial, sans-serif; \
         color: #1a1a1a; max-width: 50rem; margin: 2rem auto; padding: 0 1.25rem; }}\n\
         h1 {{ font-size: 1.7rem; margin-bottom: 0.25rem; }}\n\
         h2 {{ margin-top: 2rem; border-bottom: 2px solid #eee; padding-bottom: 0.3rem; }}\n\
         .meta {{ color: #444; }}\n\
         .note {{ background: #f6f8fa; border: 1px solid #e3e6ea; border-radius: 8px; \
         padding: 0.75rem 1rem; color: #333; }}\n\
         .finding {{ border: 1px solid #e3e6ea; border-left-width: 5px; border-radius: 8px; \
         padding: 0.6rem 1rem; margin: 0.75rem 0; }}\n\
         .finding h3 {{ margin: 0.3rem 0 0.6rem; font-size: 1.05rem; }}\n\
         .finding p {{ margin: 0.25rem 0; }}\n\
         .finding.high {{ border-left-color: #c0392b; }}\n\
         .finding.medium {{ border-left-color: #e67e22; }}\n\
         .finding.low {{ border-left-color: #7f8c8d; }}\n\
         .badge {{ font-size: 0.7rem; font-weight: 700; text-transform: uppercase; \
         letter-spacing: 0.03em; padding: 0.1rem 0.45rem; border-radius: 999px; color: #fff; \
         vertical-align: middle; }}\n\
         .high .badge {{ background: #c0392b; }}\n\
         .medium .badge {{ background: #e67e22; }}\n\
         .low .badge {{ background: #7f8c8d; }}\n\
         footer {{ margin-top: 2rem; color: #666; font-size: 0.9rem; \
         border-top: 1px solid #eee; padding-top: 0.75rem; }}\n\
         @media print {{ body {{ margin: 0; max-width: none; }} .finding {{ break-inside: avoid; }} }}\n\
         </style>\n</head>\n<body>\n\
         <h1>Security scan report</h1>\n\
         <p class=\"meta\"><strong>Site:</strong> {url_text}<br>\
         <strong>Scanned:</strong> {when}<br>\
         <strong>Findings:</strong> {total} ({high} high, {medium} medium, {low} low)</p>\n\
         <p class=\"note\">{note}</p>\n\
         {body}\n\
         <footer>Fix each finding in the site's own code or server settings, then scan again to \
         confirm it is gone.</footer>\n</body>\n</html>\n",
        url_attr = escape(url),
        url_text = escape(url),
        when = escape(when),
        note = note,
        total = findings.len(),
    )
}

/// Reads an OWASP ZAP JSON report and turns its alerts into findings, so a Nytem scan and a ZAP
/// scan can be shown in one report. ZAP does the active testing Nytem does not; its findings are
/// marked "(ZAP)" so the reader can see which tool found each. ZAP's risk codes map 3->high,
/// 2->medium, and lower (low and informational) to low.
pub fn parse_zap(json: &str) -> Result<Vec<Finding>, String> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("could not read the ZAP report as JSON: {e}"))?;
    let sites = value
        .get("site")
        .and_then(|s| s.as_array())
        .ok_or("this does not look like a ZAP JSON report (it has no \"site\" list).")?;
    let mut out = Vec::new();
    for site in sites {
        let site_name = site.get("@name").and_then(|v| v.as_str()).unwrap_or("");
        let alerts = site.get("alerts").and_then(|a| a.as_array());
        for alert in alerts.into_iter().flatten() {
            let name = alert
                .get("alert")
                .or_else(|| alert.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("Finding");
            let risk = match alert.get("riskcode").and_then(|v| v.as_str()) {
                Some("3") => Risk::High,
                Some("2") => Risk::Medium,
                _ => Risk::Low,
            };
            let at = alert
                .get("instances")
                .and_then(|i| i.as_array())
                .and_then(|a| a.first())
                .and_then(|inst| inst.get("uri"))
                .and_then(|v| v.as_str())
                .filter(|u| !u.is_empty())
                .unwrap_or(site_name)
                .to_string();
            let why = clean_html(alert.get("desc").and_then(|v| v.as_str()).unwrap_or(""));
            let fix = clean_html(alert.get("solution").and_then(|v| v.as_str()).unwrap_or(""));
            out.push(Finding {
                risk,
                at,
                what: format!("(ZAP) {name}"),
                why: if why.is_empty() {
                    "See the ZAP report for details.".to_string()
                } else {
                    why
                },
                fix: if fix.is_empty() {
                    "See the ZAP report for the fix.".to_string()
                } else {
                    fix
                },
            });
        }
    }
    Ok(out)
}

/// Whether any finding came from ZAP, so the report can say the scan was more than passive.
fn has_zap(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.what.starts_with("(ZAP)"))
}

/// Strips HTML tags and squeezes whitespace, then shortens, so ZAP's HTML descriptions read as
/// plain text in the report.
fn clean_html(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() > 300 {
        let cut: String = joined.chars().take(300).collect();
        format!("{cut}...")
    } else {
        joined
    }
}

/// The scheme and host of a URL, and the URL put back together without a path.
#[derive(Debug, Clone)]
struct Origin {
    https: bool,
    host: String,
    /// scheme://host[:port]
    root: String,
    /// The full URL as given, trimmed.
    url: String,
}

impl Origin {
    fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let (scheme, rest) = raw
            .split_once("://")
            .ok_or("The address must start with http:// or https://.")?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            other => {
                return Err(format!(
                    "{other}:// is not a web address. Use http or https."
                ))
            }
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() {
            return Err("The address has no host.".to_string());
        }
        let host = authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .to_ascii_lowercase();
        Ok(Self {
            https,
            host,
            root: format!("{scheme}://{authority}"),
            url: raw.to_string(),
        })
    }
}

fn add(findings: &mut Vec<Finding>, risk: Risk, at: &str, what: &str, why: &str, fix: &str) {
    findings.push(Finding {
        risk,
        at: at.to_string(),
        what: what.to_string(),
        why: why.to_string(),
        fix: fix.to_string(),
    });
}

fn transport(seen: &Origin, main: &Response, findings: &mut Vec<Finding>) {
    if !seen.https {
        add(
            findings,
            Risk::High,
            &seen.url,
            "Served over HTTP, not HTTPS",
            "Anyone on the same network can read or change what visitors send and receive, including passwords.",
            "Serve the site over HTTPS and redirect every HTTP request to it.",
        );
        return;
    }
    if !main.has("strict-transport-security") {
        add(
            findings,
            Risk::Medium,
            &seen.root,
            "No HSTS header",
            "A visitor's first request can be pushed back to HTTP and read on the way.",
            "Send Strict-Transport-Security: max-age=31536000; includeSubDomains.",
        );
    }
}

fn headers(seen: &Origin, main: &Response, findings: &mut Vec<Finding>) {
    let csp = main.header("content-security-policy").unwrap_or("");
    if csp.is_empty() {
        add(
            findings,
            Risk::Medium,
            &seen.root,
            "No Content-Security-Policy",
            "If any script is injected into a page, the browser will run it; a policy is the main defence against that.",
            "Add a Content-Security-Policy header that lists the sources the pages may load.",
        );
    }
    let frame_safe = main.has("x-frame-options") || csp.contains("frame-ancestors");
    if !frame_safe {
        add(
            findings,
            Risk::Medium,
            &seen.root,
            "Nothing stops the site being framed",
            "The page can be loaded invisibly inside another site and clicks tricked out of visitors (clickjacking).",
            "Add X-Frame-Options: DENY, or frame-ancestors in the Content-Security-Policy.",
        );
    }
    if main
        .header("x-content-type-options")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
        != Some("nosniff")
    {
        add(
            findings,
            Risk::Low,
            &seen.root,
            "No X-Content-Type-Options: nosniff",
            "The browser may guess a file's type and run an upload as a script.",
            "Send X-Content-Type-Options: nosniff.",
        );
    }
    if !main.has("referrer-policy") {
        add(
            findings,
            Risk::Low,
            &seen.root,
            "No Referrer-Policy",
            "Full page addresses, which can hold private tokens, are sent to other sites visitors click to.",
            "Send Referrer-Policy: no-referrer or strict-origin-when-cross-origin.",
        );
    }
}

fn cookies(seen: &Origin, main: &Response, findings: &mut Vec<Finding>) {
    for cookie in main.all("set-cookie") {
        let name = cookie.split('=').next().unwrap_or("a cookie").trim();
        let lower = cookie.to_ascii_lowercase();
        let flags = |has: bool, flag: &'static str, risk: Risk, why: &str, fix: &str| {
            (!has).then(|| (flag, risk, why.to_string(), fix.to_string()))
        };
        let checks = [
            flags(
                !seen.https || lower.contains("secure"),
                "Secure",
                Risk::Medium,
                "The cookie is sent over plain HTTP too, where it can be read off the network.",
                "add the Secure flag",
            ),
            flags(
                lower.contains("httponly"),
                "HttpOnly",
                Risk::Medium,
                "Injected JavaScript can read the cookie; for a session cookie that means a stolen login.",
                "add the HttpOnly flag",
            ),
            flags(
                lower.contains("samesite"),
                "SameSite",
                Risk::Low,
                "The cookie rides along on requests from other sites, which helps cross-site request forgery.",
                "add SameSite=Lax or SameSite=Strict",
            ),
        ];
        for (flag, risk, why, fix) in checks.into_iter().flatten() {
            add(
                findings,
                risk,
                &seen.root,
                &format!("Cookie {name} has no {flag} flag"),
                &why,
                &format!("On the Set-Cookie header for {name}, {fix}."),
            );
        }
    }
}

fn disclosure(main: &Response, findings: &mut Vec<Finding>) {
    let version = version_regex();
    for (header, label) in [("server", "Server"), ("x-powered-by", "X-Powered-By")] {
        if let Some(value) = main.header(header) {
            let tells_version = header == "x-powered-by" || version.is_match(value);
            if tells_version && !value.trim().is_empty() {
                add(
                    findings,
                    Risk::Low,
                    &format!("{label}: {value}"),
                    "The server names its software and version",
                    "It tells an attacker exactly which known weaknesses to try.",
                    &format!("Remove or shorten the {label} header so it gives no version."),
                );
            }
        }
    }
}

fn listing(seen: &Origin, main: &Response, findings: &mut Vec<Finding>) {
    let body = &main.body;
    if body.contains("Index of /") && body.to_ascii_lowercase().contains("<title>index of") {
        add(
            findings,
            Risk::Medium,
            &seen.url,
            "Directory listing is on",
            "The server lists every file in the folder, so hidden or forgotten files can be found and downloaded.",
            "Turn off automatic directory listing (for example Options -Indexes on Apache).",
        );
    }
}

fn mixed_content(seen: &Origin, main: &Response, findings: &mut Vec<Finding>) {
    if seen.https && mixed_regex().is_match(&main.body) {
        add(
            findings,
            Risk::Medium,
            &seen.url,
            "HTTPS page loads something over HTTP",
            "The plain-HTTP parts can be read or swapped on the network, which can undo the HTTPS on the whole page.",
            "Load every script, style and image over https.",
        );
    }
}

fn exposed(fetch: &dyn Fetch, seen: &Origin, findings: &mut Vec<Finding>) {
    for (path, looks_like, why) in EXPOSED {
        let url = format!("{}{path}", seen.root);
        let Some(response) = fetch.get(&url) else {
            continue;
        };
        if response.status == 200 && response.body.contains(looks_like) {
            add(
                findings,
                Risk::High,
                &url,
                &format!("{path} is public"),
                why,
                &format!("Stop the web server from serving {path} (deny it, or move it out of the web root)."),
            );
        }
    }
}

fn version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+\.\d+").unwrap())
}

fn mixed_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)(?:src|href)\s*=\s*["']http://|url\(\s*http://"#).unwrap())
}

/// The real fetcher: it uses the network. Refused in local-only mode, because scanning a site
/// means talking to it.
pub struct HttpFetch {
    agent: ureq::Agent,
}

/// At most this many redirects are followed, and only while they stay on the first host.
const MAX_HOPS: usize = 5;
/// Named in the request so the site's own logs show who called. It names no person.
const AGENT: &str = "nytem-scan/0.1 (+https://github.com/dangodaniel80-web/nytem)";

impl HttpFetch {
    pub fn new() -> Result<Self, String> {
        if crate::model::local_only() {
            return Err(
                "Local-only mode is on, so no site is contacted. Turn it off (NYTEM_LOCAL_ONLY=0) to scan a site."
                    .to_string(),
            );
        }
        // Redirects are followed by hand, so the scan can stop at the first host and read the
        // final address. A site on this computer is reached straight, not through a proxy.
        let local = |url: &str| {
            Origin::parse(url).is_ok_and(|o| {
                matches!(o.host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
            })
        };
        let direct = std::env::var("NYTEM_SCAN_URL").as_deref().map(local) == Ok(true);
        let mut builder = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(AGENT)
            .timeout_connect(Some(std::time::Duration::from_secs(20)))
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .tls_config(crate::deps::tls_from_env().map_err(|e| e.to_string())?);
        if direct {
            builder = builder.proxy(None);
        }
        Ok(Self {
            agent: ureq::Agent::new_with_config(builder.build()),
        })
    }

    fn once(&self, url: &str) -> Option<Response> {
        let response = self.agent.get(url).call().ok()?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_ascii_lowercase(),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        let body = response.into_body().read_to_string().unwrap_or_default();
        Some(Response {
            status,
            headers,
            body,
            final_url: url.to_string(),
        })
    }
}

impl Fetch for HttpFetch {
    fn get(&self, url: &str) -> Option<Response> {
        let start = Origin::parse(url).ok()?;
        let mut url = url.to_string();
        for _ in 0..=MAX_HOPS {
            let response = self.once(&url)?;
            let redirect = (300..400).contains(&response.status);
            let Some(next) = response.header("location").filter(|_| redirect) else {
                return Some(response);
            };
            // A redirect off the first host is not followed: the scan stays on the site asked for.
            let next = absolute(&url, next);
            match Origin::parse(&next) {
                Ok(to) if to.host == start.host => url = next,
                _ => return Some(response),
            }
        }
        self.once(&url)
    }
}

/// Turns a redirect's Location into a full URL, whether it is absolute or a path.
fn absolute(from: &str, location: &str) -> String {
    if location.contains("://") {
        return location.to_string();
    }
    match Origin::parse(from) {
        Ok(origin) if location.starts_with('/') => format!("{}{location}", origin.root),
        Ok(origin) => format!("{}/{}", origin.root, location.trim_start_matches('/')),
        Err(_) => location.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A fake site: a map from URL to the response it gives. A missing URL gives a 404.
    struct Fake(HashMap<String, Response>);

    impl Fake {
        fn new() -> Self {
            Fake(HashMap::new())
        }
        fn page(mut self, url: &str, response: Response) -> Self {
            self.0.insert(url.to_string(), response);
            self
        }
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Option<Response> {
            Some(self.0.get(url).cloned().unwrap_or(Response {
                status: 404,
                final_url: url.to_string(),
                ..Default::default()
            }))
        }
    }

    fn page(url: &str, headers: &[(&str, &str)], body: &str) -> Response {
        Response {
            status: 200,
            headers: headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            body: body.to_string(),
            final_url: url.to_string(),
        }
    }

    /// Every header a careful HTTPS site sends, with a safe cookie.
    fn safe_headers() -> Vec<(&'static str, &'static str)> {
        vec![
            ("strict-transport-security", "max-age=31536000"),
            (
                "content-security-policy",
                "default-src 'self'; frame-ancestors 'none'",
            ),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            ("set-cookie", "sid=abc; Secure; HttpOnly; SameSite=Lax"),
        ]
    }

    fn ids(findings: &[Finding]) -> Vec<&str> {
        findings.iter().map(|f| f.what.as_str()).collect()
    }

    #[test]
    fn a_careful_https_site_has_no_findings() {
        let url = "https://good.example";
        let site = Fake::new().page(url, page(url, &safe_headers(), "<html>hi</html>"));
        assert_eq!(scan_site(&site, url).unwrap(), Vec::new());
    }

    #[test]
    fn plain_http_is_the_top_finding_and_stops_the_header_checks() {
        let url = "http://plain.example";
        let site = Fake::new().page(url, page(url, &[], "<html>hi</html>"));
        let found = scan_site(&site, url).unwrap();
        assert_eq!(found[0].risk, Risk::High);
        assert!(found[0].what.contains("HTTP"));
        // The HTTPS-only header checks do not pile on when the whole site is HTTP.
        assert!(!ids(&found).iter().any(|w| w.contains("HSTS")));
    }

    #[test]
    fn missing_headers_are_each_reported_once() {
        let url = "https://bare.example";
        let site = Fake::new().page(url, page(url, &[], "<html>hi</html>"));
        let found = scan_site(&site, url).unwrap();
        let what = ids(&found);
        assert!(what.contains(&"No HSTS header"));
        assert!(what.contains(&"No Content-Security-Policy"));
        assert!(what.iter().any(|w| w.contains("framed")));
        assert!(what.iter().any(|w| w.contains("nosniff")));
        assert!(what.contains(&"No Referrer-Policy"));
    }

    #[test]
    fn weak_cookie_flags_are_named_per_flag() {
        let url = "https://c.example";
        let headers = [("set-cookie", "sid=1")];
        let site = Fake::new().page(url, page(url, &headers, ""));
        let found = scan_site(&site, url).unwrap();
        let what = ids(&found);
        assert!(what
            .iter()
            .any(|w| w.contains("sid") && w.contains("Secure")));
        assert!(what
            .iter()
            .any(|w| w.contains("sid") && w.contains("HttpOnly")));
        assert!(what
            .iter()
            .any(|w| w.contains("sid") && w.contains("SameSite")));
    }

    #[test]
    fn an_exposed_git_repo_is_high_risk() {
        let url = "https://leak.example";
        let site = Fake::new()
            .page(url, page(url, &safe_headers(), "ok"))
            .page(
                "https://leak.example/.git/HEAD",
                page("x", &[], "ref: refs/heads/main\n"),
            );
        let found = scan_site(&site, url).unwrap();
        let git = found.iter().find(|f| f.at.contains("/.git/HEAD")).unwrap();
        assert_eq!(git.risk, Risk::High);
        // A path that only 404s is not reported.
        assert!(!found.iter().any(|f| f.at.contains("/.env")));
    }

    #[test]
    fn version_disclosure_and_mixed_content_are_seen() {
        let url = "https://v.example";
        let mut headers = safe_headers();
        headers.push(("server", "Apache/2.4.49"));
        let body = r#"<img src="http://cdn.example/x.png">"#;
        let site = Fake::new().page(url, page(url, &headers, body));
        let found = scan_site(&site, url).unwrap();
        assert!(found.iter().any(|f| f.at.contains("Apache/2.4.49")));
        assert!(ids(&found).iter().any(|w| w.contains("over HTTP")));
    }

    #[test]
    fn a_redirect_to_https_is_scanned_as_https() {
        // The fetcher followed http -> https, so final_url is https and HTTP is not flagged.
        let asked = "http://up.example";
        let site = Fake::new().page(
            asked,
            page("https://up.example", &safe_headers(), "<html>hi</html>"),
        );
        assert_eq!(scan_site(&site, asked).unwrap(), Vec::new());
    }

    #[test]
    fn a_bad_address_is_refused() {
        let site = Fake::new();
        assert!(scan_site(&site, "ftp://x.example").is_err());
        assert!(scan_site(&site, "not a url").is_err());
    }

    #[test]
    fn the_report_lists_every_finding_under_its_risk() {
        let findings = vec![
            Finding {
                risk: Risk::High,
                at: "https://x.example/.git/HEAD".into(),
                what: "/.git/HEAD is public".into(),
                why: "source leak".into(),
                fix: "deny it".into(),
            },
            Finding {
                risk: Risk::Low,
                at: "https://x.example".into(),
                what: "No Referrer-Policy".into(),
                why: "leaks the URL".into(),
                fix: "send one".into(),
            },
        ];
        let md = report("https://x.example", "2026-12-28", &findings);
        assert!(md.contains("# Security scan report"));
        assert!(md.contains("**Site:** https://x.example"));
        assert!(md.contains("1 high, 0 medium, 1 low"));
        assert!(md.contains("## High risk"));
        assert!(md.contains("### /.git/HEAD is public"));
        assert!(md.contains("## Low risk"));
        // No medium findings, so that heading is left out.
        assert!(!md.contains("## Medium risk"));
    }

    #[test]
    fn a_clean_report_says_so() {
        let md = report("https://good.example", "2026-12-28", &[]);
        assert!(md.contains("## No findings"));
        assert!(md.contains("0 high, 0 medium, 0 low"));
    }

    #[test]
    fn zap_alerts_become_findings_and_are_marked() {
        let json = r#"{
            "site": [{
                "@name": "https://x.example",
                "alerts": [
                    {"alert": "SQL Injection", "riskcode": "3",
                     "desc": "<p>SQL injection may be possible.</p>",
                     "solution": "<p>Use parameterised queries.</p>",
                     "instances": [{"uri": "https://x.example/login"}]},
                    {"name": "X-Content-Type-Options Header Missing", "riskcode": "1",
                     "desc": "<p>The header is not set.</p>", "solution": "<p>Set it.</p>"}
                ]
            }]
        }"#;
        let found = parse_zap(json).unwrap();
        assert_eq!(found.len(), 2);
        let sqli = found
            .iter()
            .find(|f| f.what.contains("SQL Injection"))
            .unwrap();
        assert_eq!(sqli.risk, Risk::High);
        assert!(sqli.what.starts_with("(ZAP)"));
        assert_eq!(sqli.at, "https://x.example/login");
        // HTML is stripped from ZAP's description.
        assert_eq!(sqli.why, "SQL injection may be possible.");
        // A combined report says both scans ran.
        let md = report("https://x.example", "2026-12-28", &found);
        assert!(md.contains("combines two scans"));
    }

    #[test]
    fn a_bad_zap_file_is_refused() {
        assert!(parse_zap("not json").is_err());
        assert!(parse_zap(r#"{"nope": true}"#).is_err());
    }

    #[test]
    fn the_html_report_is_a_page_and_escapes_findings() {
        let findings = vec![Finding {
            risk: Risk::Medium,
            at: "https://x.example".into(),
            what: "Nothing stops the site being framed".into(),
            why: "clickjacking <script>".into(),
            fix: "Add X-Frame-Options & frame-ancestors".into(),
        }];
        let html = report_html("https://x.example", "2026-12-28", &findings);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<title>Security scan report"));
        assert!(
            html.contains("1 high, 0 medium, 1 low") || html.contains("0 high, 1 medium, 0 low")
        );
        // Angle brackets and ampersands in a finding are escaped, not left as live markup.
        assert!(html.contains("clickjacking &lt;script&gt;"));
        assert!(html.contains("X-Frame-Options &amp; frame-ancestors"));
    }
}

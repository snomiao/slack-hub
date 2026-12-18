//! Proxy and certificate variables, read as bun 1.4's fetch reads them
//! (src/dotenv/env_loader.rs and no_proxy.rs in bun): from `process.env`,
//! that is the environment with the dotenv files' values (`Config::env`).
//!
//! - `https_proxy`/`HTTPS_PROXY` for an https URL, `http_proxy`/`HTTP_PROXY`
//!   for an http one, the lowercase name first unless it is empty; else
//!   `all_proxy`/`ALL_PROXY` when it names an http(s) proxy or no scheme at
//!   all. `""` and `''` count as unset. A proxy without a scheme is http.
//! - `no_proxy`, else `NO_PROXY`: `*`, host names (a leading `.` or `*.`
//!   matches subdomains), `host:port`, IP addresses and CIDR ranges,
//!   separated by commas or blanks.
//! - `NODE_TLS_REJECT_UNAUTHORIZED=0` accepts any certificate;
//!   `NODE_EXTRA_CA_CERTS` names a PEM file of more roots. The system's own
//!   roots (`SSL_CERT_FILE`, `SSL_CERT_DIR`, the platform store) are the TLS
//!   verifier's.

use crate::config::Env;
use std::net::IpAddr;

fn emptyish(v: &str) -> bool {
    v.is_empty() || v == "\"\"" || v == "''"
}

/// bun's `get_lower_then_upper`.
fn lower_then_upper<'a>(env: &'a Env, lower: &str, upper: &str) -> Option<&'a str> {
    match env.get(lower) {
        Some(p) if !p.is_empty() => Some(p),
        _ => env.get(upper),
    }
}

fn scheme_proxy(env: &Env, is_http: bool) -> Option<&str> {
    let specific = if is_http { lower_then_upper(env, "http_proxy", "HTTP_PROXY") } else { lower_then_upper(env, "https_proxy", "HTTPS_PROXY") };
    specific.filter(|p| !emptyish(p))
}

fn all_proxy(env: &Env) -> Option<&str> {
    let value = lower_then_upper(env, "all_proxy", "ALL_PROXY").filter(|p| !emptyish(p))?;
    let scheme = value.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    match scheme.as_deref() {
        None | Some("http" | "https") => Some(value),
        Some(_) => None,
    }
}

fn no_proxy_list(env: &Env) -> &str {
    let read = |name: &str| env.get(name).filter(|v| !emptyish(v));
    read("no_proxy").or_else(|| read("NO_PROXY")).unwrap_or("")
}

fn parse_ip(text: &str) -> Option<IpAddr> {
    text.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

fn split_port(entry: &str) -> (&str, Option<&str>) {
    if let Some(inner) = entry.strip_prefix('[') {
        if let Some(close) = inner.find(']') {
            return (&inner[..close], inner[close + 1..].strip_prefix(':'));
        }
        return (entry, None);
    }
    if entry.matches(':').count() == 1 {
        let (h, p) = entry.split_once(':').unwrap_or((entry, ""));
        return (h, Some(p));
    }
    (entry, None)
}

fn digits<T: std::str::FromStr>(text: &str) -> Option<T> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

fn cidr_contains(entry: &str, slash: usize, host: IpAddr) -> bool {
    let net_text = entry[..slash].trim_start_matches('[').trim_end_matches(']');
    let Ok(written) = net_text.parse::<IpAddr>() else { return false };
    let Some(mut bits) = digits::<u8>(&entry[slash + 1..]) else { return false };
    let network = written.to_canonical();
    if written.is_ipv6() && network.is_ipv4() {
        let Some(v4) = bits.checked_sub(96) else { return false };
        bits = v4;
    }
    fn prefix_eq(a: &[u8], b: &[u8], bits: u8) -> bool {
        let bits = bits as usize;
        if bits > a.len() * 8 {
            return false;
        }
        let (whole, rem) = (bits / 8, bits % 8);
        a[..whole] == b[..whole] && (rem == 0 || (a[whole] ^ b[whole]) >> (8 - rem) == 0)
    }
    match (network, host) {
        (IpAddr::V4(n), IpAddr::V4(h)) => prefix_eq(&n.octets(), &h.octets(), bits),
        (IpAddr::V6(n), IpAddr::V6(h)) => prefix_eq(&n.octets(), &h.octets(), bits),
        _ => false,
    }
}

/// bun's `no_proxy::matches`: should `hostname` on `port` go direct?
fn no_proxy_matches(list: &str, hostname: &str, port: u16) -> bool {
    let hostname = hostname.trim_start_matches('[').trim_end_matches(']');
    let hostname = hostname.strip_suffix('.').unwrap_or(hostname);
    if hostname.is_empty() {
        return false;
    }
    let host_ip = parse_ip(hostname);
    let host_lower = hostname.to_ascii_lowercase();
    for entry in list.split([',', ' ', '\t', '\r', '\n']).filter(|e| !e.is_empty()) {
        if entry == "*" {
            return true;
        }
        if let Some(slash) = entry.find('/') {
            if host_ip.is_some_and(|ip| cidr_contains(entry, slash, ip)) {
                return true;
            }
            continue;
        }
        let (entry_host, entry_port) = split_port(entry);
        if let Some(p) = entry_port {
            match digits::<u16>(p) {
                Some(p) if p == port => {}
                _ => continue,
            }
        }
        let entry_host = entry_host.strip_prefix("*.").or_else(|| entry_host.strip_prefix('.')).unwrap_or(entry_host);
        let entry_host = entry_host.strip_suffix('.').unwrap_or(entry_host);
        if entry_host.is_empty() {
            continue;
        }
        if let Some(ip) = host_ip {
            if parse_ip(entry_host) == Some(ip) {
                return true;
            }
            continue;
        }
        let entry_lower = entry_host.to_ascii_lowercase();
        if host_lower == entry_lower || host_lower.ends_with(&format!(".{entry_lower}")) {
            return true;
        }
    }
    false
}

/// The proxy bun's fetch would go through for `url`, if any.
pub fn proxy_for(env: &Env, url: &reqwest::Url) -> Option<String> {
    let is_http = url.scheme() == "http";
    let proxy = scheme_proxy(env, is_http).or_else(|| all_proxy(env))?;
    let host = url.host_str().unwrap_or("");
    let port = url.port_or_known_default().unwrap_or(if is_http { 80 } else { 443 });
    if no_proxy_matches(no_proxy_list(env), host, port) {
        return None;
    }
    Some(if proxy.contains("://") { proxy.to_string() } else { format!("http://{proxy}") })
}

/// A client builder with the proxy and certificate settings of `env`: every
/// HTTP client of this binary starts from it.
pub fn client_builder(env: &Env) -> reqwest::blocking::ClientBuilder {
    let mut b = reqwest::blocking::Client::builder().no_proxy();
    let owned = env.clone();
    if scheme_proxy(env, true).or_else(|| scheme_proxy(env, false)).or_else(|| all_proxy(env)).is_some() {
        b = b.proxy(reqwest::Proxy::custom(move |url| proxy_for(&owned, url).and_then(|p| reqwest::Url::parse(&p).ok())));
    }
    if env.get("NODE_TLS_REJECT_UNAUTHORIZED") == Some("0") {
        b = b.danger_accept_invalid_certs(true);
    }
    if let Some(path) = env.get("NODE_EXTRA_CA_CERTS").filter(|p| !p.is_empty()) {
        // As node and bun, a file that cannot be read adds nothing.
        if let Some(certs) = std::fs::read(path).ok().and_then(|pem| reqwest::Certificate::from_pem_bundle(&pem).ok()) {
            b = b.tls_certs_merge(certs);
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> Env {
        crate::config::Config::for_tests(vars).env
    }

    fn via(vars: &[(&str, &str)], url: &str) -> Option<String> {
        proxy_for(&env(vars), &reqwest::Url::parse(url).unwrap())
    }

    #[test]
    fn picks_the_proxy_as_bun_does() {
        assert_eq!(via(&[], "https://slack.com/api"), None);
        assert_eq!(via(&[("HTTPS_PROXY", "http://p:8080")], "https://slack.com/api").as_deref(), Some("http://p:8080"));
        assert_eq!(via(&[("HTTPS_PROXY", "http://p:8080")], "http://slack.com/api"), None);
        // Windows has one variable for both spellings.
        if !cfg!(windows) {
            assert_eq!(via(&[("https_proxy", "http://low"), ("HTTPS_PROXY", "http://up")], "https://x").as_deref(), Some("http://low"));
            assert_eq!(via(&[("https_proxy", ""), ("HTTPS_PROXY", "http://up")], "https://x").as_deref(), Some("http://up"));
        }
        assert_eq!(via(&[("HTTPS_PROXY", "\"\"")], "https://x"), None);
        assert_eq!(via(&[("ALL_PROXY", "p:3128")], "https://x").as_deref(), Some("http://p:3128"));
        assert_eq!(via(&[("ALL_PROXY", "socks5://p:1080")], "https://x"), None);
        assert_eq!(via(&[("HTTP_PROXY", "http://h")], "http://x").as_deref(), Some("http://h"));
    }

    #[test]
    fn no_proxy_as_bun_reads_it() {
        let l = "localhost, .internal.example,*.corp.example 10.0.0.0/8 slack.com:8443 [::1]";
        assert!(no_proxy_matches(l, "localhost", 443));
        assert!(no_proxy_matches(l, "a.internal.example", 443));
        assert!(no_proxy_matches(l, "internal.example", 443));
        assert!(no_proxy_matches(l, "x.corp.example.", 443));
        assert!(no_proxy_matches(l, "10.1.2.3", 80));
        assert!(!no_proxy_matches(l, "11.1.2.3", 80));
        assert!(no_proxy_matches(l, "slack.com", 8443));
        assert!(!no_proxy_matches(l, "slack.com", 443));
        assert!(no_proxy_matches(l, "[::1]", 80));
        assert!(no_proxy_matches("*", "anything", 1));
        assert!(!no_proxy_matches("", "anything", 1));
        assert!(!no_proxy_matches("example.com", "notexample.com", 443));
        assert_eq!(via(&[("HTTPS_PROXY", "http://p"), ("no_proxy", "slack.com")], "https://slack.com/api"), None);
        assert_eq!(via(&[("HTTPS_PROXY", "http://p"), ("NO_PROXY", "other")], "https://slack.com/api").as_deref(), Some("http://p"));
    }
}

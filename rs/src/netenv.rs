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
//!   verifier's; where there are none, the bundled ones are used.
//!
//! A proxy variable that cannot be read as an http(s) URL stops the request
//! (`proxy_problem`): it never goes direct instead.

use crate::config::Env;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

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

/// How long a connection may be silent before the request is given up on, as
/// bun's fetch does (it ends such a request after five to six minutes).
pub const IDLE: Duration = Duration::from_secs(300);

/// The variable whose value `proxy_for` would use for `url`. On Windows the
/// two spellings are one variable: its usual name.
fn proxy_variable(env: &Env, is_http: bool) -> &'static str {
    let [lower, upper] = match scheme_proxy(env, is_http) {
        None => ["all_proxy", "ALL_PROXY"],
        Some(_) if is_http => ["http_proxy", "HTTP_PROXY"],
        Some(_) => ["https_proxy", "HTTPS_PROXY"],
    };
    if !cfg!(windows) && env.get(lower).is_some_and(|p| !p.is_empty()) { lower } else { upper }
}

/// A proxy as a URL this program can go through (http or https), or none.
fn proxy_url(proxy: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(proxy).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

/// Why no request may go to `url`: its proxy is not one that can be used. A
/// proxy that was asked for is never passed over.
pub fn proxy_problem(env: &Env, url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let proxy = proxy_for(env, &url)?;
    proxy_url(&proxy).is_none().then(|| format!("the proxy in {} is not an http:// or https:// URL that can be read, and nothing was sent", proxy_variable(env, url.scheme() == "http")))
}

/// The certificates of NODE_EXTRA_CA_CERTS. As node and bun, a file that
/// cannot be read adds nothing.
fn extra_roots(env: &Env) -> Vec<CertificateDer<'static>> {
    let Some(path) = env.get("NODE_EXTRA_CA_CERTS").filter(|p| !p.is_empty()) else { return Vec::new() };
    let Ok(pem) = std::fs::read(path) else { return Vec::new() };
    CertificateDer::pem_slice_iter(&pem).collect::<Result<_, _>>().unwrap_or_default()
}

/// Mozilla's roots, as bun carries them: used where the system has no store
/// of its own (a minimal container image).
fn bundled_roots() -> impl Iterator<Item = CertificateDer<'static>> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned()
}

fn any_certificate(env: &Env) -> bool {
    env.get("NODE_TLS_REJECT_UNAUTHORIZED") == Some("0")
}

/// Held by whoever sends a request with `client` or reads its answer: the
/// idle time is a tokio timer, also while a body is read, which reqwest's
/// blocking half does on the caller's thread.
pub fn timers() -> Option<tokio::runtime::EnterGuard<'static>> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let rt = RUNTIME.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_time().build().ok());
    rt.as_ref().map(|r| r.enter())
}

/// An HTTP client with the proxy and certificate settings of `env`, which
/// gives up on a connection silent for `idle` and follows `redirects`: every
/// HTTP client of this binary is made here.
pub fn client(env: &Env, idle: Duration, redirects: usize) -> Result<reqwest::blocking::Client, reqwest::Error> {
    let build = |bundled: bool| {
        // The blocking builder has no read_timeout; the async one it is made
        // from does.
        let mut b = reqwest::Client::builder().no_proxy().read_timeout(idle).redirect(reqwest::redirect::Policy::limited(redirects));
        if scheme_proxy(env, true).or_else(|| scheme_proxy(env, false)).or_else(|| all_proxy(env)).is_some() {
            let owned = env.clone();
            // `proxy_problem` said so before; a redirect that comes here with
            // a proxy that cannot be used must still not go direct.
            let nowhere = reqwest::Url::parse("http://unusable-proxy.invalid").ok();
            b = b.proxy(reqwest::Proxy::custom(move |url| proxy_for(&owned, url).and_then(|p| proxy_url(&p).or_else(|| nowhere.clone()))));
        }
        if any_certificate(env) {
            b = b.danger_accept_invalid_certs(true);
        }
        let to_reqwest = |c: CertificateDer<'static>| reqwest::Certificate::from_der(&c).ok();
        let extra = extra_roots(env).into_iter().filter_map(to_reqwest);
        b = if bundled { b.tls_certs_only(bundled_roots().filter_map(to_reqwest).chain(extra)) } else { b.tls_certs_merge(extra) };
        reqwest::blocking::ClientBuilder::from(b).timeout(None).build()
    };
    build(false).or_else(|_| build(true))
}

/// The same settings for a WebSocket (ws.rs).
pub fn tls_config(env: &Env) -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().ok()?;
    if any_certificate(env) {
        return Some(builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))).with_no_client_auth());
    }
    if let Ok(v) = rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots(env), provider) {
        return Some(builder.dangerous().with_custom_certificate_verifier(Arc::new(v)).with_no_client_auth());
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(bundled_roots().chain(extra_roots(env)));
    Some(builder.with_root_certificates(roots).with_no_client_auth())
}

/// NODE_TLS_REJECT_UNAUTHORIZED=0: any certificate will do, the handshake's
/// signatures are still checked.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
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

    #[test]
    fn a_proxy_that_cannot_be_used_is_named() {
        let problem = |vars: &[(&str, &str)], url: &str| proxy_problem(&env(vars), url);
        assert_eq!(problem(&[("HTTP_PROXY", "http://127.0.0.1:3128")], "http://x"), None);
        assert_eq!(problem(&[("HTTP_PROXY", "http://u:p%23w@127.0.0.1:3128")], "http://x"), None);
        for bad in ["http://u:p#w@127.0.0.1:3128", "not a url", "http://127.0.0.1:99999", "socks5://127.0.0.1:1080"] {
            assert!(problem(&[("HTTP_PROXY", bad)], "http://x").is_some_and(|m| m.contains("HTTP_PROXY") && !m.contains(bad)), "{bad}");
        }
        assert!(problem(&[("https_proxy", "a b")], "https://x").is_some_and(|m| m.contains("https_proxy") || cfg!(windows)));
        assert!(problem(&[("ALL_PROXY", "http://[")], "https://x").is_some_and(|m| m.contains("ALL_PROXY")));
        assert_eq!(problem(&[("HTTP_PROXY", "a b"), ("NO_PROXY", "x")], "http://x"), None);
        assert_eq!(problem(&[("HTTP_PROXY", "a b")], "https://x"), None);
    }

    #[test]
    fn there_are_roots_without_a_system_store() {
        assert!(bundled_roots().count() > 50);
        assert!(tls_config(&env(&[])).is_some());
    }
}

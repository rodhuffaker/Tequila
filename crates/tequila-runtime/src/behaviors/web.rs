//! Small host-side HTTP bridge for guest WinHTTP/WinINet requests.
//!
//! Requests go through a process-wide pooled [`ureq::Agent`] so connections
//! (and their TLS sessions) are kept alive and reused across the many
//! sequential requests RootsMagic issues during a FamilySearch sync, instead
//! of paying a fresh process spawn + TLS handshake per request. The original
//! `curl`-subprocess path is retained and selectable with
//! `TEQUILA_HTTP_CURL=1` as a fallback, since it is the behavior the working
//! auth flow was validated against.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub(super) struct Response {
    pub status: u32,
    pub headers: HashMap<String, String>,
    pub raw_headers: String,
    pub body: Vec<u8>,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

const TILE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
const TILE_CACHE_MAX_ENTRIES: usize = 512;

struct CachedTile {
    response: Response,
    fresh_until: Instant,
    stale_until: Instant,
    revalidate_after: Instant,
    last_used: u64,
    size: usize,
}

#[derive(Default)]
struct TileCache {
    entries: HashMap<String, CachedTile>,
    revalidating: HashSet<String>,
    bytes: usize,
    sequence: u64,
}

struct TileLookup {
    response: Response,
    stale: bool,
    should_revalidate: bool,
}

fn tile_cache() -> &'static Mutex<TileCache> {
    static CACHE: OnceLock<Mutex<TileCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TileCache::default()))
}

fn tile_lifetime(response: &Response) -> Result<(Duration, Duration), &'static str> {
    if response.status != 200 {
        return Err("status");
    }
    if response
        .headers
        .get("vary")
        .is_some_and(|vary| vary.trim() == "*")
    {
        return Err("vary-star");
    }
    let directives = response
        .headers
        .get("cache-control")
        .ok_or("missing-cache-control")?;
    let mut max_age = None;
    let mut stale_while_revalidate = 0;
    for directive in directives.split(',').map(str::trim) {
        if directive.eq_ignore_ascii_case("no-store")
            || directive.eq_ignore_ascii_case("no-cache")
            || directive.eq_ignore_ascii_case("private")
        {
            return Err("cache-control-forbids-cache");
        }
        if let Some((name, value)) = directive.split_once('=') {
            let seconds = value.trim().trim_matches('"').parse::<u64>().ok();
            if name.trim().eq_ignore_ascii_case("max-age") {
                max_age = seconds;
            } else if name.trim().eq_ignore_ascii_case("stale-while-revalidate") {
                stale_while_revalidate = seconds.unwrap_or(0);
            }
        }
    }
    let max_age = max_age.ok_or("missing-max-age")?;
    let age = response
        .headers
        .get("age")
        .and_then(|age| age.parse::<u64>().ok())
        .unwrap_or(0);
    let fresh_for = Duration::from_secs(max_age.saturating_sub(age));
    let stale_for = Duration::from_secs(
        max_age
            .saturating_add(stale_while_revalidate)
            .saturating_sub(age),
    );
    if stale_for.is_zero() {
        return Err("expired");
    }
    Ok((fresh_for, stale_for))
}

fn cached_tile(url: &str) -> Option<TileLookup> {
    let mut cache = tile_cache().lock().ok()?;
    let now = Instant::now();
    if cache
        .entries
        .get(url)
        .is_some_and(|entry| entry.stale_until > now)
    {
        cache.sequence = cache.sequence.wrapping_add(1);
        let sequence = cache.sequence;
        let stale = cache
            .entries
            .get(url)
            .is_some_and(|entry| entry.fresh_until <= now);
        let should_revalidate = stale
            && !cache.revalidating.contains(url)
            && cache
                .entries
                .get(url)
                .is_some_and(|entry| entry.revalidate_after <= now);
        if should_revalidate {
            cache.revalidating.insert(url.to_owned());
        }
        let entry = cache.entries.get_mut(url).expect("tile cache entry exists");
        entry.last_used = sequence;
        if should_revalidate {
            entry.revalidate_after = now + Duration::from_secs(60);
        }
        return Some(TileLookup {
            response: entry.response.clone(),
            stale,
            should_revalidate,
        });
    }
    if let Some(expired) = cache.entries.remove(url) {
        cache.bytes = cache.bytes.saturating_sub(expired.size);
    }
    None
}

fn cache_tile(key: &str, response: &Response) -> Result<(), &'static str> {
    let (fresh_for, stale_for) = tile_lifetime(response)?;
    let size = response.body.len();
    if size == 0 {
        return Err("empty-body");
    }
    if size > TILE_CACHE_MAX_BYTES {
        return Err("oversized");
    }
    let mut cache = tile_cache().lock().map_err(|_| "cache-poisoned")?;
    if let Some(old) = cache.entries.remove(key) {
        cache.bytes = cache.bytes.saturating_sub(old.size);
    }
    while cache.entries.len() >= TILE_CACHE_MAX_ENTRIES
        || cache.bytes.saturating_add(size) > TILE_CACHE_MAX_BYTES
    {
        let Some(oldest) = cache
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(old) = cache.entries.remove(&oldest) {
            cache.bytes = cache.bytes.saturating_sub(old.size);
        }
    }
    cache.sequence = cache.sequence.wrapping_add(1);
    let last_used = cache.sequence;
    let now = Instant::now();
    cache.bytes += size;
    cache.entries.insert(
        key.to_owned(),
        CachedTile {
            response: response.clone(),
            fresh_until: now + fresh_for,
            stale_until: now + stale_for,
            revalidate_after: now,
            last_used,
            size,
        },
    );
    Ok(())
}

fn finish_tile_revalidation(key: &str) {
    if let Ok(mut cache) = tile_cache().lock() {
        cache.revalidating.remove(key);
    }
}

fn merge_not_modified(mut cached: Response, validation: &Response) -> Response {
    for (name, value) in &validation.headers {
        cached.headers.insert(name.clone(), value.clone());
    }
    if !validation.headers.contains_key("age") {
        cached.headers.remove("age");
    }
    cached.status = 200;
    let mut headers: Vec<_> = cached.headers.iter().collect();
    headers.sort_by(|left, right| left.0.cmp(right.0));
    cached.raw_headers = format!(
        "HTTP/1.1 200 OK\r\n{}",
        headers
            .into_iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join("\r\n")
    );
    cached
}

fn revalidate_tile(key: String, url: String, headers: Vec<String>, cached: Response) {
    let mut validation_headers = headers;
    if let Some(etag) = cached.headers.get("etag") {
        validation_headers.push(format!("If-None-Match: {etag}"));
    } else if let Some(last_modified) = cached.headers.get("last-modified") {
        validation_headers.push(format!("If-Modified-Since: {last_modified}"));
    }
    let result = request_inner("GET", &url, &validation_headers, &[]);
    if let Ok(response) = result {
        if response.status == 304 {
            let refreshed = merge_not_modified(cached, &response);
            let _ = cache_tile(&key, &refreshed);
        } else if response.status == 200 {
            let _ = cache_tile(&key, &response);
        }
    }
    finish_tile_revalidation(&key);
}

fn start_tile_revalidation(key: String, url: String, headers: Vec<String>, cached: Response) {
    let error_key = key.clone();
    if std::thread::Builder::new()
        .name("tequila-tile-refresh".into())
        .spawn(move || revalidate_tile(key.clone(), url, headers, cached))
        .is_err()
    {
        finish_tile_revalidation(&error_key);
    }
}

fn tile_cache_key(url: &str, headers: &[String]) -> String {
    let mut key = String::with_capacity(url.len() + headers.iter().map(String::len).sum::<usize>());
    key.push_str(url);
    key.push('\0');
    for header in headers {
        key.push_str(header);
        key.push('\0');
    }
    key
}

fn request_bypasses_cache(headers: &[String]) -> bool {
    headers.iter().any(|header| {
        let Some((name, value)) = header.split_once(':') else {
            return false;
        };
        (name.trim().eq_ignore_ascii_case("cache-control")
            && value.split(',').any(|directive| {
                let directive = directive.trim();
                directive.eq_ignore_ascii_case("no-cache")
                    || directive.eq_ignore_ascii_case("no-store")
            }))
            || name.trim().eq_ignore_ascii_case("pragma")
                && value.trim().eq_ignore_ascii_case("no-cache")
            || name.trim().eq_ignore_ascii_case("authorization")
            || name.trim().eq_ignore_ascii_case("cookie")
    })
}

fn reason(status: u32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Response",
    }
}

pub(super) fn request(
    method: &str,
    url: &str,
    headers: &[String],
    body: &[u8],
) -> Result<Response, String> {
    let traced = std::env::var_os("TEQUILA_HTTP_TRACE").is_some();
    let timed = std::env::var_os("TEQUILA_HTTP_TIMING").is_some();
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(rest))
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let url_key = url.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let started = timed.then(Instant::now);
    if traced {
        eprintln!(
            "HTTP-REQUEST method={method} url={url:?} headers={headers:?} body_len={}",
            body.len()
        );
    }
    let tile_cacheable = method.eq_ignore_ascii_case("GET")
        && host.eq_ignore_ascii_case("tile.openstreetmap.org")
        && url.starts_with("https://")
        && body.is_empty()
        && !request_bypasses_cache(headers);
    let tile_key = tile_cacheable.then(|| tile_cache_key(url, headers));
    let cached = tile_key.as_deref().and_then(cached_tile);
    let cache_hit = cached.is_some();
    let mut cache_state = if !tile_cacheable {
        "bypass"
    } else if cached.as_ref().is_some_and(|entry| entry.stale) {
        "stale-hit"
    } else if cache_hit {
        "hit"
    } else {
        "miss"
    };
    let outcome = match cached {
        Some(entry) => {
            if entry.should_revalidate {
                start_tile_revalidation(
                    tile_key.clone().expect("cache entry has a key"),
                    url.to_owned(),
                    headers.to_vec(),
                    entry.response.clone(),
                );
            }
            Ok(entry.response)
        }
        None => request_inner(method, url, headers, body),
    };
    if let Some(tile_key) = tile_key.as_deref().filter(|_| !cache_hit) {
        if let Ok(response) = &outcome {
            cache_state = cache_tile(tile_key, response)
                .map(|()| "stored")
                .unwrap_or_else(|reason| match reason {
                    "cache-control-forbids-cache" => "cache-control-forbids-cache",
                    "missing-cache-control" => "missing-cache-control",
                    "missing-max-age" => "missing-max-age",
                    "vary-star" => "vary-star",
                    "expired" => "expired",
                    "empty-body" => "empty-body",
                    "oversized" => "oversized",
                    "cache-poisoned" => "cache-poisoned",
                    _ => "uncacheable",
                });
        }
    }
    if let Some(started) = started {
        let result = outcome
            .as_ref()
            .map(|response| response.status.to_string())
            .unwrap_or_else(|_| "error".to_owned());
        let cache_control = outcome
            .as_ref()
            .ok()
            .and_then(|response| response.headers.get("cache-control"))
            .map(String::as_str)
            .unwrap_or("");
        let vary = outcome
            .as_ref()
            .ok()
            .and_then(|response| response.headers.get("vary"))
            .map(String::as_str)
            .unwrap_or("");
        let age = outcome
            .as_ref()
            .ok()
            .and_then(|response| response.headers.get("age"))
            .map(String::as_str)
            .unwrap_or("");
        let body_len = outcome
            .as_ref()
            .ok()
            .map(|response| response.body.len())
            .unwrap_or(0);
        eprintln!(
            "HTTP-TIMING method={method} host={host} url_key={url_key:016x} elapsed_ms={} result={result} cache={cache_state} cache_control={cache_control:?} age={age:?} body_len={body_len} vary={vary:?}",
            started.elapsed().as_millis()
        );
    }
    if traced {
        match &outcome {
            Ok(r) => eprintln!(
                "HTTP-RESPONSE url={url:?} status={} headers={:?} body_len={}",
                r.status,
                r.headers,
                r.body.len()
            ),
            Err(e) => eprintln!("HTTP-RESPONSE url={url:?} error={e:?}"),
        }
    }
    outcome
}

fn request_inner(
    method: &str,
    url: &str,
    headers: &[String],
    body: &[u8],
) -> Result<Response, String> {
    if std::env::var_os("TEQUILA_HTTP_CURL").is_some() {
        request_curl(method, url, headers, body)
    } else {
        request_pooled(method, url, headers, body)
    }
}

/// The process-wide connection-pooling HTTP agent. Keep-alive and TLS-session
/// reuse are handled internally per host, which is the whole point of this
/// path. Redirects (matching curl `--location`) and gzip decompression
/// (matching `--compressed`) are enabled; non-2xx responses are returned
/// normally rather than as errors, since callers need the body (e.g. a 400
/// OAuth error or a 429 rate-limit response).
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .timeout_write(Duration::from_secs(20))
            .redirects(10)
            .build()
    })
}

fn build_response(response: ureq::Response) -> Response {
    let status = u32::from(response.status());
    let mut headers = HashMap::new();
    let mut header_lines = Vec::new();
    for name in response.headers_names() {
        if let Some(value) = response.header(&name) {
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
            header_lines.push(format!("{name}: {value}"));
        }
    }
    let raw_headers = format!(
        "HTTP/1.1 {status} {}\r\n{}",
        reason(status),
        header_lines.join("\r\n")
    );
    let mut body = Vec::new();
    // Bound the read the same way curl's output would be used in practice.
    let _ = response
        .into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut body);
    Response {
        status,
        headers,
        raw_headers,
        body,
    }
}

fn request_pooled(
    method: &str,
    url: &str,
    headers: &[String],
    body: &[u8],
) -> Result<Response, String> {
    let mut request = agent().request(method, url);
    for header in headers {
        if let Some((name, value)) = header.split_once(':') {
            let name = name.trim();
            if !name.is_empty() {
                request = request.set(name, value.trim());
            }
        }
    }
    let outcome = if body.is_empty() {
        request.call()
    } else {
        request.send_bytes(body)
    };
    match outcome {
        Ok(response) => Ok(build_response(response)),
        // A 4xx/5xx (and 3xx past the redirect limit) is reported as an error
        // by ureq but still carries the response the caller needs.
        Err(ureq::Error::Status(_, response)) => Ok(build_response(response)),
        Err(ureq::Error::Transport(transport)) => Err(transport.to_string()),
    }
}

fn request_curl(
    method: &str,
    url: &str,
    headers: &[String],
    body: &[u8],
) -> Result<Response, String> {
    let temp = std::env::temp_dir().join(format!(
        "tequila-http-{}-{}.headers",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::File::create(&temp).map_err(|e| e.to_string())?;
    let mut command = Command::new("curl");
    command
        .arg("--silent")
        .arg("--show-error")
        .arg("--location")
        .arg("--compressed")
        .arg("--max-time")
        .arg("20")
        .arg("--request")
        .arg(method)
        .arg("--dump-header")
        .arg(&temp)
        .arg("--write-out")
        .arg("\n__TEQUILA_HTTP_STATUS__%{http_code}")
        .arg(url);
    for header in headers {
        command.arg("--header").arg(header);
    }
    if !body.is_empty() {
        command.arg("--data-binary").arg("@-").stdin(Stdio::piped());
    }
    let result = (|| {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start curl: {e}"))?;
        if !body.is_empty() {
            child
                .stdin
                .take()
                .ok_or("curl stdin unavailable")?
                .write_all(body)
                .map_err(|e| e.to_string())?;
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        let marker = b"\n__TEQUILA_HTTP_STATUS__";
        let at = output
            .stdout
            .windows(marker.len())
            .rposition(|w| w == marker)
            .ok_or("curl did not return an HTTP status")?;
        let status = std::str::from_utf8(&output.stdout[at + marker.len()..])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let raw_headers = std::fs::read_to_string(&temp).unwrap_or_default();
        let final_block = raw_headers
            .split("\r\n\r\n")
            .filter(|block| block.starts_with("HTTP/"))
            .last()
            .unwrap_or("");
        let mut parsed = HashMap::new();
        for line in final_block.lines().skip(1) {
            if let Some((name, value)) = line.split_once(':') {
                parsed.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let body = output.stdout[..at].to_vec();
        let mut raw_lines = final_block.lines();
        let _http_version = raw_lines.next();
        let normalized_headers = format!(
            "HTTP/1.1 {status} {}\r\n{}",
            reason(status),
            raw_lines.collect::<Vec<_>>().join("\r\n")
        );
        Ok(Response {
            status,
            headers: parsed,
            raw_headers: normalized_headers,
            body,
        })
    })();
    let _ = std::fs::remove_file(&temp);
    result
}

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
    collections::HashMap,
    io::{Read, Write},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    sync::OnceLock,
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
    let started = timed.then(Instant::now);
    if traced {
        eprintln!(
            "HTTP-REQUEST method={method} url={url:?} headers={headers:?} body_len={}",
            body.len()
        );
    }
    let outcome = request_inner(method, url, headers, body);
    if let Some(started) = started {
        let result = outcome
            .as_ref()
            .map(|response| response.status.to_string())
            .unwrap_or_else(|_| "error".to_owned());
        eprintln!(
            "HTTP-TIMING method={method} host={host} elapsed_ms={} result={result}",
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

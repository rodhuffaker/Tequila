//! Small host-side HTTP bridge for guest WinHTTP/WinINet requests.

use std::{
    collections::HashMap,
    io::Write,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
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

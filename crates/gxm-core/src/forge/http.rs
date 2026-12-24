//! The network edge: JSON over HTTPS, verified by the platform's trust store.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

use super::ForgeError;

/// One agent for the process, so connections are reused.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent("git-ex-machina")
            .build()
            .into()
    })
}

/// A download can take minutes on a slow line, so it has no overall limit; a connection that
/// goes quiet for a minute fails instead of hanging.
fn download_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .user_agent("git-ex-machina")
            .build()
            .into()
    })
}

/// Small public profile images only. Redirects must not bypass the host check.
pub(super) fn avatar(url: &str) -> Option<Vec<u8>> {
    let mut response = agent()
        .get(url)
        .header("Accept", "image/*")
        .config()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.body_mut().with_config().limit(1024 * 1024).read_to_vec().ok()
}

/// GETs `url` without a token, as GitHub's REST API answers anyone about a public repository,
/// and reads the JSON answer.
pub fn get_json(url: &str) -> Result<Value, ForgeError> {
    read(agent().get(url).header("Accept", "application/vnd.github+json").call())
}

/// GETs `url` (following redirects) into `out`, telling `progress` the bytes so far and the
/// total the server announced.
pub fn download(
    url: &str,
    out: &mut dyn std::io::Write,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), ForgeError> {
    let mut response = match download_agent().get(url).header("Accept", "application/octet-stream").call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => return Err(ForgeError::Status(code)),
        Err(e) => return Err(ForgeError::Network(e.to_string())),
    };
    let total = response.body().content_length();
    let mut body = response.body_mut().as_reader();
    let mut buf = vec![0; 64 * 1024];
    let mut done = 0u64;
    progress(0, total);
    loop {
        let n = std::io::Read::read(&mut body, &mut buf).map_err(|e| ForgeError::Network(e.to_string()))?;
        if n == 0 {
            return Ok(());
        }
        out.write_all(&buf[..n]).map_err(|e| ForgeError::Network(format!("couldn't write the download: {e}")))?;
        done += n as u64;
        progress(done, total);
    }
}

/// POSTs `body` as JSON with a bearer token, and reads the JSON answer.
pub fn post_json(url: &str, token: &str, body: &Value) -> Result<Value, ForgeError> {
    let response = agent()
        .post(url)
        .header("Authorization", format!("bearer {token}"))
        .header("Accept", "application/json")
        .content_type("application/json")
        .send(body.to_string());
    read(response)
}

/// POSTs `fields` as a form, as OAuth's sign-in endpoints take them, and reads the JSON answer.
pub fn post_form(url: &str, fields: &[(&str, &str)]) -> Result<Value, ForgeError> {
    read(agent().post(url).header("Accept", "application/json").send_form(fields.iter().copied()))
}

/// One REST call: `method` on `url` with a bearer token, and `body` as JSON when there is one.
/// A `204 No Content` reads as `Value::Null`. A refusal keeps its status for 401, 403 and 404
/// (what the caller acts on) and GitHub's own words for the rest (`Validation Failed: …`).
pub fn rest(method: &str, url: &str, token: &str, body: Option<&Value>) -> Result<Value, ForgeError> {
    match answer(method, url, token, body)? {
        (200..=299, answer) => Ok(answer),
        (status @ (401 | 403 | 404), _) => Err(ForgeError::Status(status)),
        (status, answer) => Err(ForgeError::Api(said(&answer).unwrap_or_else(|| format!("it answered {status}")))),
    }
}

/// [`rest`]'s call, with the status and the JSON answer whatever they are. A refusal that isn't
/// JSON, as a proxy in between might send, reads as `Value::Null`.
pub fn answer(method: &str, url: &str, token: &str, body: Option<&Value>) -> Result<(u16, Value), ForgeError> {
    let auth = format!("bearer {token}");
    let headers = |b: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
        b.header("Authorization", &auth)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .config()
            .http_status_as_error(false)
            .build()
    };
    let with_body = |b: ureq::RequestBuilder<ureq::typestate::WithBody>| {
        b.header("Authorization", &auth)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .config()
            .http_status_as_error(false)
            .build()
            .content_type("application/json")
            .send(body.map_or_else(|| "{}".to_owned(), Value::to_string))
    };
    let response = match method {
        "GET" => headers(agent().get(url)).call(),
        "DELETE" => headers(agent().delete(url)).call(),
        "POST" => with_body(agent().post(url)),
        "PUT" => with_body(agent().put(url)),
        "PATCH" => with_body(agent().patch(url)),
        other => return Err(ForgeError::Api(format!("no such method {other}"))),
    };
    let mut response = response.map_err(|e| ForgeError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|e| ForgeError::Network(e.to_string()))?;
    if text.trim().is_empty() {
        return Ok((status, Value::Null));
    }
    match serde_json::from_str(&text) {
        Ok(answer) => Ok((status, answer)),
        Err(e) if (200..=299).contains(&status) => Err(ForgeError::Parse(e.to_string())),
        Err(_) => Ok((status, Value::Null)),
    }
}

/// GitHub's reason for a refusal: its `message`, with the first of its `errors` when it gives
/// one (`Validation Failed: name already exists on this account`).
pub fn said(answer: &Value) -> Option<String> {
    let message = answer["message"].as_str()?;
    let detail = answer["errors"].as_array().and_then(|e| e.first()).and_then(|e| {
        e["message"].as_str().map(str::to_owned).or_else(|| {
            let (field, code) = (e["field"].as_str()?, e["code"].as_str()?);
            Some(format!("{field} {}", code.replace('_', " ")))
        })
    });
    Some(match detail {
        Some(d) => format!("{message}: {d}"),
        None => message.to_owned(),
    })
}

fn read(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, ForgeError> {
    let mut response = match response {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(code)) => return Err(ForgeError::Status(code)),
        Err(e) => return Err(ForgeError::Network(e.to_string())),
    };
    let text = response.body_mut().read_to_string().map_err(|e| ForgeError::Network(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| ForgeError::Parse(e.to_string()))
}

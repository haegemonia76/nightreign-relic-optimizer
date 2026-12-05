//! Loopback-only HTTP layer: routing, request guards and the serve loop.
//!
//! The listening address is built by [`loopback_addr`] from a port alone, so
//! no code path can bind a non-loopback interface. Requests are additionally
//! checked against DNS-rebinding and cross-site posting: the `Host` (and
//! `Origin`, when sent) must name this very server, and `POST` bodies must be
//! `application/json`, which a foreign web page cannot send without a
//! preflight that this server never approves.

use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tiny_http::{Header, Method, Response};

use crate::api::{ApiError, AppState, DEFAULT_COUNT, MAX_COUNT, parse_hero, parse_objective};
use crate::applog::{self, Level};
use nr_core::mix::Mix;

const INDEX_HTML: &str = include_str!("../assets/index.html");
const DIALOG_JS: &str = include_str!("../assets/dialog.js");
const APP_JS: &str = include_str!("../assets/app.js");
const STYLE_CSS: &str = include_str!("../assets/style.css");
const MIX_JS: &str = include_str!("../assets/mix.js");
const APPLYPLAN_JS: &str = include_str!("../assets/applyplan.js");
const MIXPANEL_JS: &str = include_str!("../assets/mixpanel.js");
const MIX_CSS: &str = include_str!("../assets/mix.css");
const WEIGHTS_JS: &str = include_str!("../assets/weights.js");
const LOADOUTS_JS: &str = include_str!("../assets/loadouts.js");
const WEIGHTS_CSS: &str = include_str!("../assets/weights.css");
const TARGETS_JS: &str = include_str!("../assets/targets.js");
const TARGETS_CSS: &str = include_str!("../assets/targets.css");
const RELICPINS_JS: &str = include_str!("../assets/relicpins.js");
const RELICPINS_CSS: &str = include_str!("../assets/relicpins.css");
const LOADSTATE_JS: &str = include_str!("../assets/loadstate.js");
const SKELETON_CSS: &str = include_str!("../assets/skeleton.css");

/// Largest accepted request body.
const MAX_BODY: u64 = 64 * 1024;

/// The only address this server ever listens on: `127.0.0.1:port`.
pub fn loopback_addr(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// A parsed request, independent of the socket library.
#[derive(Debug, Clone, Default)]
pub struct HttpRequest {
    /// `GET`, `POST`, ...
    pub method: String,
    /// Path without the query string.
    pub path: String,
    /// Raw query string without the `?`.
    pub query: String,
    /// `Host` header.
    pub host: Option<String>,
    /// `Origin` header.
    pub origin: Option<String>,
    /// `Content-Type` header.
    pub content_type: Option<String>,
    /// Request body.
    pub body: Vec<u8>,
}

/// A response ready to be written.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// `Content-Type` value.
    pub content_type: &'static str,
    /// Body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, value: &Value) -> Self {
        HttpResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(value).expect("JSON value serialises"),
        }
    }

    fn asset(content_type: &'static str, text: &'static str) -> Self {
        HttpResponse {
            status: 200,
            content_type,
            body: text.as_bytes().to_vec(),
        }
    }

    fn error(e: &ApiError) -> Self {
        Self::json(e.status, &e.to_json())
    }
}

/// Decodes `%XX` escapes and `+` in a query component.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The build mix of a request: `mix=damage:40,support:60` (percentages, any
/// scale) or the shorthand `objective=<name>` for that objective alone.
fn mix_param(query: &str) -> Result<Mix, ApiError> {
    match (
        query_param(query, "mix").filter(|m| !m.is_empty()),
        query_param(query, "objective").filter(|o| !o.is_empty()),
    ) {
        (Some(_), Some(_)) => Err(ApiError::bad("give `mix` or `objective`, not both")),
        (Some(mix), None) => Mix::parse(&mix).map_err(|e| ApiError::bad(format!("`mix`: {e}"))),
        (None, Some(o)) => parse_objective(&o).map(Mix::single).ok_or_else(|| {
            ApiError::bad(
                "`objective` must be damage, survivability, support or exploration; \
                 use `mix` for several",
            )
        }),
        (None, None) => Err(ApiError::bad(
            "`mix` is required, e.g. mix=damage:40,survivability:20,support:20,exploration:20",
        )),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (percent_decode(k) == key).then(|| percent_decode(v))
    })
}

/// Whether `host` (a `Host` header value) names this server.
fn host_ok(host: &str, port: u16) -> bool {
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
}

/// Rejects requests that did not come from a page served by this server.
fn guard(req: &HttpRequest, port: u16) -> Result<(), ApiError> {
    let forbidden = |m: &str| ApiError::new(403, "forbidden", m);
    if !req.host.as_deref().is_some_and(|h| host_ok(h, port)) {
        return Err(forbidden("unexpected Host header"));
    }
    if let Some(origin) = &req.origin {
        let ok = origin
            .strip_prefix("http://")
            .is_some_and(|h| host_ok(h, port));
        if !ok {
            return Err(forbidden("cross-origin requests are not allowed"));
        }
    }
    if req.method == "POST" {
        let json = req.content_type.as_deref().is_some_and(|c| {
            c.trim()
                .to_ascii_lowercase()
                .starts_with("application/json")
        });
        if !json {
            return Err(ApiError::new(
                415,
                "bad_request",
                "POST bodies must be application/json",
            ));
        }
    }
    Ok(())
}

fn parse_body(req: &HttpRequest) -> Result<Value, ApiError> {
    serde_json::from_slice(&req.body)
        .map_err(|e| ApiError::new(400, "bad_request", format!("invalid JSON body: {e}")))
}

fn profile_param(query: &str) -> Result<usize, ApiError> {
    query_param(query, "profile")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ApiError::new(400, "bad_request", "`profile` must be a number"))
}

/// `pin=<handle>,...` or `exclude=<handle>,...`: decimal relic handles (the
/// `ga_handle` of the builds). Absent or empty means none. Count, duplicates
/// and relic validity are checked by `AppState::builds_pinned`.
fn handles_param(query: &str, name: &str) -> Result<Vec<u32>, ApiError> {
    let Some(list) = query_param(query, name) else {
        return Ok(Vec::new());
    };
    list.split(',')
        .filter(|h| !h.is_empty())
        .map(|h| {
            h.parse::<u32>().map_err(|_| {
                ApiError::bad(format!(
                    "`{name}` must be a comma-separated list of relic handles (numbers)"
                ))
            })
        })
        .collect()
}

fn api(state: &mut AppState, req: &HttpRequest) -> Result<Value, ApiError> {
    let bad = |m: &str| ApiError::new(400, "bad_request", m);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/state") => Ok(state.state()),
        ("GET", "/api/diagnostics") => Ok(state.diagnostics()),
        ("POST", "/api/load") => {
            let body = parse_body(req)?;
            let path = body
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| bad("missing string field `path`"))?;
            state.load(path)
        }
        ("GET", "/api/heroes") => {
            let profile = query_param(&req.query, "profile")
                .map(|_| profile_param(&req.query))
                .transpose()?;
            state.heroes(profile)
        }
        ("GET", "/api/builds") => {
            let profile = profile_param(&req.query)?;
            let hero = query_param(&req.query, "hero")
                .and_then(|h| parse_hero(&h))
                .ok_or_else(|| bad("`hero` must be a hero key or a number from 1 to 10"))?;
            let mix = mix_param(&req.query)?;
            let vessel = match query_param(&req.query, "vessel") {
                None => None,
                Some(v) if v.is_empty() || v == "best" => None,
                Some(v) => Some(
                    v.parse::<u32>()
                        .map_err(|_| bad("`vessel` must be a vessel id or `best`"))?,
                ),
            };
            let target = match query_param(&req.query, "target") {
                Some(t) if !t.is_empty() && t != "none" => Some(t),
                _ => None,
            };
            let count = match query_param(&req.query, "count") {
                None => DEFAULT_COUNT,
                Some(c) => c.parse::<usize>().map_err(|_| {
                    ApiError::bad(format!("`count` must be a number from 1 to {MAX_COUNT}"))
                })?,
            };
            let pins = handles_param(&req.query, "pin")?;
            let excluded = handles_param(&req.query, "exclude")?;
            state.builds_pinned(
                profile,
                hero,
                &mix,
                vessel,
                target.as_deref(),
                count,
                &pins,
                &excluded,
            )
        }
        ("GET", "/api/targets") => Ok(crate::targets_api::targets_json()),
        ("GET", "/api/loadouts") => {
            let profile = profile_param(&req.query)?;
            let hero = query_param(&req.query, "hero")
                .and_then(|h| parse_hero(&h))
                .ok_or_else(|| bad("`hero` must be a hero key or a number from 1 to 10"))?;
            state.loadouts(profile, hero)
        }
        ("POST", "/api/apply") => {
            let body = parse_body(req)?;
            state.apply(&body)
        }
        ("POST", "/api/mod/apply") => {
            let body = parse_body(req)?;
            state.mod_apply(&body)
        }
        ("POST", "/api/mod/undo") => state.mod_undo(),
        ("GET", "/api/mod/last-apply") => state.mod_last_apply(),
        ("GET", "/api/mod/ack") => state.mod_ack(),
        ("POST", "/api/mod/ack") => {
            let body = parse_body(req)?;
            state.mod_ack_set(&body)
        }
        ("DELETE", "/api/mod/ack") => state.mod_ack_delete(),
        ("GET", "/api/mod/probe") => state.mod_probe(&req.query),
        ("GET", "/api/mod/screen") => state.mod_screen(&req.query),
        ("GET", "/api/mod/screen/capture") => state.mod_screen_capture(&req.query),
        ("GET", "/api/mod/screen/diff") => state.mod_screen_diff(&req.query),
        ("GET", "/api/mod/screen/stack") => state.mod_screen_stack(&req.query),
        ("GET", "/api/weights/contributions") => {
            let profile = profile_param(&req.query)?;
            let hero = query_param(&req.query, "hero")
                .and_then(|h| parse_hero(&h))
                .ok_or_else(|| bad("`hero` must be a hero key or a number from 1 to 10"))?;
            let objective = query_param(&req.query, "objective")
                .and_then(|o| parse_objective(&o))
                .ok_or_else(|| {
                    bad("`objective` must be damage, survivability, support or exploration")
                })?;
            // `objective` picks the weights shown; `mix` (default: that
            // objective alone) picks the builds they are read from.
            let mix = match query_param(&req.query, "mix").filter(|m| !m.is_empty()) {
                Some(m) => Mix::parse(&m).map_err(|e| bad(&format!("`mix`: {e}")))?,
                None => Mix::single(objective),
            };
            state.weight_contributions(profile, hero, objective, &mix)
        }
        ("POST", "/api/weights/override") => {
            let body = parse_body(req)?;
            state.set_weight_override(&body)
        }
        (
            _,
            "/api/state"
            | "/api/diagnostics"
            | "/api/load"
            | "/api/heroes"
            | "/api/builds"
            | "/api/targets"
            | "/api/loadouts"
            | "/api/apply"
            | "/api/mod/apply"
            | "/api/mod/undo"
            | "/api/mod/last-apply"
            | "/api/mod/ack"
            | "/api/mod/probe"
            | "/api/mod/screen"
            | "/api/mod/screen/capture"
            | "/api/mod/screen/diff"
            | "/api/mod/screen/stack"
            | "/api/weights/contributions"
            | "/api/weights/override",
        ) => Err(ApiError::new(
            405,
            "method_not_allowed",
            "method not allowed for this endpoint",
        )),
        _ => Err(ApiError::new(404, "not_found", "unknown endpoint")),
    }
}

/// A GET that the UI polls: logged only when it fails or is slow.
const SLOW_POLL: Duration = Duration::from_secs(1);

/// The log line of one finished request, or `None` when it is not logged:
/// only `/api/*` is, and the polled GETs (`/api/state`, `/api/mod/*`) only
/// when they fail (status 400 and up) or take a second or more. Paths only:
/// query strings and bodies are never logged.
pub fn request_log_line(
    method: &str,
    path: &str,
    status: u16,
    took: Duration,
) -> Option<(Level, String)> {
    if !path.starts_with("/api/") {
        return None;
    }
    let polled = method == "GET" && (path == "/api/state" || path.starts_with("/api/mod/"));
    if polled && status < 400 && took < SLOW_POLL {
        return None;
    }
    let level = if status >= 400 {
        Level::Warn
    } else {
        Level::Info
    };
    Some((
        level,
        format!(
            "http: {method} {path} -> {status} in {} ms",
            took.as_millis()
        ),
    ))
}

/// Routes one request against `state` and logs it (see
/// [`request_log_line`]). `port` is the port this server listens on, used by
/// the request guards.
pub fn route(state: &mut AppState, req: &HttpRequest, port: u16) -> HttpResponse {
    let started = Instant::now();
    let resp = route_inner(state, req, port);
    if let Some((level, line)) =
        request_log_line(&req.method, &req.path, resp.status, started.elapsed())
    {
        applog::log(level, &line);
    }
    resp
}

fn route_inner(state: &mut AppState, req: &HttpRequest, port: u16) -> HttpResponse {
    if let Err(e) = guard(req, port) {
        return HttpResponse::error(&e);
    }
    if req.path.starts_with("/api/") {
        return match api(state, req) {
            Ok(v) => HttpResponse::json(200, &v),
            Err(e) => HttpResponse::error(&e),
        };
    }
    if req.method != "GET" {
        return HttpResponse::error(&ApiError::new(405, "method_not_allowed", "GET only"));
    }
    match req.path.as_str() {
        "/" | "/index.html" => HttpResponse::asset("text/html; charset=utf-8", INDEX_HTML),
        "/dialog.js" => HttpResponse::asset("text/javascript; charset=utf-8", DIALOG_JS),
        "/app.js" => HttpResponse::asset("text/javascript; charset=utf-8", APP_JS),
        "/style.css" => HttpResponse::asset("text/css; charset=utf-8", STYLE_CSS),
        "/mix.js" => HttpResponse::asset("text/javascript; charset=utf-8", MIX_JS),
        "/applyplan.js" => HttpResponse::asset("text/javascript; charset=utf-8", APPLYPLAN_JS),
        "/mixpanel.js" => HttpResponse::asset("text/javascript; charset=utf-8", MIXPANEL_JS),
        "/mix.css" => HttpResponse::asset("text/css; charset=utf-8", MIX_CSS),
        "/weights.js" => HttpResponse::asset("text/javascript; charset=utf-8", WEIGHTS_JS),
        "/loadouts.js" => HttpResponse::asset("text/javascript; charset=utf-8", LOADOUTS_JS),
        "/weights.css" => HttpResponse::asset("text/css; charset=utf-8", WEIGHTS_CSS),
        "/targets.js" => HttpResponse::asset("text/javascript; charset=utf-8", TARGETS_JS),
        "/targets.css" => HttpResponse::asset("text/css; charset=utf-8", TARGETS_CSS),
        "/relicpins.js" => HttpResponse::asset("text/javascript; charset=utf-8", RELICPINS_JS),
        "/relicpins.css" => HttpResponse::asset("text/css; charset=utf-8", RELICPINS_CSS),
        "/loadstate.js" => HttpResponse::asset("text/javascript; charset=utf-8", LOADSTATE_JS),
        "/skeleton.css" => HttpResponse::asset("text/css; charset=utf-8", SKELETON_CSS),
        _ => HttpResponse::error(&ApiError::new(404, "not_found", "not found")),
    }
}

fn header(request: &tiny_http::Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_owned())
}

/// A bound loopback listener.
pub struct LocalServer {
    inner: tiny_http::Server,
    port: u16,
}

impl LocalServer {
    /// Binds `127.0.0.1:port` (port 0 picks a free one). There is no way to
    /// choose the interface.
    pub fn bind(port: u16) -> io::Result<Self> {
        let inner = tiny_http::Server::http(loopback_addr(port)).map_err(io::Error::other)?;
        let port = inner.server_addr().to_ip().map_or(port, |addr| addr.port());
        Ok(LocalServer { inner, port })
    }

    /// The address actually bound.
    pub fn local_addr(&self) -> SocketAddr {
        self.inner
            .server_addr()
            .to_ip()
            .unwrap_or_else(|| loopback_addr(self.port))
    }

    /// The port actually bound.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Serves requests one at a time until `stop` is set.
    pub fn serve(&self, state: &mut AppState, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            let request = match self.inner.recv_timeout(Duration::from_millis(100)) {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(_) => break,
            };
            self.handle(state, request);
        }
    }

    fn handle(&self, state: &mut AppState, mut request: tiny_http::Request) {
        let (host, origin, content_type) = (
            header(&request, "Host"),
            header(&request, "Origin"),
            header(&request, "Content-Type"),
        );
        let (path, query) = {
            let url = request.url();
            match url.split_once('?') {
                Some((p, q)) => (p.to_owned(), q.to_owned()),
                None => (url.to_owned(), String::new()),
            }
        };
        let mut body = Vec::new();
        if *request.method() == Method::Post {
            let _ = request.as_reader().take(MAX_BODY).read_to_end(&mut body);
        }
        let req = HttpRequest {
            method: request.method().as_str().to_owned(),
            path,
            query,
            host,
            origin,
            content_type,
            body,
        };
        let resp = route(state, &req, self.port);
        let mut out = Response::from_data(resp.body).with_status_code(resp.status);
        for (name, value) in [
            ("Content-Type", resp.content_type),
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            (
                "Content-Security-Policy",
                "default-src 'self'; frame-ancestors 'none'",
            ),
        ] {
            if let Ok(h) = Header::from_bytes(name, value) {
                out.add_header(h);
            }
        }
        let _ = request.respond(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::WeightsInfo;
    use nr_core::locate::Located;
    use nr_core::weights::WeightProfile;

    fn state() -> AppState {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        AppState::new(
            Located::default(),
            Err("test".into()),
            weights,
            WeightsInfo::default(),
            Box::new(|| false),
        )
    }

    fn get(path: &str, query: &str) -> HttpRequest {
        HttpRequest {
            method: "GET".into(),
            path: path.into(),
            query: query.into(),
            host: Some("127.0.0.1:7878".into()),
            ..Default::default()
        }
    }

    fn post(path: &str, body: &str) -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            path: path.into(),
            host: Some("localhost:7878".into()),
            content_type: Some("application/json".into()),
            body: body.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    fn json(r: &HttpResponse) -> Value {
        serde_json::from_slice(&r.body).unwrap()
    }

    #[test]
    fn the_address_is_always_loopback() {
        for port in [0, 80, 7878, 65535] {
            let a = loopback_addr(port);
            assert!(a.ip().is_loopback() && a.is_ipv4());
            assert_eq!(a.port(), port);
        }
        let s = LocalServer::bind(0).unwrap();
        assert!(s.local_addr().ip().is_loopback());
        assert_ne!(s.port(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn other_loopback_addresses_and_wildcards_do_not_connect() {
        use std::net::TcpStream;
        let s = LocalServer::bind(0).unwrap();
        let t = Duration::from_millis(500);
        assert!(TcpStream::connect_timeout(&s.local_addr(), t).is_ok());
        // Bound to 127.0.0.1 only: not reachable through the rest of 127/8.
        let other = SocketAddr::from(([127, 0, 0, 2], s.port()));
        assert!(TcpStream::connect_timeout(&other, t).is_err());
    }

    #[test]
    fn serves_the_page_and_assets() {
        let mut st = state();
        let r = route(&mut st, &get("/", ""), 7878);
        assert_eq!(r.status, 200);
        assert!(r.content_type.starts_with("text/html"));
        assert!(String::from_utf8_lossy(&r.body).contains("<html"));
        assert_eq!(route(&mut st, &get("/dialog.js", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/app.js", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/style.css", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/weights.js", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/weights.css", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/targets.js", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/targets.css", ""), 7878).status, 200);
        assert_eq!(route(&mut st, &get("/loadouts.js", ""), 7878).status, 200);
        for asset in [
            "/relicpins.js",
            "/relicpins.css",
            "/loadstate.js",
            "/skeleton.css",
        ] {
            assert_eq!(route(&mut st, &get(asset, ""), 7878).status, 200, "{asset}");
        }
        assert_eq!(route(&mut st, &get("/nope", ""), 7878).status, 404);
    }

    #[test]
    fn guards_reject_foreign_hosts_origins_and_non_json_posts() {
        let mut st = state();
        let mut r = get("/api/state", "");
        r.host = Some("evil.example:7878".into());
        assert_eq!(route(&mut st, &r, 7878).status, 403);
        r.host = Some("127.0.0.1:9999".into());
        assert_eq!(route(&mut st, &r, 7878).status, 403);
        r.host = None;
        assert_eq!(route(&mut st, &r, 7878).status, 403);
        let mut r = get("/api/state", "");
        r.origin = Some("http://evil.example".into());
        assert_eq!(route(&mut st, &r, 7878).status, 403);
        r.origin = Some("http://127.0.0.1:7878".into());
        assert_eq!(route(&mut st, &r, 7878).status, 200);
        let mut r = post("/api/load", r#"{"path":"x"}"#);
        r.content_type = Some("text/plain".into());
        assert_eq!(route(&mut st, &r, 7878).status, 415);
        r.content_type = None;
        assert_eq!(route(&mut st, &r, 7878).status, 415);
    }

    #[test]
    fn api_routing_and_errors() {
        let mut st = state();
        let r = route(&mut st, &get("/api/state", ""), 7878);
        assert_eq!(r.status, 200);
        assert_eq!(json(&r)["game_data"]["ready"], false);
        let r = route(&mut st, &post("/api/load", "{"), 7878);
        assert_eq!(
            (r.status, json(&r)["error"]["code"].clone()),
            (400, "bad_request".into())
        );
        let r = route(
            &mut st,
            &post("/api/load", r#"{"path":"/missing/NR0000.co2"}"#),
            7878,
        );
        assert_eq!(
            (r.status, json(&r)["error"]["code"].clone()),
            (422, "unreadable".into())
        );
        let r = route(&mut st, &get("/api/builds", "profile=0&hero=nobody"), 7878);
        assert_eq!(r.status, 400);
        let r = route(&mut st, &get("/api/builds", "hero=3"), 7878);
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &get("/api/loadouts", "profile=0&hero=nobody"),
            7878,
        );
        assert_eq!(r.status, 400);
        let r = route(&mut st, &get("/api/loadouts", "profile=0&hero=3"), 7878);
        assert_eq!(r.status, 409);
        let r = route(&mut st, &post("/api/loadouts", "{}"), 7878);
        assert_eq!(r.status, 405);
        let r = route(
            &mut st,
            &get("/api/builds", "profile=0&hero=3&objective=tank"),
            7878,
        );
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &get(
                "/api/builds",
                "profile=0&hero=3&objective=damage&vessel=urn",
            ),
            7878,
        );
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &get(
                "/api/builds",
                "profile=0&hero=3&objective=damage&target=nobody",
            ),
            7878,
        );
        assert_eq!(
            (r.status, json(&r)["error"]["code"].clone()),
            (400, "bad_request".into())
        );
        // The mix (or its single-objective shorthand) is required and checked.
        for q in [
            "profile=0&hero=3",
            "profile=0&hero=3&objective=all",
            "profile=0&hero=3&mix=damage:0",
            "profile=0&hero=3&mix=damage:150",
            "profile=0&hero=3&mix=damage:50,damage:50",
            "profile=0&hero=3&mix=nope:50",
            "profile=0&hero=3&mix=damage:50&objective=damage",
            "profile=0&hero=3&objective=damage&count=0",
            "profile=0&hero=3&objective=damage&count=11",
            "profile=0&hero=3&objective=damage&count=x",
            "profile=0&hero=3&objective=damage&pin=x",
            "profile=0&hero=3&objective=damage&pin=1,-2",
        ] {
            let r = route(&mut st, &get("/api/builds", q), 7878);
            assert_eq!(r.status, 400, "{q}");
        }
        for q in [
            "profile=0&hero=3&objective=damage",
            "profile=0&hero=3&mix=damage%3A40%2Csupport%3A60&count=10",
        ] {
            let r = route(&mut st, &get("/api/builds", q), 7878);
            assert_eq!(
                (r.status, json(&r)["error"]["code"].clone()),
                (409, "no_game_data".into()),
                "{q}"
            );
        }
        let r = route(&mut st, &get("/api/targets", ""), 7878);
        assert_eq!(r.status, 200);
        assert_eq!(json(&r)["targets"][0]["id"], "tricephalos");
        assert_eq!(
            route(&mut st, &post("/api/targets", "{}"), 7878).status,
            405
        );
        assert_eq!(route(&mut st, &get("/api/load", ""), 7878).status, 405);
        assert_eq!(route(&mut st, &get("/api/zzz", ""), 7878).status, 404);
    }

    #[test]
    fn weight_endpoints_validate_input() {
        let mut st = state();
        let code = |r: &HttpResponse| json(r)["error"]["code"].clone();
        let r = route(
            &mut st,
            &get("/api/weights/contributions", "profile=0&hero=3"),
            7878,
        );
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &get(
                "/api/weights/contributions",
                "profile=0&hero=x&objective=damage",
            ),
            7878,
        );
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &get(
                "/api/weights/contributions",
                "profile=0&hero=3&objective=damage",
            ),
            7878,
        );
        assert_eq!((r.status, code(&r)), (409, "no_game_data".into()));
        let r = route(&mut st, &post("/api/weights/override", "{"), 7878);
        assert_eq!(r.status, 400);
        let r = route(
            &mut st,
            &post(
                "/api/weights/override",
                r#"{"hero":"nobody","objective":"damage","kind":"effect","key":"1","weight":1}"#,
            ),
            7878,
        );
        assert_eq!((r.status, code(&r)), (400, "bad_request".into()));
        let r = route(
            &mut st,
            &post(
                "/api/weights/override",
                r#"{"hero":"wylder","objective":"damage","kind":"effect","key":"1","weight":5000}"#,
            ),
            7878,
        );
        assert_eq!(r.status, 400);
        assert_eq!(
            route(&mut st, &post("/api/weights/contributions", "{}"), 7878).status,
            405
        );
        assert_eq!(
            route(&mut st, &get("/api/weights/override", ""), 7878).status,
            405
        );
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b+c%2Fd"), "a b c/d");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(query_param("a=1&b=%32", "b").as_deref(), Some("2"));
    }

    #[test]
    fn mod_state_and_apply_routes() {
        let mut st = state();
        st.modlink.eac = Box::new(|| crate::eac::EacState::NotRunning);
        let r = route(&mut st, &get("/api/state", ""), 7878);
        assert_eq!(r.status, 200);
        let m = &json(&r)["mod"];
        assert_eq!(
            (m["status"].as_str(), m["connected"].as_bool()),
            (Some("unavailable"), Some(false))
        );
        assert_eq!(m["eac"]["status"], "not_running");
        assert_eq!(route(&mut st, &get("/api/mod/apply", ""), 7878).status, 405);
        let r = route(&mut st, &post("/api/mod/apply", "{}"), 7878);
        assert_eq!(
            (r.status, json(&r)["error"]["code"].clone()),
            (400, "bad_request".into())
        );
        let body = r#"{"profile":0,"hero":"wylder","vessel_id":1,"relics":[0,0,0,0,0,0]}"#;
        let r = route(&mut st, &post("/api/mod/apply", body), 7878);
        assert_eq!(
            (r.status, json(&r)["error"]["code"].clone()),
            (409, "not_loaded".into())
        );
        // Cross-site posting is refused like on every other route.
        let mut foreign = post("/api/mod/apply", body);
        foreign.host = Some("evil.example".into());
        assert_eq!(route(&mut st, &foreign, 7878).status, 403);
    }

    #[test]
    fn request_log_lines_skip_assets_and_quiet_polls() {
        let ms = Duration::from_millis;
        assert_eq!(request_log_line("GET", "/app.js", 200, ms(1)), None);
        assert_eq!(request_log_line("GET", "/api/state", 200, ms(999)), None);
        assert_eq!(request_log_line("GET", "/api/mod/probe", 200, ms(5)), None);
        // Slow or failing polls are logged.
        assert_eq!(
            request_log_line("GET", "/api/state", 200, ms(1000)),
            Some((Level::Info, "http: GET /api/state -> 200 in 1000 ms".into()))
        );
        assert_eq!(
            request_log_line("GET", "/api/mod/probe", 409, ms(3)),
            Some((
                Level::Warn,
                "http: GET /api/mod/probe -> 409 in 3 ms".into()
            ))
        );
        // Writes and other endpoints always are; the query is never logged.
        assert_eq!(
            request_log_line("POST", "/api/mod/apply", 200, ms(12)),
            Some((
                Level::Info,
                "http: POST /api/mod/apply -> 200 in 12 ms".into()
            ))
        );
        assert_eq!(
            request_log_line("GET", "/api/builds", 200, ms(1)),
            Some((Level::Info, "http: GET /api/builds -> 200 in 1 ms".into()))
        );
    }

    #[test]
    fn diagnostics_is_a_read_only_get_with_the_documented_shape() {
        let mut st = state();
        let req = |method: &str| HttpRequest {
            method: method.into(),
            path: "/api/diagnostics".into(),
            host: Some("127.0.0.1:7878".into()),
            content_type: Some("application/json".into()),
            ..HttpRequest::default()
        };
        let r = route(&mut st, &req("GET"), 7878);
        assert_eq!(r.status, 200);
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        for key in [
            "app_version",
            "os",
            "install_dir",
            "config_dir",
            "log",
            "link",
            "mod",
            "recent_log",
        ] {
            assert!(v.get(key).is_some(), "missing {key}: {v}");
        }
        assert_eq!(v["app_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["mod"]["connected"], false);
        assert!(v["recent_log"].is_array());
        assert!(v["link"]["files"].as_array().unwrap().is_empty());
        assert_eq!(route(&mut st, &req("POST"), 7878).status, 405);
    }
}

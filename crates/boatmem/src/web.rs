use boatmem_mcp::SearchService;
use boatmem_protocol::*;
use boatmem_store::{Known, Store, now, time};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

#[path = "web/overlay.rs"]
mod overlay;
#[path = "web/workbench.rs"]
mod workbench;

const HTML_EN: &str = include_str!("web/index.html");
const HTML_ZH: &str = include_str!("web/index.zh.html");
const CSS: &str = include_str!("web/review.css");
const JS: &str = include_str!("web/review.js");
const BODY_LIMIT: usize = 64 * 1024;

pub struct WebUiConfig {
    pub allow_online_tiles: bool,
    pub title: String,
    pub lang: String,
    pub overlay_dir: Option<PathBuf>,
    pub map_assets_dir: Option<PathBuf>,
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_html(config: &WebUiConfig) -> Vec<u8> {
    let is_zh = config.lang.to_ascii_lowercase().starts_with("zh");
    let template = if is_zh { HTML_ZH } else { HTML_EN };
    let raw_title = config.title.trim();
    let title = if raw_title.is_empty() {
        if is_zh {
            "舟忆 · BoatMem"
        } else {
            "BoatMem"
        }
    } else {
        raw_title
    };
    let escaped = escape_html(title);
    let local_maps = config.map_assets_dir.as_deref().is_some_and(|dir| {
        dir.join("maplibre-gl.js").is_file() && dir.join("pmtiles.js").is_file()
    });
    template
        .replace(
            "{{ONLINE_TILES}}",
            if config.allow_online_tiles {
                "true"
            } else {
                "false"
            },
        )
        .replace(
            "{{LOCAL_MAP_ASSETS}}",
            if local_maps { "true" } else { "false" },
        )
        .replace("{{TITLE}}", &escaped)
        .into_bytes()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateQuery {
    decision_key: String,
    valid_at: Option<String>,
    known_seq: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceQuery {
    context_bytes: Option<usize>,
    start_byte: Option<usize>,
    end_byte: Option<usize>,
    occurrence_id: Option<String>,
    anchor_id: Option<String>,
    revision_id: Option<String>,
    valid_at: Option<String>,
    #[serde(default, with = "integer::optional")]
    valid_at_utc_us: Option<i64>,
    known_seq: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicQuery {
    topic_key: Option<String>,
    valid_at: Option<String>,
    #[serde(default, with = "integer::optional")]
    valid_at_utc_us: Option<i64>,
    known_seq: Option<u64>,
}

pub fn serve(
    store: Store,
    bind: SocketAddrV4,
    search: SearchService,
    ui: WebUiConfig,
) -> Result<()> {
    require(
        *bind.ip() == Ipv4Addr::LOCALHOST,
        "Web workbench binds to 127.0.0.1 only",
    )?;
    let html = render_html(&ui);
    let map_assets_root = ui
        .map_assets_dir
        .as_deref()
        .and_then(|dir| std::fs::canonicalize(dir).ok())
        .filter(|dir| dir.is_dir());
    let server = Server::http(bind).map_err(|e| error("HTTP", e))?;
    let addr = server
        .server_addr()
        .to_ip()
        .ok_or_else(|| error("HTTP", "expected local IP socket"))?;
    // Give map tiles and local PMTiles range reads their own bounded queue so
    // map rendering cannot occupy all ledger readers.
    let (api_tx, api_rx) = std::sync::mpsc::sync_channel::<Request>(64);
    let (tile_tx, tile_rx) = std::sync::mpsc::sync_channel::<Request>(64);
    let api_rx = Mutex::new(api_rx);
    let tile_rx = Mutex::new(tile_rx);
    let ctx = DispatchCtx {
        html: &html,
        port: addr.port(),
        allow_online_tiles: ui.allow_online_tiles,
        map_assets_root: map_assets_root.as_deref(),
    };
    let worker = |queue: &Mutex<std::sync::mpsc::Receiver<Request>>| {
        let files = overlay::OverlayFiles::new(ui.overlay_dir.clone());
        loop {
            let next = queue.lock().expect("request queue").recv();
            let Ok(mut request) = next else { break };
            let response = dispatch(&store, &search, &files, &mut request, ctx);
            if let Err(e) = request.respond(response) {
                eprintln!("HTTP: {e}");
            }
        }
    };
    let has_map_workers = ui.allow_online_tiles || map_assets_root.is_some();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| worker(&api_rx));
        }
        if has_map_workers {
            for _ in 0..3 {
                scope.spawn(|| worker(&tile_rx));
            }
        }
        eprintln!("Web review http://{addr}");
        for request in server.incoming_requests() {
            let is_map_asset = matches!(*request.method(), Method::Get | Method::Head)
                && (tile_route(request.url()).is_some()
                    || request.url().starts_with("/api/map_assets/")
                    || request.url().starts_with("/api/map_proxy/openfreemap/"));
            let queue = if has_map_workers && is_map_asset {
                &tile_tx
            } else {
                &api_tx
            };
            if let Err(
                std::sync::mpsc::TrySendError::Full(request)
                | std::sync::mpsc::TrySendError::Disconnected(request),
            ) = queue.try_send(request)
            {
                let _ = request.respond(respond(
                    503,
                    "text/plain; charset=utf-8",
                    b"Server busy".to_vec(),
                ));
            }
        }
        drop((api_tx, tile_tx));
    });
    Ok(())
}

fn header<'a>(request: &'a Request, field: &'static str) -> Option<&'a str> {
    let mut values = request.headers().iter().filter(|h| h.field.equiv(field));
    let value = values.next()?.value.as_str();
    values.next().is_none().then_some(value)
}

#[derive(Clone, Copy)]
struct DispatchCtx<'a> {
    html: &'a [u8],
    port: u16,
    allow_online_tiles: bool,
    map_assets_root: Option<&'a Path>,
}

fn dispatch(
    store: &Store,
    search: &SearchService,
    files: &overlay::OverlayFiles,
    request: &mut Request,
    ctx: DispatchCtx<'_>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let port = ctx.port;
    let host = header(request, "Host")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|name| host == format!("{name}:{port}") || (port == 80 && host == *name))
    {
        return respond(403, "text/plain; charset=utf-8", b"Invalid Host".to_vec());
    }
    let origin = format!("http://{host}");
    let same_origin = header(request, "Origin").is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        if port == 80 {
            value.strip_suffix(":80").unwrap_or(&value)
                == origin.strip_suffix(":80").unwrap_or(&origin)
        } else {
            value == origin
        }
    });
    if !same_origin && request.headers().iter().any(|h| h.field.equiv("Origin")) {
        return respond(403, "text/plain; charset=utf-8", b"Invalid Origin".to_vec());
    }
    match (request.method(), request.url()) {
        (&Method::Get, "/") => respond_with_csp(
            200,
            "text/html; charset=utf-8",
            ctx.html.to_vec(),
            ctx.map_assets_root.is_some(),
        ),
        (&Method::Get, "/review.css") => {
            respond(200, "text/css; charset=utf-8", CSS.as_bytes().to_vec())
        }
        (&Method::Get, "/review.js") => respond(
            200,
            "text/javascript; charset=utf-8",
            JS.as_bytes().to_vec(),
        ),
        (&Method::Get | &Method::Head, route) if route.starts_with("/api/map_assets/") => {
            let range_count = request
                .headers()
                .iter()
                .filter(|h| h.field.equiv("Range"))
                .count();
            if range_count > 1 {
                return respond(
                    400,
                    "text/plain; charset=utf-8",
                    b"Duplicate Range header".to_vec(),
                );
            }
            map_asset_response(
                route,
                *request.method() == Method::Head,
                header(request, "Range"),
                ctx.map_assets_root,
            )
        }
        (&Method::Get, route) if tile_route(route).is_some() => {
            map_tile_response(route, ctx.allow_online_tiles)
        }
        (&Method::Get, route) if route.starts_with("/api/map_proxy/openfreemap/") => {
            openfreemap_proxy_response(route, &host, ctx.allow_online_tiles)
        }
        (&Method::Get, route) if route == "/api/topics" || topic_segment(route).is_some() => {
            api_response(api(store, search, files, route, b"{}"))
        }
        (&Method::Post, route) if route.starts_with("/api/") => {
            if !same_origin
                || header(request, "Content-Type").and_then(|kind| kind.split(';').next())
                    != Some("application/json")
            {
                return respond(
                    403,
                    "text/plain; charset=utf-8",
                    b"Invalid Origin or content type".to_vec(),
                );
            }
            let route = route.to_owned();
            let mut body = Vec::new();
            let result = request
                .as_reader()
                .take((BODY_LIMIT + 1) as u64)
                .read_to_end(&mut body)
                .map_err(super::io_error)
                .and_then(|len| {
                    require(len <= BODY_LIMIT, "request exceeds size limit")?;
                    api(store, search, files, &route, &body)
                });
            api_response(result)
        }
        _ => respond(404, "text/plain; charset=utf-8", b"Not found".to_vec()),
    }
}

fn resolve_view_args(
    valid_at: Option<&str>,
    valid_at_utc_us: Option<i64>,
    known_seq: Option<u64>,
) -> Result<(i64, Known)> {
    require(
        !(valid_at.is_some() && valid_at_utc_us.is_some()),
        "choose one valid time",
    )?;
    let valid_at_utc_us = valid_at
        .map(time)
        .transpose()?
        .or(valid_at_utc_us)
        .unwrap_or_else(now);
    Ok((valid_at_utc_us, known_seq.map_or(Known::Latest, Known::Seq)))
}

fn snapshot(
    store: &Store,
    valid_at: Option<&str>,
    valid_at_utc_us: Option<i64>,
    known_seq: Option<u64>,
) -> Result<boatmem_store::Pinned> {
    let (valid_at_utc_us, known) = resolve_view_args(valid_at, valid_at_utc_us, known_seq)?;
    store.snapshot(valid_at_utc_us, known)
}

fn topic_segment(route: &str) -> Option<&str> {
    route
        .strip_prefix("/api/topics/")?
        .strip_suffix("/compile")
        .filter(|key| !key.is_empty() && !key.contains('/'))
}

fn api(
    store: &Store,
    search: &SearchService,
    files: &overlay::OverlayFiles,
    route: &str,
    body: &[u8],
) -> Result<Value> {
    match route {
        "/api/workbench/retract" => {
            if store.is_read_only() {
                return Err(error(
                    "READ_ONLY",
                    "web workbench is running in read-only mode",
                ));
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Retract {
                item_id: String,
                reason: String,
                confirm_item_id: String,
            }
            let args: Retract = strict_json(body)?;
            require(
                args.confirm_item_id == args.item_id && !args.reason.trim().is_empty(),
                "confirm the item ID and supply a reason",
            )?;
            let tx = store.audit_retract_memory(
                now(),
                ForgetRule {
                    forget_id: uuid::Uuid::new_v4().to_string(),
                    mode: "audit_retract".into(),
                    target_kind: "memory_item".into(),
                    target_key: args.item_id,
                    fingerprint_sha256: None,
                    reason: args.reason,
                    authority: "workbench-reviewer".into(),
                },
            )?;
            Ok(json!({"committed_seq":tx.tx_seq,"snapshot_root":tx.tx_root}))
        }
        route if route.starts_with("/api/workbench/") => {
            workbench::api(store, search, files, route, body)
        }
        "/api/review/queue" => {
            require(
                strict_json::<Value>(body)? == json!({}),
                "queue expects an empty object",
            )?;
            store.review_queue(now())
        }
        "/api/candidates" => {
            let args: Value = strict_json(body)?;
            require(args == json!({}), "candidate list expects an empty object")?;
            Ok(super::candidates(&store.snapshot(now(), Known::Latest)?))
        }
        "/api/state" => {
            let args: StateQuery = strict_json(body)?;
            let (view, state, head) = store.get_state(
                args.valid_at
                    .as_deref()
                    .map(time)
                    .transpose()?
                    .unwrap_or_else(now),
                args.known_seq.map_or(Known::Latest, Known::Seq),
                &args.decision_key,
            )?;
            Ok(boatmem_mcp::with_view(
                &view,
                json!({"state":state,"target_head":head}),
            ))
        }
        "/api/evidence" => {
            let args: EvidenceQuery = strict_json(body)?;
            let range = match (args.start_byte, args.end_byte) {
                (Some(a), Some(b)) => Some(a..b),
                (None, None) => None,
                _ => return Err(error("INVALID_PARAMS", "supply both byte offsets")),
            };
            require(
                args.valid_at.is_none() || args.valid_at_utc_us.is_none(),
                "choose one valid time",
            )?;
            let d = args
                .valid_at
                .as_deref()
                .map(time)
                .transpose()?
                .or(args.valid_at_utc_us)
                .unwrap_or_else(now);
            let k = args.known_seq.map_or(Known::Latest, Known::Seq);
            store.with_search_snapshot(d, k, |reader| {
                let evidence = if let Some(id) = &args.occurrence_id {
                    require(
                        args.anchor_id.is_none() && args.revision_id.is_none(),
                        "choose one evidence identifier",
                    )?;
                    boatmem_search::occurrence_evidence_range(reader, id, range)?
                } else {
                    boatmem_search::evidence_reader(
                        reader,
                        args.anchor_id.as_deref(),
                        args.revision_id.as_deref(),
                        range,
                    )?
                };
                boatmem_search::evidence_context(
                    reader,
                    &evidence,
                    args.context_bytes.unwrap_or(400),
                )
            })
        }
        "/api/search" => Ok(json!(search.request(store, strict_json(body)?)?)),
        "/api/topics" => {
            let args: TopicQuery = strict_json(body)?;
            require(
                args.topic_key.is_none(),
                "topic list does not take a topic key",
            )?;
            let (valid_at_utc_us, known) = resolve_view_args(
                args.valid_at.as_deref(),
                args.valid_at_utc_us,
                args.known_seq,
            )?;
            let (view, topics) = store.list_topics(valid_at_utc_us, known)?;
            let topics: Vec<_> = topics
                .into_iter()
                .map(|(topic_key, decision_count)| {
                    json!({"topic_key": topic_key, "decision_count": decision_count})
                })
                .collect();
            Ok(boatmem_mcp::with_view(&view, json!({"topics": topics})))
        }
        "/api/compile" => compile(store, None, strict_json(body)?),
        "/api/review" => {
            if store.is_read_only() {
                return Err(error(
                    "READ_ONLY",
                    "web workbench is running in read-only mode",
                ));
            }
            let mut fields: BTreeMap<String, Value> = strict_json(body)?;
            if let Some(digest) = fields.remove("candidate_digest") {
                require(
                    !fields.contains_key("reviewed_payload_sha256"),
                    "choose one digest",
                )?;
                fields.insert("reviewed_payload_sha256".into(), digest);
            }
            let expected = fields
                .remove("expected_head_seq")
                .map(|v| strict_json(&canonical(&v)?))
                .transpose()?;
            super::review_receipt(store, strict_json(&canonical(&fields)?)?, expected)
        }
        "/api/review/preview" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                candidate_id: String,
                valid_at: Option<String>,
                known_seq: Option<u64>,
                #[serde(default, with = "integer::optional")]
                valid_at_utc_us: Option<i64>,
            }
            let a: Args = strict_json(body)?;
            require(
                a.valid_at.is_none() || a.valid_at_utc_us.is_none(),
                "choose one valid time",
            )?;
            store.preview_candidate(
                &a.candidate_id,
                a.valid_at
                    .as_deref()
                    .map(time)
                    .transpose()?
                    .or(a.valid_at_utc_us)
                    .unwrap_or_else(now),
                a.known_seq.map_or(Known::Latest, Known::Seq),
            )
        }
        "/api/review/source" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct SourceRequest {
                candidate_id: String,
                anchor_id: String,
                known_seq: u64,
                #[serde(with = "integer")]
                valid_at_utc_us: i64,
            }
            let a: SourceRequest = strict_json(body)?;
            store.preview_source(
                &a.candidate_id,
                &a.anchor_id,
                a.valid_at_utc_us,
                Known::Seq(a.known_seq),
            )
        }
        "/api/review/snooze" => {
            if store.is_read_only() {
                return Err(error(
                    "READ_ONLY",
                    "web workbench is running in read-only mode",
                ));
            }
            let tx = store.snooze_candidate(now(), strict_json(body)?)?;
            Ok(json!({"committed_seq":tx.tx_seq,"snapshot_root":tx.tx_root}))
        }
        "/api/timeline" => {
            let args = strict_json::<serde_json::Map<String, Value>>(body)?;
            require(args.contains_key("entity_id"), "entity_id required")?;
            search.request(store, args)
        }
        "/api/entities" => {
            let mut args = strict_json::<serde_json::Map<String, Value>>(body)?;
            let query = args.remove("query").unwrap_or(json!(""));
            args.insert("entity_query".into(), query);
            search.request(store, args)
        }
        _ => {
            let key = topic_segment(route).ok_or_else(|| error("NOT_FOUND", "API route"))?;
            let key = percent_encoding::percent_decode_str(key)
                .decode_utf8()
                .map_err(|_| error("INVALID_PARAMS", "topic key is not UTF-8"))?;
            compile(store, Some(key.into_owned()), strict_json(body)?)
        }
    }
}

fn topic_snapshot(store: &Store, args: &TopicQuery) -> Result<boatmem_store::Pinned> {
    snapshot(
        store,
        args.valid_at.as_deref(),
        args.valid_at_utc_us,
        args.known_seq,
    )
}

fn compile(store: &Store, path_key: Option<String>, args: TopicQuery) -> Result<Value> {
    let snap = topic_snapshot(store, &args)?;
    let topic_key = match (path_key, args.topic_key) {
        (Some(key), None) | (None, Some(key)) => key,
        _ => return Err(error("INVALID_PARAMS", "supply one topic key")),
    };
    let topic = TopicSpec {
        topic_key,
        decision_keys: Vec::new(),
    };
    let output = boatmem_compile::compile(&snap, &topic, &CoveragePolicy::default())?;
    Ok(boatmem_mcp::with_view(
        snap.view(),
        json!({"manifest": output.manifest, "dossier": output.dossier}),
    ))
}

fn api_response(result: Result<Value>) -> Response<std::io::Cursor<Vec<u8>>> {
    match result {
        Ok(value) => json_response(200, value),
        Err(e) => {
            let status = match e.code {
                "READ_ONLY" => 403,
                "STALE_PRECONDITION" => 409,
                "NOT_FOUND" => 404,
                _ => 400,
            };
            json_response(status, json!({"code": e.code, "message": e.message}))
        }
    }
}

fn json_response(status: u16, value: Value) -> Response<std::io::Cursor<Vec<u8>>> {
    respond(
        status,
        "application/json; charset=utf-8",
        serde_json::to_vec(&value).expect("JSON value serializes"),
    )
}

type TileCache = Mutex<BTreeMap<(String, u8, u32, u32), Vec<u8>>>;

fn tile_cache() -> &'static TileCache {
    static CACHE: OnceLock<TileCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn fetch_tile_bytes(url: &str) -> Option<Vec<u8>> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .new_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", "boatmem-workbench/0.1")
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(512 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) || bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(bytes)
    } else {
        None
    }
}

fn tile_route(route: &str) -> Option<&str> {
    route
        .strip_prefix("/api/map_tile/")
        .or_else(|| route.strip_prefix("/api/tile/"))
}

fn map_tile_response(route: &str, enabled: bool) -> Response<std::io::Cursor<Vec<u8>>> {
    if !enabled {
        return respond(
            403,
            "text/plain; charset=utf-8",
            b"Online tiles disabled".to_vec(),
        );
    }
    let Some(rest) = tile_route(route) else {
        return respond(404, "text/plain; charset=utf-8", b"Not Found".to_vec());
    };
    let parts: Vec<_> = rest.split('/').collect();
    if parts.len() != 4 {
        return respond(400, "text/plain; charset=utf-8", b"Invalid tile".to_vec());
    }
    let style = parts[0];
    let (Ok(z), Ok(x), Ok(y)) = (
        parts[1].parse::<u8>(),
        parts[2].parse::<u32>(),
        parts[3].parse::<u32>(),
    ) else {
        return respond(400, "text/plain; charset=utf-8", b"Invalid coords".to_vec());
    };
    if !matches!(style, "cn" | "voyager" | "clean-light" | "clean-dark") || z > 18 {
        return respond(400, "text/plain; charset=utf-8", b"Invalid tile".to_vec());
    }
    let limit = 1u32 << z;
    if x >= limit || y >= limit {
        return respond(400, "text/plain; charset=utf-8", b"Out of range".to_vec());
    }
    let key = (style.to_string(), z, x, y);
    if let Ok(guard) = tile_cache().lock()
        && let Some(cached) = guard.get(&key)
    {
        return tile_ok(cached.clone());
    }
    let sub_cn = ((x.wrapping_add(y)) & 3) + 1;
    let sub_carto = ['a', 'b', 'c', 'd'][((x.wrapping_add(y)) & 3) as usize];
    let primary = match style {
        "cn" => format!(
            "https://webrd0{sub_cn}.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=2&style=8&x={x}&y={y}&z={z}"
        ),
        "voyager" => {
            format!(
                "https://{sub_carto}.basemaps.cartocdn.com/rastertiles/voyager/{z}/{x}/{y}@2x.png"
            )
        }
        "clean-dark" => {
            format!("https://{sub_carto}.basemaps.cartocdn.com/dark_all/{z}/{x}/{y}@2x.png")
        }
        _ => format!("https://{sub_carto}.basemaps.cartocdn.com/light_all/{z}/{x}/{y}@2x.png"),
    };
    let Some(bytes) = fetch_tile_bytes(&primary) else {
        return respond(
            502,
            "text/plain; charset=utf-8",
            b"Tile unavailable".to_vec(),
        );
    };
    if let Ok(mut guard) = tile_cache().lock() {
        if guard.len() >= 256
            && let Some(oldest) = guard.keys().next().cloned()
        {
            guard.remove(&oldest);
        }
        guard.insert(key, bytes.clone());
    }
    tile_ok(bytes)
}

type ProxyCache = Mutex<BTreeMap<String, (String, Vec<u8>)>>;

fn openfreemap_cache() -> &'static ProxyCache {
    static CACHE: OnceLock<ProxyCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn openfreemap_proxy_response(
    route: &str,
    host: &str,
    enabled: bool,
) -> Response<std::io::Cursor<Vec<u8>>> {
    if !enabled {
        return respond(
            403,
            "text/plain; charset=utf-8",
            b"Online map proxy disabled".to_vec(),
        );
    }
    let Some(raw_rel) = route.strip_prefix("/api/map_proxy/openfreemap/") else {
        return respond(404, "text/plain; charset=utf-8", b"Not Found".to_vec());
    };
    if raw_rel.is_empty()
        || raw_rel.len() > 256
        || raw_rel.contains("..")
        || raw_rel.contains('\\')
        || raw_rel.contains('?')
        || raw_rel.contains('#')
        || raw_rel.contains('@')
        || raw_rel.contains("://")
        || raw_rel.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return respond(403, "text/plain; charset=utf-8", b"Forbidden".to_vec());
    }
    let allowed_prefix = raw_rel == "planet"
        || raw_rel.starts_with("styles/")
        || raw_rel.starts_with("planet/")
        || raw_rel.starts_with("tiles/")
        || raw_rel.starts_with("fonts/")
        || raw_rel.starts_with("sprites/")
        || raw_rel.starts_with("natural_earth/");
    if !allowed_prefix {
        return respond(403, "text/plain; charset=utf-8", b"Forbidden".to_vec());
    }
    let cache_key = format!("{host}|{raw_rel}");
    if let Ok(guard) = openfreemap_cache().lock()
        && let Some((ctype, cached)) = guard.get(&cache_key)
    {
        return proxy_ok(ctype, cached.clone());
    }
    let url = format!("https://tiles.openfreemap.org/{raw_rel}");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .max_redirects(0)
        .build()
        .new_agent();
    let Ok(mut resp) = agent
        .get(&url)
        .header("User-Agent", "boatmem-workbench/0.1")
        .call()
    else {
        return respond(
            502,
            "text/plain; charset=utf-8",
            b"Map upstream unavailable".to_vec(),
        );
    };
    let mut bytes = Vec::new();
    if resp
        .body_mut()
        .as_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return respond(502, "text/plain; charset=utf-8", b"Read error".to_vec());
    }
    let is_json =
        raw_rel == "planet" || raw_rel.starts_with("styles/") || raw_rel.ends_with(".json");
    let content_type = if is_json {
        if let Ok(text) = String::from_utf8(bytes.clone()) {
            let local_base = format!("http://{host}/api/map_proxy/openfreemap/");
            bytes = text
                .replace("https://tiles.openfreemap.org/", &local_base)
                .into_bytes();
        }
        "application/json; charset=utf-8"
    } else if raw_rel.ends_with(".pbf") || raw_rel.ends_with(".mvt") {
        "application/x-protobuf"
    } else if raw_rel.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    };
    if let Ok(mut guard) = openfreemap_cache().lock() {
        if guard.len() >= 512
            && let Some(oldest) = guard.keys().next().cloned()
        {
            guard.remove(&oldest);
        }
        guard.insert(cache_key, (content_type.to_string(), bytes.clone()));
    }
    proxy_ok(content_type, bytes)
}

fn proxy_ok(content_type: &str, body: Vec<u8>) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut response = Response::from_data(body)
        .with_status_code(StatusCode(200))
        .with_chunked_threshold(usize::MAX);
    for (key, value) in [
        ("Content-Type", content_type),
        ("Cache-Control", "private, max-age=3600"),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Security-Policy", "default-src 'none'; sandbox"),
    ] {
        response.add_header(Header::from_bytes(key, value).expect("valid header"));
    }
    response
}

fn tile_ok(body: Vec<u8>) -> Response<std::io::Cursor<Vec<u8>>> {
    let content_type = if body.starts_with(&[0xff, 0xd8]) {
        "image/jpeg"
    } else {
        "image/png"
    };
    respond(200, content_type, body)
}

fn range_not_satisfiable(total: u64) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut response = respond(
        416,
        "text/plain; charset=utf-8",
        b"Range Not Satisfiable".to_vec(),
    );
    response.add_header(
        Header::from_bytes("Content-Range", format!("bytes */{total}")).expect("valid header"),
    );
    response
}

#[cfg(unix)]
fn open_no_symlink(root: &Path, rel: &Path) -> std::result::Result<std::fs::File, u16> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    #[cfg(target_os = "macos")]
    const O_RDONLY: i32 = 0x0000;
    #[cfg(target_os = "macos")]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(target_os = "macos")]
    const O_DIRECTORY: i32 = 0x100000;
    #[cfg(target_os = "macos")]
    const O_CLOEXEC: i32 = 0x1000000;

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const O_RDONLY: i32 = 0x0;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const O_NOFOLLOW: i32 = 0x20000;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const O_DIRECTORY: i32 = 0x10000;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const O_CLOEXEC: i32 = 0x80000;

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_RDONLY: i32 = 0x0;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_NOFOLLOW: i32 = 0x8000;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_DIRECTORY: i32 = 0x4000;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const O_CLOEXEC: i32 = 0x80000;

    unsafe extern "C" {
        fn open(path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
        fn openat(dirfd: i32, path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
    }

    let c_root = CString::new(root.as_os_str().as_bytes()).map_err(|_| 403u16)?;
    let root_raw = unsafe { open(c_root.as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if root_raw < 0 {
        return Err(404);
    }
    let mut dir_fd = unsafe { OwnedFd::from_raw_fd(root_raw) };

    let parts: Vec<_> = rel
        .components()
        .map(|c| match c {
            Component::Normal(seg) => Ok(seg),
            _ => Err(403u16),
        })
        .collect::<std::result::Result<_, _>>()?;
    if parts.is_empty() {
        return Err(403);
    }
    for (idx, seg) in parts.iter().enumerate() {
        let c_seg = CString::new(seg.as_bytes()).map_err(|_| 403u16)?;
        let is_last = idx + 1 == parts.len();
        let flags = if is_last {
            O_RDONLY | O_NOFOLLOW | O_CLOEXEC
        } else {
            O_RDONLY | O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC
        };
        let next_raw = unsafe { openat(dir_fd.as_raw_fd(), c_seg.as_ptr(), flags) };
        if next_raw < 0 {
            let err = std::io::Error::last_os_error();
            return Err(if err.kind() == std::io::ErrorKind::NotFound {
                404
            } else {
                403
            });
        }
        let next_fd = unsafe { OwnedFd::from_raw_fd(next_raw) };
        if is_last {
            let file = std::fs::File::from(next_fd);
            let meta = file.metadata().map_err(|_| 404u16)?;
            if !meta.is_file() {
                return Err(403);
            }
            return Ok(file);
        }
        dir_fd = next_fd;
    }
    Err(403)
}

#[cfg(not(unix))]
fn open_no_symlink(root: &Path, rel: &Path) -> std::result::Result<std::fs::File, u16> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err(403);
        };
        cur.push(seg);
        let meta = std::fs::symlink_metadata(&cur).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                404u16
            } else {
                403u16
            }
        })?;
        if meta.file_type().is_symlink() {
            return Err(403);
        }
    }
    let resolved = std::fs::canonicalize(&cur).map_err(|_| 404u16)?;
    if !resolved.starts_with(root) {
        return Err(403);
    }
    let file = std::fs::File::open(&resolved).map_err(|_| 403u16)?;
    let meta = file.metadata().map_err(|_| 404u16)?;
    if !meta.is_file() {
        return Err(403);
    }
    Ok(file)
}

fn map_asset_response(
    route: &str,
    head_only: bool,
    range_header: Option<&str>,
    root: Option<&Path>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    const MAX_ASSET_SLICE: u64 = 16 * 1024 * 1024;
    let Some(root) = root else {
        return respond(
            404,
            "text/plain; charset=utf-8",
            b"Offline map assets not configured".to_vec(),
        );
    };
    let raw_rel = route
        .strip_prefix("/api/map_assets/")
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    let Ok(decoded) = percent_encoding::percent_decode_str(raw_rel).decode_utf8() else {
        return respond(400, "text/plain; charset=utf-8", b"Invalid path".to_vec());
    };
    if decoded.is_empty() || decoded.contains('\0') || decoded.contains('\\') {
        return respond(400, "text/plain; charset=utf-8", b"Invalid path".to_vec());
    }
    let rel = Path::new(decoded.as_ref());
    if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return respond(403, "text/plain; charset=utf-8", b"Forbidden".to_vec());
    }
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let Some(content_type) = (match ext.as_deref() {
        Some("js") | Some("mjs") => Some("text/javascript; charset=utf-8"),
        Some("css") => Some("text/css; charset=utf-8"),
        Some("json") => Some("application/json; charset=utf-8"),
        Some("pbf") => Some("application/x-protobuf"),
        Some("pmtiles") => Some("application/octet-stream"),
        Some("png") => Some("image/png"),
        _ => None,
    }) else {
        return respond(403, "text/plain; charset=utf-8", b"Forbidden".to_vec());
    };
    let mut file = match open_no_symlink(root, rel) {
        Ok(file) => file,
        Err(404) => return respond(404, "text/plain; charset=utf-8", b"Not Found".to_vec()),
        Err(_) => return respond(403, "text/plain; charset=utf-8", b"Forbidden".to_vec()),
    };
    let Ok(meta) = file.metadata() else {
        return respond(404, "text/plain; charset=utf-8", b"Not Found".to_vec());
    };
    let total = meta.len();
    let mut status = 200u16;
    let mut start = 0u64;
    let mut end = total.saturating_sub(1);
    if let Some(raw_range) = range_header {
        let Some(spec) = raw_range.trim().strip_prefix("bytes=") else {
            return range_not_satisfiable(total);
        };
        if spec.contains(',') {
            return range_not_satisfiable(total);
        }
        if let Some((a, b)) = spec.split_once('-')
            && let Ok(parsed_start) = a.trim().parse::<u64>()
        {
            let parsed_end = if b.trim().is_empty() {
                total.saturating_sub(1)
            } else if let Ok(v) = b.trim().parse::<u64>() {
                v.min(total.saturating_sub(1))
            } else {
                return range_not_satisfiable(total);
            };
            if parsed_start >= total || parsed_end < parsed_start {
                return range_not_satisfiable(total);
            }
            start = parsed_start;
            end = parsed_end;
            status = 206;
        } else {
            return range_not_satisfiable(total);
        }
    }
    let len = if total == 0 { 0 } else { end - start + 1 };
    if len > MAX_ASSET_SLICE {
        return respond(
            413,
            "text/plain; charset=utf-8",
            b"Requested asset slice exceeds limit".to_vec(),
        );
    }
    let body = if head_only || len == 0 {
        Vec::new()
    } else {
        if file.seek(SeekFrom::Start(start)).is_err() {
            return respond(500, "text/plain; charset=utf-8", b"Read error".to_vec());
        }
        let mut buf = vec![0u8; len as usize];
        if file.read_exact(&mut buf).is_err() {
            return respond(500, "text/plain; charset=utf-8", b"Read error".to_vec());
        }
        buf
    };
    let mut response = Response::from_data(body)
        .with_status_code(StatusCode(status))
        .with_chunked_threshold(usize::MAX);
    response.add_header(Header::from_bytes("Content-Type", content_type).expect("valid header"));
    response.add_header(Header::from_bytes("Accept-Ranges", "bytes").expect("valid header"));
    response.add_header(
        Header::from_bytes("Cache-Control", "private, max-age=3600").expect("valid header"),
    );
    response
        .add_header(Header::from_bytes("X-Content-Type-Options", "nosniff").expect("valid header"));
    response.add_header(
        Header::from_bytes("Content-Security-Policy", "default-src 'none'; sandbox")
            .expect("valid header"),
    );
    if status == 206 {
        response.add_header(
            Header::from_bytes("Content-Range", format!("bytes {start}-{end}/{total}"))
                .expect("valid header"),
        );
    } else if head_only {
        response.add_header(
            Header::from_bytes("Content-Length", total.to_string()).expect("valid header"),
        );
    }
    response
}

fn respond(status: u16, content_type: &str, body: Vec<u8>) -> Response<std::io::Cursor<Vec<u8>>> {
    respond_with_csp(status, content_type, body, false)
}

fn respond_with_csp(
    status: u16,
    content_type: &str,
    body: Vec<u8>,
    allow_local_map_workers: bool,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let csp = if allow_local_map_workers {
        "default-src 'none'; script-src 'self' blob:; worker-src 'self' blob:; child-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"
    } else {
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"
    };
    let mut response = Response::from_data(body)
        .with_status_code(StatusCode(status))
        .with_chunked_threshold(usize::MAX);
    for (key, value) in [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Security-Policy", csp),
    ] {
        response.add_header(Header::from_bytes(key, value).expect("valid response header"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_and_denied_tiles_have_the_same_security_headers() {
        let body = vec![0x89, b'P', b'N', b'G'];
        tile_cache()
            .lock()
            .unwrap()
            .insert(("clean-light".into(), 0, 0, 0), body);
        for prefix in ["/api/tile", "/api/map_tile"] {
            let route = format!("{prefix}/clean-light/0/0/0");
            for (enabled, status) in [(false, 403), (true, 200)] {
                let response = map_tile_response(&route, enabled);
                assert_eq!(response.status_code(), StatusCode(status));
                for key in [
                    "Content-Security-Policy",
                    "Cache-Control",
                    "X-Content-Type-Options",
                ] {
                    assert!(response.headers().iter().any(|h| h.field.equiv(key)));
                }
            }
        }
    }

    #[test]
    fn map_assets_supports_range_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("boatmem-map-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.pmtiles");
        std::fs::write(&file, b"0123456789abcdef").unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();

        let partial = map_asset_response(
            "/api/map_assets/sample.pmtiles",
            false,
            Some("bytes=2-5"),
            Some(&root),
        );
        assert_eq!(partial.status_code(), StatusCode(206));
        assert!(
            partial
                .headers()
                .iter()
                .any(|h| { h.field.equiv("Content-Range") && h.value.as_str() == "bytes 2-5/16" })
        );
        assert!(partial.headers().iter().any(|h| {
            h.field.equiv("Content-Security-Policy")
                && h.value.as_str() == "default-src 'none'; sandbox"
        }));

        let bad_range = map_asset_response(
            "/api/map_assets/sample.pmtiles",
            false,
            Some("bytes=99-120"),
            Some(&root),
        );
        assert_eq!(bad_range.status_code(), StatusCode(416));
        assert!(
            bad_range
                .headers()
                .iter()
                .any(|h| h.field.equiv("Content-Range") && h.value.as_str() == "bytes */16")
        );

        let multi_range = map_asset_response(
            "/api/map_assets/sample.pmtiles",
            false,
            Some("bytes=0-1,2-3"),
            Some(&root),
        );
        assert_eq!(multi_range.status_code(), StatusCode(416));

        std::fs::write(dir.join("vector.svg"), b"<svg/>").unwrap();
        let svg_denied = map_asset_response("/api/map_assets/vector.svg", false, None, Some(&root));
        assert_eq!(svg_denied.status_code(), StatusCode(403));

        #[cfg(unix)]
        {
            let link = dir.join("alias.pmtiles");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            let sym_denied =
                map_asset_response("/api/map_assets/alias.pmtiles", false, None, Some(&root));
            assert_eq!(sym_denied.status_code(), StatusCode(403));
        }

        let denied = map_asset_response("/api/map_assets/../etc/passwd", false, None, Some(&root));
        assert_eq!(denied.status_code(), StatusCode(403));

        let unconfigured = map_asset_response("/api/map_assets/sample.pmtiles", false, None, None);
        assert_eq!(unconfigured.status_code(), StatusCode(404));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn openfreemap_proxy_enforces_enable_flag_and_allowlist() {
        assert_eq!(
            openfreemap_proxy_response(
                "/api/map_proxy/openfreemap/styles/positron",
                "127.0.0.1:18421",
                false
            )
            .status_code(),
            StatusCode(403)
        );
        assert_eq!(
            openfreemap_proxy_response(
                "/api/map_proxy/openfreemap/../secret",
                "127.0.0.1:18421",
                true
            )
            .status_code(),
            StatusCode(403)
        );
        assert_eq!(
            openfreemap_proxy_response(
                "/api/map_proxy/openfreemap/admin/keys",
                "127.0.0.1:18421",
                true
            )
            .status_code(),
            StatusCode(403)
        );
    }
}

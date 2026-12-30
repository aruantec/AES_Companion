//! The phone page has its own HTTP worker so restarting a game or saturating
//! the WebRTC workers doesn't interrupt a browser refresh.
use super::*;
use axum::{
    extract::{ConnectInfo, connect_info::Connected},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    serve::IncomingStream,
};

pub(super) static NAME: LazyLock<Option<String>> = LazyLock::new(|| {
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok()?;
    let label = name.split('.').next()?;
    (!label.is_empty() && label.len() <= 63
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then(|| format!("{}.local:{PORT}", label.to_ascii_lowercase()))
});
static INSTANCE: LazyLock<Option<String>> = LazyLock::new(|| key().ok());
static WEB: OnceLock<Runtime> = OnceLock::new();

#[derive(Clone, Copy)]
pub(super) struct Endpoint {
    pub(super) local: Option<SocketAddr>,
    pub(super) peer: IpAddr,
}
impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for Endpoint {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Self { local: stream.io().local_addr().ok(), peer: stream.remote_addr().ip() }
    }
}

pub(super) fn neighbour(peer: IpAddr, local: IpAddr) -> bool {
    match (peer, local) {
        (IpAddr::V4(p), IpAddr::V4(l)) => {
            (p.is_private() || p.is_link_local()) && (l.is_private() || l.is_link_local())
                || p.is_loopback() && l.is_loopback()
        }
        (IpAddr::V6(p), IpAddr::V6(l)) => {
            p.is_loopback() || p.is_unicast_link_local() || p.is_unique_local()
                || p.segments()[..4] == l.segments()[..4]
        }
        _ => false,
    }
}

async fn local_only(
    ConnectInfo(endpoint): ConnectInfo<Endpoint>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let Some(local) = endpoint.local else { return StatusCode::FORBIDDEN.into_response() };
    let host = request.headers().get("host").and_then(|h| h.to_str().ok());
    let app = local.port() == app_tls::PORT;
    if !neighbour(endpoint.peer, local.ip())
        || !host.is_some_and(|h| h == local.to_string() || (!app && NAME.as_deref() == Some(h)))
        || (app && matches!(request.uri().path(), "/home" | "/claim" | "/hello"))
        || (!app && request.uri().path() == "/sw.js")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let public = app && request.method() == axum::http::Method::GET
        && request.uri().query().is_none() && !request.headers().contains_key("authorization")
        && matches!(request.uri().path(), "/" | "/sw.js" | "/manifest.webmanifest"
            | "/icon.png" | "/icon-192.png" | "/apple-touch-icon.png");
    let mut reply = next.run(request).await;
    if !app {
        reply.headers_mut().insert("connection", axum::http::HeaderValue::from_static("close"));
    }
    let policy = if public { "no-cache" } else { "no-store" };
    reply.headers_mut().insert("cache-control", axum::http::HeaderValue::from_static(policy));
    reply.headers_mut().insert("x-content-type-options", axum::http::HeaderValue::from_static("nosniff"));
    reply
}

pub(super) struct Listener {
    tasks: Vec<tokio::task::JoinHandle<()>>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
pub(super) struct Transfer {
    ticket: String,
    secret: String,
    pub(super) expires: Instant,
}
pub(super) fn web_runtime() -> Result<&'static Runtime, String> {
    if WEB.get().is_none() {
        let web = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("aes-phone-page")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let _ = WEB.set(web);
    }
    Ok(WEB.get().unwrap())
}

static WORKER: LazyLock<String> = LazyLock::new(|| {
    let source = include_str!("../web/sw.js");
    let digest = Sha256::new()
        .chain_update(&PAGE.1)
        .chain_update(include_str!("../web/manifest.webmanifest"))
        .chain_update(include_bytes!("../web/icon.png"))
        .chain_update(include_bytes!("../web/icon-192.png"))
        .chain_update(include_bytes!("../web/apple-touch-icon.png"))
        .chain_update(source)
        .finalize();
    let version: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    source.replace("__AES_VERSION__", &version)
});

pub(super) fn router() -> Router {
    Router::new()
        .route("/", get(page))
        .route("/sw.js", get(|| async {
            ([("Content-Type", "text/javascript; charset=utf-8")], WORKER.as_str())
        }))
        .route("/icon.png", get(|| async { png(include_bytes!("../web/icon.png")) }))
        .route("/icon-192.png", get(|| async { png(include_bytes!("../web/icon-192.png")) }))
        .route("/apple-touch-icon.png", get(|| async {
            png(include_bytes!("../web/apple-touch-icon.png"))
        }))
        .route("/manifest.webmanifest", get(|| async {
            ([("Content-Type", "application/manifest+json")], include_str!("../web/manifest.webmanifest"))
        }))
        .route("/hello", get(hello))
        .route("/home", post(home))
        .route("/claim", post(claim))
        .route("/pair", post(pair))
        .route("/resume", post(resume))
        .route("/library", post(crate::control::library))
        .route("/forget", post(remove))
        .layer(DefaultBodyLimit::max(65536))
        .layer(middleware::from_fn(local_only))
}

impl Lan {
    pub(super) fn listen(&mut self) -> Result<(), String> {
        if self.listener.as_ref().is_some_and(|s| !s.tasks[0].is_finished()) {
            return Ok(());
        }
        self.listener = None;
        let rt = web_runtime()?;
        let _guard = rt.enter();
        let app = router();
        let serve = |listener: TcpListener| -> std::io::Result<_> {
            listener.set_nonblocking(true)?;
            let socket = tokio::net::TcpListener::from_std(listener)?;
            let service = app.clone().into_make_service_with_connect_info::<Endpoint>();
            Ok(rt.spawn(async move {
                let _ = axum::serve(socket, service).await;
            }))
        };
        let v4 = TcpListener::bind(("0.0.0.0", PORT)).and_then(serve)
            .map_err(|e| format!("Could not open Remote Play on port {PORT}. {e}"))?;
        let mut tasks = vec![v4];
        if let Ok(v6) = TcpListener::bind(("::", PORT)).and_then(serve) {
            tasks.push(v6);
        }
        self.listener = Some(Listener { tasks });
        self.error = None;
        if let Some(log) = LOG.get() {
            log("Remote Play phone page listening on port 47111.");
        }
        Ok(())
    }
}

fn png(data: &'static [u8]) -> impl IntoResponse {
    ([("Content-Type", "image/png")], data)
}

async fn hello() -> impl IntoResponse {
    ([("Access-Control-Allow-Origin", "*")], Json(serde_json::json!({"id":INSTANCE.as_ref()})))
}

// localStorage is origin-specific. Only a paired phone can request a move.
// The fragment carries a single-use ticket, never the saved pairing key.
async fn home(headers: HeaderMap) -> Reply {
    let secret = credential(&headers)?;
    let ticket = key().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let mut lan = LAN.lock().unwrap();
    let id = digest(secret);
    if !lan.phones.iter().any(|p| p.digest == id) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    lan.transfer = Some(Transfer {
        ticket: ticket.clone(),
        secret: secret.to_owned(),
        expires: Instant::now() + Duration::from_secs(20),
    });
    Ok(Json(serde_json::json!({"name":NAME.as_ref(), "id":INSTANCE.as_ref(), "ticket":ticket})))
}

async fn claim(headers: HeaderMap) -> Reply {
    let ticket = credential(&headers)?;
    if headers.get("host").and_then(|h| h.to_str().ok()) != NAME.as_deref() {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut lan = LAN.lock().unwrap();
    let transfer = lan.transfer.as_ref()
        .filter(|t| t.expires > Instant::now() && t.ticket == ticket)
        .ok_or(StatusCode::GONE)?;
    let id = digest(&transfer.secret);
    let response = serde_json::json!({"id":id[..4].to_uppercase(), "key":transfer.secret});
    lan.transfer = None;
    Ok(Json(response))
}


//! Pairing outlives WebRTC. The LAN listener owns invitations, while HOST
//! holds only the current media and input channels. Lock LAN before HOST.
use super::*;
use axum::extract::ConnectInfo;
#[path = "phone.rs"]
mod phone;
#[path = "app_tls.rs"]
mod app_tls;
use phone::{Endpoint, Listener, Transfer};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{net::SocketAddr, path::PathBuf, sync::LazyLock};
use tokio::sync::oneshot;

const PORT: u16 = 47111;

// Keep the controls and reconnect loop in the initial response, even if AES
// restarts between requests. Hash exactly the script text the browser parses.
static PAGE: LazyLock<(String, String)> = LazyLock::new(|| {
    let script = concat!(
        include_str!("../web/library.js"), "\n",
        include_str!("../web/screen.js"), "\n",
        include_str!("../web/pwa.js"), "\n",
        include_str!("../web/phone.js"),
    ).replace("\r\n", "\n");
    let hash = STANDARD.encode(Sha256::digest(script.as_bytes()));
    let probe = phone::NAME.as_ref().map(|n| format!(" http://{n}")).unwrap_or_default();
    let policy = format!(
        "default-src 'none'; script-src 'sha256-{hash}'; style-src 'unsafe-inline'; \
         connect-src 'self'{probe}; img-src 'self' blob:; manifest-src 'self'; worker-src 'self'; media-src blob:; frame-ancestors 'none'"
    );
    let html = HTML.replace("/* library styles */", include_str!("../web/library.css")).replace(r#"<script src="/phone.js"></script>"#, &format!("<script>{script}</script>"));
    (policy, html)
});

async fn page() -> impl axum::response::IntoResponse {
    (
        [
            ("Cache-Control", "no-store"),
            ("Referrer-Policy", "no-referrer"),
            ("X-Frame-Options", "DENY"),
            ("Content-Security-Policy", PAGE.0.as_str()),
        ],
        Html(PAGE.1.as_str()),
    )
}
static LAN: LazyLock<Mutex<Lan>> = LazyLock::new(Default::default);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Phone {
    name: String,
    digest: String,
    #[serde(default)]
    app: bool,
}
struct Invite {
    token: String,
    app: Option<AppSetup>,
    attempts: u8,
    code: Arc<QrCode>,
    expires: Instant,
    pending: Option<(String, oneshot::Sender<String>)>,
}
#[derive(Default)]
struct Lan {
    file: Option<PathBuf>,
    phones: Vec<Phone>,
    listener: Option<Listener>,
    app_server: Option<app_tls::Server>,
    transfer: Option<Transfer>,
    invite: Option<Invite>,
    error: Option<String>,
    paused: Option<String>,
}

fn key() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn digest(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Lan {
    fn save(&mut self, devices: Vec<Phone>) -> Result<(), String> {
        let file = self
            .file
            .as_ref()
            .ok_or("Cannot access the AES settings folder.")?;
        let temp = file.with_extension("json.tmp");
        let body = serde_json::to_vec(&devices).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(file.parent().unwrap())
            .and_then(|_| std::fs::write(&temp, body))
            .and_then(|_| std::fs::rename(&temp, file))
            .map_err(|e| format!("Could not save paired phones. {e}"))?;
        self.phones = devices;
        Ok(())
    }
    fn close_idle(&mut self) {
        if !self.phones.iter().any(|p| !p.app) && !self.invite.as_ref().is_some_and(|i| i.app.is_none()) {
            self.listener = None;
            self.transfer = None;
        }
        if !self.phones.iter().any(|p| p.app) && !self.invite.as_ref().is_some_and(|i| i.app.is_some()) {
            self.app_server = None;
        }
    }
    fn restore(&mut self) -> Result<(), String> {
        let browser = if self.phones.iter().any(|p| !p.app) { self.listen() } else { Ok(()) };
        if self.phones.iter().any(|p| p.app) {
            self.listen_app(false).map_err(|e| e.to_string())?;
        }
        browser?;
        self.error = None;
        Ok(())
    }
    fn remove(&mut self, id: &str) -> Result<(), String> {
        let mut next = self.phones.clone();
        next.retain(|d| d.digest != id);
        if next.len() == self.phones.len() {
            return Ok(());
        }
        self.save(next)?;
        self.transfer = None;
        let mut host = HOST.lock().unwrap();
        if host.as_ref().is_some_and(|link| link.phone == id) {
            stop(&mut host);
        }
        self.close_idle();
        Ok(())
    }
}

fn local_ip() -> Result<IpAddr, String> {
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    socket
        .connect("192.0.2.1:80")
        .map_err(|_| "Connect this PC to your local network.")?;
    let ip = socket.local_addr().map_err(|e| e.to_string())?.ip();
    if !matches!(ip, IpAddr::V4(v) if v.is_private()||v.is_link_local()) {
        return Err("Connect this PC to a private Wi-Fi or Ethernet network.".into());
    }
    Ok(ip)
}
fn runtime() -> Result<&'static Runtime, String> {
    if RUNTIME.get().is_none() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("aes-link")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.spawn(async {
            let mut delay = Duration::from_millis(1500);
            loop {
                tokio::time::sleep(delay).await;
                let mut lan = LAN.lock().unwrap();
                delay = Duration::from_secs(10);
                if lan.transfer.as_ref().is_some_and(|t| t.expires <= Instant::now()) {
                    lan.transfer = None;
                }
                if !lan.phones.is_empty()
                    && lan.invite.is_none()
                    && !streaming()
                    && let Err(e) = lan.restore()
                {
                    lan.error = Some(e);
                    delay = Duration::from_millis(1500);
                }
            }
        });
        let _ = RUNTIME.set(rt);
    }
    Ok(RUNTIME.get().unwrap())
}

pub fn init(folder: Option<PathBuf>) {
    let mut lan = LAN.lock().unwrap();
    let Some(folder) = folder else { return };
    let file = folder.join("Settings").join("RemotePhones.json");
    lan.file = Some(file.clone());
    let saved = match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice::<Vec<Phone>>(&bytes).map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    };
    match saved {
        Ok(mut devices) => {
            devices.retain(|d| {
                d.digest.len() == 64 && d.digest.bytes().all(|c| c.is_ascii_hexdigit())
            });
            lan.phones = devices;
        }
        Err(e) => {
            lan.file = None;
            lan.error = Some(format!("Cannot load paired phones. {e}"));
            return;
        }
    }
    if !lan.phones.is_empty()
        && let Err(e) = runtime().and_then(|_| lan.restore())
    {
        lan.error = Some(e);
    }
}

pub fn url(id: &str) -> Option<String> {
    let lan = LAN.lock().unwrap();
    if lan.phones.iter().any(|p| p.digest == id && p.app) {
        return lan.app_server.as_ref().map(app_tls::Server::url);
    }
    lan
        .listener
        .as_ref()
        .and_then(|_| local_ip().ok())
        .map(|ip| format!("http://{ip}:{PORT}/"))
}
pub fn phones() -> Vec<(String, String)> {
    LAN.lock()
        .unwrap()
        .phones
        .iter()
        .map(|p| (p.digest.clone(), p.name.clone()))
        .collect()
}
pub fn status() -> Option<Status> {
    let lan = LAN.lock().unwrap();
    if let Some(inv) = &lan.invite {
        return Some(match &inv.pending {
            Some((name, _)) => Status::Approval(name.clone()),
            None => Status::Pairing {
                code: inv.code.clone(),
                expires: inv.expires,
                app: inv.app.clone(),
            },
        });
    }
    if let Some(link) = HOST.lock().unwrap().as_ref()
        && link.current()
    {
        return Some(link.status.lock().unwrap().clone());
    }
    if !lan.phones.is_empty() && (lan.listener.is_some() || lan.app_server.is_some()) {
        return Some(Status::Saved);
    }
    lan.error.clone().map(Status::Error)
}
fn stop(host: &mut Option<Arc<Link>>) {
    LIVE.store(false, Release);
    if let Some(old) = host.take() {
        old.done.send_replace(true);
    }
    HEARD_UNTIL.store(0, Relaxed);
}
pub fn disconnect() {
    let mut lan = LAN.lock().unwrap();
    let mut host = HOST.lock().unwrap();
    lan.paused = host.as_ref().map(|l| l.phone.clone());
    stop(&mut host);
}
pub fn shutdown() {
    disconnect();
    let mut lan = LAN.lock().unwrap();
    lan.invite = None;
    lan.listener = None;
    lan.app_server = None;
    lan.transfer = None;
}
pub fn forget(id: &str) -> Result<(), String> {
    LAN.lock().unwrap().remove(id)
}
pub fn cancel_invite() {
    let mut lan = LAN.lock().unwrap();
    lan.invite = None;
    lan.close_idle();
}
pub fn invite() -> Result<(), String> {
    begin_invite(false)
}
pub fn invite_app() -> Result<(), String> {
    begin_invite(true)
}
fn begin_invite(install: bool) -> Result<(), String> {
    let mut lan = LAN.lock().unwrap();
    if HOST.lock().unwrap().as_ref().is_some_and(|h| h.current()) {
        return Ok(());
    }
    runtime()?;
    let ip = local_ip()?;
    let token = key()?;
    let app = if install {
        lan.listen_app(true).map_err(|e| e.to_string())?
    } else {
        lan.listen()?;
        None
    };
    let url = match &app {
        Some(setup) => setup.address.clone(),
        None => format!("http://{ip}:{PORT}/#pair={token}"),
    };
    let code = QrCode::encode_text(&url, QrCodeEcc::Medium).map_err(|e| e.to_string())?;
    let expires = Instant::now() + if install { Duration::from_secs(600) } else { EXPIRY };
    lan.invite = Some(Invite {
        token,
        app,
        attempts: 5,
        code: Arc::new(code),
        expires,
        pending: None,
    });
    lan.close_idle();
    runtime()?.spawn(async move {
        tokio::time::sleep_until(expires.into()).await;
        let mut lan = LAN.lock().unwrap();
        if lan.invite.as_ref().is_some_and(|i| i.expires == expires) {
            lan.invite = None;
            lan.close_idle();
        }
    });
    Ok(())
}
pub fn approve() -> Result<(), String> {
    let mut lan = LAN.lock().unwrap();
    let Some(inv) = lan.invite.as_ref() else {
        return Ok(());
    };
    let Some((name, reply)) = &inv.pending else {
        return Ok(());
    };
    if reply.is_closed() || Instant::now() >= inv.expires {
        return Err("Request expired. Try a new code.".into());
    }
    let secret = key()?;
    let app = inv.app.is_some();
    let mut phones = lan.phones.clone();
    phones.push(Phone {
        name: name.clone(),
        digest: phone_digest(&secret, app),
        app,
    });
    lan.save(phones)?;
    if let Some((_, reply)) = lan.invite.take().and_then(|i| i.pending) {
        let _ = reply.send(secret);
    }
    Ok(())
}

pub(super) fn authorized(headers: &HeaderMap, phone: &str) -> Result<bool, StatusCode> {
    Ok(device_id(headers)? == phone)
}

fn phone_digest(secret: &str, app: bool) -> String {
    if app { digest(&format!("app:{secret}")) } else { digest(secret) }
}
fn device_id(headers: &HeaderMap) -> Result<String, StatusCode> {
    Ok(phone_digest(bearer(headers)?, app_origin(headers)?))
}
// local_only has already matched Host against the accepting socket.
fn app_origin(headers: &HeaderMap) -> Result<bool, StatusCode> {
    let host = headers.get("host").and_then(|h| h.to_str().ok()).ok_or(StatusCode::FORBIDDEN)?;
    let app = host.rsplit_once(':').and_then(|(_, p)| p.parse().ok()) == Some(app_tls::PORT);
    let scheme = if app { "https" } else { "http" };
    if headers.get("origin").and_then(|h| h.to_str().ok())
        != Some(format!("{scheme}://{host}").as_str())
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(app)
}
fn credential(headers: &HeaderMap) -> Result<&str, StatusCode> {
    app_origin(headers)?;
    bearer(headers)
}
fn bearer(headers: &HeaderMap) -> Result<&str, StatusCode> {
    headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|k| k.len() == 64)
        .ok_or(StatusCode::UNAUTHORIZED)
}
#[derive(serde::Deserialize)]
struct Request {
    name: String,
    pin: Option<String>,
}
type Reply = Result<Json<serde_json::Value>, StatusCode>;
async fn pair(
    headers: HeaderMap,
    Json(req): Json<Request>,
) -> Reply {
    let app = app_origin(&headers)?;
    let name: String = req
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
        .take(26)
        .collect();
    let (tx, rx) = oneshot::channel();
    {
        let mut lan = LAN.lock().unwrap();
        let inv = lan
            .invite
            .as_mut()
            .filter(|inv| {
                inv.app.is_some() == app && inv.expires > Instant::now() && inv.pending.is_none()
            })
            .ok_or(StatusCode::GONE)?;
        if let Some(setup) = &inv.app {
            if req.pin.as_deref() != Some(&setup.pin) {
                inv.attempts -= 1;
                if inv.attempts == 0 {
                    lan.invite = None;
                    lan.close_idle();
                    return Err(StatusCode::GONE);
                }
                return Err(StatusCode::UNAUTHORIZED);
            }
        } else if bearer(&headers)? != inv.token {
            return Err(StatusCode::GONE);
        }
        inv.pending = Some((
            if name.trim().is_empty() {
                "Phone".into()
            } else {
                name
            },
            tx,
        ));
    }
    let secret = rx.await.map_err(|_| StatusCode::GONE)?;
    Ok(Json(
        serde_json::json!({"id":phone_digest(&secret, app)[..4].to_uppercase(),"key":secret}),
    ))
}
#[derive(serde::Deserialize)]
struct Offer {
    sdp: String,
    automatic: bool,
}
async fn resume(
    ConnectInfo(endpoint): ConnectInfo<Endpoint>,
    headers: HeaderMap,
    Json(req): Json<Offer>,
) -> Reply {
    let id = device_id(&headers)?;
    let address = match endpoint.local {
        Some(a) if a.is_ipv4() => a,
        _ => SocketAddr::new(local_ip().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?, PORT),
    };
    let rt = runtime().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let (link, name) = {
        let mut lan = LAN.lock().unwrap();
        let name = lan
            .phones
            .iter()
            .find(|p| p.digest == id)
            .ok_or(StatusCode::UNAUTHORIZED)?
            .name
            .clone();
        let mut host = HOST.lock().unwrap();
        if lan.invite.as_ref().is_some_and(|i| i.pending.is_some())
            || host.as_ref().is_some_and(|h| {
                h.current()
                    && (h.phone != id
                        || (req.automatic
                            && !h.background.load(Relaxed)
                            && h.input
                                .lock()
                                .unwrap()
                                .updated
                                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))))
            })
        {
            return Err(StatusCode::CONFLICT);
        }
        lan.invite = None;
        lan.close_idle();
        if req.automatic && lan.paused.as_ref() == Some(&id) {
            return Err(StatusCode::LOCKED);
        }
        lan.paused = None;
        stop(&mut host);
        let link = Link::new(address, name.clone(), id);
        *host = Some(link.clone());
        (link, name)
    };
    let peer = link.clone();
    match rt.spawn(async move {
        tokio::time::timeout(Duration::from_secs(12), rtc::answer(peer, name, req.sdp)).await
    }).await {
        Ok(Ok(Ok(sdp))) if link.current() => Ok(Json(serde_json::json!({"type":"answer","sdp":sdp}))),
        _ => {
            link.stop("Connection failed.");
            Err(StatusCode::BAD_REQUEST)
        }
    }
}
async fn remove(
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    let id = device_id(&headers)?;
    forget(&id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_keys_and_browser_keys_are_separate_and_check_the_actual_origin() {
        let mut h = HeaderMap::new();
        h.insert("host", "192.168.1.2:47112".parse().unwrap());
        h.insert("origin", "https://192.168.1.2:47112".parse().unwrap());
        let secret = key().unwrap();
        h.insert("authorization", format!("Bearer {secret}").parse().unwrap());
        let app = device_id(&h).unwrap();
        assert_eq!(app, phone_digest(&secret, true));
        h.insert("origin", "http://192.168.1.2:47112".parse().unwrap());
        assert_eq!(device_id(&h), Err(StatusCode::FORBIDDEN));
        h.insert("host", "192.168.1.2:47111".parse().unwrap());
        h.insert("origin", "http://192.168.1.2:47111".parse().unwrap());
        assert!(!authorized(&h, &app).unwrap());
        assert_eq!(device_id(&h).unwrap(), digest(&secret));
    }

    #[test]
    fn phone_boots_from_one_response_with_a_matching_script_hash() {
        let (policy, html) = &*PAGE;
        assert!(!html.contains("<script src="));
        let (_, script) = html.split_once("<script>").unwrap();
        let (script, _) = script.split_once("</script>").unwrap();
        assert!(script.contains("new RTCPeerConnection"));
        assert!(script.contains("serviceWorker.register('/sw.js'"));
        assert!(policy.contains("worker-src 'self'"));
        assert!(policy.contains(&format!("'sha256-{}'", STANDARD.encode(Sha256::digest(script)))));
    }

    #[test]
    fn closing_media_keeps_the_pairing_and_forget_revokes_it() {
        let path = std::env::temp_dir().join(format!("aes-test-{}.json", key().unwrap()));
        let mut lan = Lan {
            file: Some(path.clone()),
            ..Default::default()
        };
        let secret = key().unwrap();
        let id = digest(&secret);
        lan.save(vec![Phone {
            name: "Phone".into(),
            digest: id.clone(),
            app: false,
        }])
        .unwrap();
        let mut media = Some(Link::new(
            "127.0.0.1:47111".parse().unwrap(),
            "Phone".into(),
            id.clone(),
        ));
        stop(&mut media);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains(&secret));
        lan.phones = serde_json::from_str(&saved).unwrap();
        assert_eq!(lan.phones[0].digest, id);
        lan.remove(&id).unwrap();
        assert!(lan.phones.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[]");
        std::fs::remove_file(path).unwrap();
    }
}

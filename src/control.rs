//! Control messages only come from the live paired peer. HTTP is for cold
//! data (catalog and artwork) so it can't hold up pad events or video.
use super::*;
use axum::response::{IntoResponse, Response};
use std::collections::VecDeque;

#[derive(serde::Deserialize, Debug)]
pub struct Command {
    pub op: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub value: f32,
}

pub type Artwork = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;
struct Catalog {
    json: bytes::Bytes,
    art: Artwork,
}

#[derive(Default)]
pub(super) struct Bus {
    commands: Mutex<VecDeque<Command>>,
    pub(super) state: Mutex<String>,
    meter: AtomicBool,
    catalog: Mutex<Option<Catalog>>,
}

static WAKE: OnceLock<Box<dyn Fn() + Sync + Send>> = OnceLock::new();
pub fn set_waker(wake: impl Fn() + Sync + Send + 'static) {
    let _ = WAKE.set(Box::new(wake));
}

pub(super) fn wake() {
    if let Some(w) = WAKE.get() {
        w();
    }
}

impl Link {
    pub(super) fn command(&self, bytes: &[u8]) {
        if !self.current() || bytes.len() > 256 {
            return;
        }
        let Ok(cmd) = serde_json::from_slice::<Command>(bytes) else {
            return;
        };
        if !cmd.value.is_finite() || cmd.id.len() > 64 {
            return;
        }
        // Visibility transitions use the reliable ordered channel. A keyframe
        // request or a delayed gamepad packet must not wake a sleeping phone.
        if cmd.op == "background" {
            self.set_background(cmd.value > 0.);
            return;
        }
        if cmd.op == "spectrum" {
            self.bus.meter.store(cmd.value > 0., Relaxed);
            wake();
            return;
        }
        let mut queue = self.bus.commands.lock().unwrap();
        if queue.len() < 64 {
            queue.push_back(cmd);
            drop(queue);
            wake();
        }
    }
}

pub struct Client(Arc<Link>);
pub fn client() -> Option<Client> {
    if !streaming() {
        return None;
    }
    HOST.lock()
        .unwrap()
        .as_ref()
        .filter(|l| l.current())
        .cloned()
        .map(Client)
}
impl Client {
    pub fn commands(&self) -> VecDeque<Command> {
        std::mem::take(&mut *self.0.bus.commands.lock().unwrap())
    }
    pub fn wants_spectrum(&self) -> bool {
        self.0.bus.meter.load(Relaxed)
    }
    pub fn spectrum(&self, frame: [u8; 32]) {
        self.0.spectrum.send_replace(frame);
    }
    pub fn publish(&self, state: String) {
        *self.0.bus.state.lock().unwrap() = state;
    }
    pub fn needs_catalog(&self) -> bool {
        self.0.bus.catalog.lock().unwrap().is_none()
    }
    pub fn catalog(&self, data: Vec<u8>, art: Artwork) {
        *self.0.bus.catalog.lock().unwrap() = Some(Catalog {
            json: data.into(),
            art,
        });
    }
    pub fn video(&self, enabled: bool) {
        if VIDEO_ENABLED.swap(enabled, Relaxed) != enabled && enabled {
            self.0.force_idr.store(true, Relaxed);
        }
    }
    pub fn sends_video(&self) -> bool {
        VIDEO_ENABLED.load(Relaxed)
    }
}

pub fn send_video() -> bool {
    streaming() && VIDEO_ENABLED.load(Relaxed)
}
pub(super) static VIDEO_ENABLED: AtomicBool = AtomicBool::new(true);

#[derive(serde::Deserialize)]
pub(super) struct Item {
    id: String,
}
static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
pub(super) async fn library(
    headers: HeaderMap,
    Json(item): Json<Item>,
) -> Result<Response, StatusCode> {
    let Client(link) = client().ok_or(StatusCode::UNAUTHORIZED)?;
    if !pairing::authorized(&headers, &link.phone)? {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let source = {
        let catalog = link.bus.catalog.lock().unwrap();
        let data = catalog.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        if item.id.is_empty() {
            return Ok(([("Content-Type", "application/json")], data.json.clone()).into_response());
        }
        data.art.clone()
    };
    let slot = READERS
        .acquire()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if !link.current() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let bytes = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        source(&item.id)
    })
    .await
    .ok()
    .flatten()
    .ok_or(StatusCode::NOT_FOUND)?;
    Ok(([("Content-Type", "image/jpeg")], bytes).into_response())
}

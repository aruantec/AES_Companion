//! LAN Remote Play. The host supplies game textures, stereo output and its UI color.
//! No window, screen, microphone, system audio or keyboard access.
pub mod control;
mod gpu;
#[cfg(windows)]
mod hardware;
mod pairing;
mod rgba;
pub use rgba::{RgbaFeed, target_height};
static LOG: OnceLock<fn(&str)> = OnceLock::new();
pub fn set_diagnostics(log: fn(&str)) {
    let _ = LOG.set(log);
}
pub use pairing::{
    approve, cancel_invite, disconnect, forget, init, invite, invite_app, phones, shutdown, status, url,
};
mod rtc;
mod video;

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode},
    response::Html,
    routing::{get, post},
};
pub use gpu::Scanout;
use qrcodegen::{QrCode, QrCodeEcc};
use std::{
    net::{IpAddr, TcpListener, UdpSocket},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering::*},
    },
    time::{Duration, Instant},
};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
};

const EXPIRY: Duration = Duration::from_secs(120);
const HTML: &str = include_str!("../web/index.html");
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static HOST: Mutex<Option<Arc<Link>>> = Mutex::new(None);
static ROUTE: AtomicU32 = AtomicU32::new(1);
static PHONE_GAIN: AtomicU32 = AtomicU32::new(1f32.to_bits());
static GAME_GAIN: AtomicU32 = AtomicU32::new(1f32.to_bits());
static GAME_RUNNING: AtomicBool = AtomicBool::new(false);
static AUDIO_ACK: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
static HEARD_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn output(route: u8, phone: f32, game: f32, running: bool) {
    ROUTE.store(route.into(), Relaxed);
    PHONE_GAIN.store(phone.clamp(0.,1.).to_bits(), Relaxed);
    GAME_GAIN.store(game.clamp(0.,1.).to_bits(), Relaxed);
    GAME_RUNNING.store(running, Relaxed);
}
pub fn send_music() -> bool {
    streaming() && !GAME_RUNNING.load(Relaxed) && ROUTE.load(Relaxed) != 2
}
pub fn local_game_gain() -> f32 {
    if !streaming() { 1. } else if mute_local() { 0. } else { f32::from_bits(GAME_GAIN.load(Relaxed)) }
}
pub fn mute_local() -> bool {
    streaming()
        && ROUTE.load(Relaxed) == 0
        && (AUDIO_ACK.elapsed().as_millis() as u64) < HEARD_UNTIL.load(Relaxed)
}
static LIVE: AtomicBool = AtomicBool::new(false);
static ACCENT: AtomicU32 = AtomicU32::new(0x65d5ff);

#[derive(Clone)]
pub enum Status {
    Saved,
    Pairing { code: Arc<QrCode>, expires: Instant, app: Option<AppSetup> },
    Approval(String),
    Connecting(String),
    Connected(String),
    Error(String),
}
#[derive(Clone)]
pub struct AppSetup {
    pub pin: String,
    pub folder: std::path::PathBuf,
    pub address: String,
    pub fingerprint: String,
}
#[derive(Clone, Copy, Default)]
pub struct Pad {
    pub held: u16,
    pub sticks: [[f32; 2]; 2],
}
#[derive(Default)]
struct Input {
    updated: Option<Instant>,
    seq: Option<u32>,
    pad: Pad,
    taps: u16,
}
impl Input {
    fn receive(&mut self, data: &[u8]) {
        if data.len() != 11 {
            return;
        }
        let seq = u32::from_le_bytes(data[..4].try_into().unwrap());
        if self
            .seq
            .is_some_and(|last| (seq.wrapping_sub(last) as i32) <= 0)
        {
            return;
        }
        self.seq = Some(seq);
        // Browsers coalesce hidden timers. Allow a few missed background
        // acknowledgements while keeping rapid speaker fallback during play.
        let now = AUDIO_ACK.elapsed().as_millis() as u64;
        HEARD_UNTIL.store(match data[10] {
            1 => now + 350,
            3 => now + 4000,
            _ => 0,
        }, Relaxed);
        let held = u16::from_le_bytes([data[4], data[5]]);
        let axis = |i: usize| (data[i] as i8).max(-127) as f32 / 127.;
        self.taps |= held & !self.pad.held;
        self.pad = Pad {
            held,
            sticks: [[axis(6), axis(7)], [axis(8), axis(9)]],
        };
        self.updated = Some(Instant::now());
    }
    fn take(&mut self) -> Pad {
        if self
            .updated
            .is_none_or(|t| t.elapsed() > Duration::from_millis(240))
        {
            self.taps = 0;
            return Pad::default();
        }
        let mut pad = self.pad;
        pad.held |= std::mem::take(&mut self.taps);
        pad
    }
}
struct Picture {
    since: Instant,
    last: Option<Instant>,
}

impl Picture {
    fn new() -> Self {
        Self { since: Instant::now(), last: None }
    }
}

/// Keep pairing, transport and RTP sequence numbers across core changes.
/// A delayed GPU callback from the previous core cannot make this game live.
pub fn new_game() {
    if !streaming() { return; }
    let Some(link) = HOST.lock().unwrap().clone() else { return };
    *link.picture.lock().unwrap() = Picture::new();
    link.force_idr.store(true, Relaxed);
    link.quality_step.store(0, Relaxed);
    link.receiver_slow.store(false, Relaxed);
    link.missed.store(0, Relaxed);
    link.size.store(0, Relaxed);
}

struct Link {
    status: Mutex<Status>,
    bus: control::Bus,
    spectrum: watch::Sender<[u8; 32]>,
    phone: String,
    background: AtomicBool,
    address: std::net::SocketAddr,
    done: watch::Sender<bool>,
    input: Mutex<Input>,
    video: Mutex<Option<gpu::Frame>>,
    wake: std::sync::Condvar,
    produced: AtomicU32,
    audio: mpsc::Sender<[f32; 960]>,
    receivers: Mutex<Option<Receivers>>,
    picture: Mutex<Picture>,
    force_idr: AtomicBool,
    size: AtomicU32,
    quality_step: AtomicU32,
    missed: AtomicU32,
    receiver_slow: AtomicBool,
}
struct Receivers {
    audio: mpsc::Receiver<[f32; 960]>,
}
impl Link {
    fn set_background(&self, away: bool) {
        if self.background.swap(away, Relaxed) != away {
            let mut input = self.input.lock().unwrap();
            input.pad = Pad::default();
            input.taps = 0;
            // Do not immediately expire the foreground watchdog on wake.
            input.updated = Some(Instant::now());
        }
        if !away {
            self.force_idr.store(true, Relaxed);
        }
    }

    // Supersede queued work rather than keeping an older frame while the
    // encoder is busy. Drop mapped buffers outside the mailbox lock.
    fn enqueue(&self, frame: gpu::Frame) {
        if self.background.load(Relaxed) { return; }
        self.produced.fetch_add(1, Relaxed);
        let old = {
            let mut slot = self.video.lock().unwrap();
            if slot.as_ref().is_some_and(|f| f.stamp >= frame.stamp) {
                return;
            }
            slot.replace(frame)
        };
        self.wake.notify_one();
        if old.is_some() {
            self.missed.fetch_add(1, Relaxed);
        }
    }

    fn next_frame(&self) -> Option<gpu::Frame> {
        let mut slot = self.video.lock().unwrap();
        if slot.is_none() {
            slot = self
                .wake
                .wait_timeout(slot, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        slot.take()
    }

    fn current(&self) -> bool {
        !*self.done.borrow()
    }
    fn stop(&self, reason: &str) {
        let host = HOST.lock().unwrap();
        if self.current() && host.as_deref().is_some_and(|h| std::ptr::eq(h, self)) {
            LIVE.store(false, Release);
            *self.status.lock().unwrap() = Status::Error(reason.into());
            self.done.send_replace(true);
        }
    }
    fn connected(&self, name: String) -> bool {
        let host = HOST.lock().unwrap();
        if self.current() && host.as_deref().is_some_and(|h| std::ptr::eq(h, self)) {
            *self.status.lock().unwrap() = Status::Connected(name);
            HEARD_UNTIL.store(0, Relaxed);
            control::VIDEO_ENABLED.store(true, Relaxed);
            LIVE.store(true, Release);
            control::wake();
            true
        } else {
            false
        }
    }
}
pub fn active_phone() -> Option<String> {
    HOST.lock()
        .unwrap()
        .as_ref()
        .filter(|l| l.current())
        .map(|l| l.phone.clone())
}
pub fn streaming() -> bool {
    LIVE.load(Acquire)
}
pub fn accent(rgb: [u8; 3]) {
    ACCENT.store(u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]), Relaxed);
}
pub fn pad() -> Pad {
    if !streaming() {
        return Pad::default();
    }
    HOST.lock()
        .unwrap()
        .as_ref()
        .filter(|link| !link.background.load(Relaxed))
        .map(|link| link.input.lock().unwrap().take())
        .unwrap_or_default()
}

// Called from game and library output callbacks. Drop congestion instead of waiting.
#[derive(Default)]
pub struct SoundTap {
    phase: u64,
    next: usize,
    samples: Vec<f32>,
}
impl SoundTap {
    pub fn push<T: Copy>(
        &mut self,
        frames: &[T],
        rate: u32,
        channels: usize,
        convert: impl Fn(T) -> f32,
    ) {
        if !streaming() || ROUTE.load(Relaxed) == 2 || rate == 0 || channels == 0 {
            self.next = 0;
            self.phase = 0;
            return;
        }
        let Ok(host) = HOST.try_lock() else { return };
        let Some(link) = host.as_ref() else { return };
        let tx = link.audio.clone();
        drop(host);
        if self.samples.is_empty() {
            self.samples.resize(960, 0.)
        }
        for frame in frames.chunks_exact(channels) {
            self.phase += 48000;
            while self.phase >= rate as u64 {
                self.phase -= rate as u64;
                self.samples[self.next] = convert(frame[0]);
                self.samples[self.next + 1] = convert(frame[1.min(channels - 1)]);
                self.next += 2;
                if self.next == 960 {
                    if let Ok(slot) = tx.try_reserve() {
                        slot.send(self.samples[..].try_into().unwrap());
                    }
                    self.next = 0;
                }
            }
        }
    }
}
impl Link {
    fn new(address: std::net::SocketAddr, name: String, phone: String) -> Arc<Self> {
        let (done, _) = watch::channel(false);
        let (audio, sound) = mpsc::channel(4);
        Arc::new(Self {
            bus: control::Bus::default(),
            spectrum: watch::channel([0; 32]).0,
            status: Mutex::new(Status::Connecting(name)),
            phone,
            background: AtomicBool::new(false),
            address,
            done,
            input: Mutex::default(),
            video: Mutex::default(),
            wake: std::sync::Condvar::new(),
            produced: AtomicU32::new(0),
            audio,
            receivers: Mutex::new(Some(Receivers { audio: sound })),
            picture: Mutex::new(Picture::new()),
            force_idr: AtomicBool::new(true),
            size: AtomicU32::new(0),
            quality_step: AtomicU32::new(0),
            missed: AtomicU32::new(0),
            receiver_slow: AtomicBool::new(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_lock_releases_controls_without_ending_the_session() {
        let link = Link::new("127.0.0.1:47111".parse().unwrap(), "Test".into(), "id".into());
        link.input.lock().unwrap().receive(&[1, 0, 0, 0, 0, 64, 127, 0, 0, 0, 0]);
        link.command(br#"{"op":"background","value":1}"#);
        assert!(link.current() && link.background.load(Relaxed));
        let pad = link.input.lock().unwrap().take();
        assert_eq!(pad.held, 0);
        assert_eq!(pad.sticks, [[0.; 2]; 2]);
        link.force_idr.store(false, Relaxed);
        link.command(br#"{"op":"background","value":0}"#);
        assert!(link.current() && !link.background.load(Relaxed));
        assert!(link.force_idr.load(Relaxed));
    }

    #[test]
    fn taps_survive_a_frame_and_old_packets_cannot_restore_released_inputs() {
        let mut input = Input::default();
        input.receive(&[1, 0, 0, 0, 0, 64, 127, 129, 0, 0, 0]);
        input.receive(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        input.receive(&[1, 0, 0, 0, 0, 64, 127, 129, 0, 0, 0]);
        assert_eq!(input.take().held, 1 << 14);
        assert_eq!(input.take().held, 0);
        input.receive(&[3, 0, 0, 0, 0, 64, 127, 129, 0, 0, 0]);
        input.updated = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(input.take().held, 0);
    }
}

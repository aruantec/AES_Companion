use super::*;
use openh264::{
    OpenH264API,
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile,
        RateControlMode,
    },
    formats::YUVSlices,
};
use webrtc::{
    rtp::{packetizer::{Packetizer, new_packetizer}, sequence::new_random_sequencer},
    track::track_local::track_local_static_rtp::TrackLocalStaticRTP,
};

// Only judge work we were asked to do. A 24 or 30 Hz source is not
// evidence of congestion. Downshift quickly, probe higher quality slowly.
#[derive(Default)]
struct Adaptation {
    start: Option<Instant>,
    frames: u32,
    late: u32,
    pressure: u32,
    clear: u32,
}

impl Adaptation {
    fn observe(&mut self, link: &Link, frame: Instant, work: Duration, failed: bool) {
        let now = Instant::now();
        if link.background.load(Relaxed) {
            *self = Self::default();
            link.missed.store(0, Relaxed);
            link.receiver_slow.store(false, Relaxed);
            return;
        }
        let start = *self.start.get_or_insert(now);
        self.frames += 1;
        if failed
            || work > Duration::from_millis(16)
            || now.duration_since(frame) > Duration::from_millis(40)
        {
            self.late += 1;
        }
        if now.duration_since(start) < Duration::from_secs(1) {
            return;
        }
        let missed = link.missed.swap(0, Relaxed);
        let slow = link.receiver_slow.swap(false, Relaxed);
        let bad = missed + self.late;
        let total = self.frames + missed;
        let before = link.quality_step.load(Relaxed);
        let step = self.decide(before, total, bad, slow);
        if step != before {
            link.quality_step.store(step, Relaxed);
            link.force_idr.store(true, Relaxed);
        }
        self.frames = 0;
        self.late = 0;
        self.start = Some(now);
    }

    fn decide(&mut self, step: u32, total: u32, bad: u32, slow: bool) -> u32 {
        if slow || (bad >= 3 && bad * 6 >= total) {
            self.pressure += 1;
            self.clear = 0;
            if self.pressure >= 2 || (bad >= 6 && bad * 2 >= total) {
                self.pressure = 0;
                return (step + 1).min(3);
            }
        } else {
            self.pressure = 0;
            if total >= 10 && bad * 20 <= total {
                self.clear += 1;
                if self.clear >= 12 {
                    self.clear = 0;
                    return step.saturating_sub(1);
                }
            } else {
                self.clear = 0
            }
        }
        step
    }
}

struct Codec {
    size: [u32; 2],
    bps: u32,
    #[cfg(windows)]
    hardware: Option<super::hardware::Hardware>,
    soft: Option<Encoder>,
}
impl Codec {
    fn new(size: [u32; 2], hardware: bool) -> Self {
        let bps = match size[1] {
            ..=360 => 2_000_000,
            ..=540 => 4_000_000,
            ..=720 => 7_500_000,
            _ => 14_000_000,
        };
        #[cfg(not(windows))]
        let _ = hardware;
        Self {
            size,
            bps,
            soft: None,
            #[cfg(windows)]
            hardware: hardware
                .then(|| super::hardware::Hardware::new(size, bps))
                .flatten(),
        }
    }
    fn encode(&mut self, data: &[u8], key: bool) -> Option<Vec<u8>> {
        #[cfg(windows)]
        if let Some(hw) = &mut self.hardware {
            match hw.encode(data, key) {
                Ok(bytes) => return Some(bytes),
                Err(e) => {
                    eprintln!("Remote Play: switching to OpenH264 ({e})");
                    self.hardware = None;
                }
            }
        }
        if self.soft.is_none() {
            let cfg = EncoderConfig::new()
                .bitrate(BitRate::from_bps(self.bps))
                .max_frame_rate(FrameRate::from_hz(60.))
                .profile(Profile::Baseline)
                .complexity(Complexity::Low)
                .num_threads(
                    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 3))
                        as _,
                )
                .rate_control_mode(RateControlMode::Bitrate)
                .skip_frames(true)
                .intra_frame_period(IntraFramePeriod::from_num_frames(60));
            self.soft = Some(Encoder::with_api_config(OpenH264API::from_source(), cfg).ok()?);
        }
        let enc = self.soft.as_mut()?;
        if key {
            enc.force_intra_frame()
        }
        let [w, h] = self.size.map(|v| v as usize);
        let (y, c) = data.split_at(w * h);
        let (u, v) = c.split_at(w * h / 4);
        let yuv = YUVSlices::new((y, u, v), (w, h), (w, w / 2, w / 2));
        Some(enc.encode(&yuv).ok()?.to_vec())
    }
}
// A sample duration advances the *next* RTP frame. Instead, advance before
// packetizing, using elapsed capture time across skips, menus and core swaps.
// Absolute ticks avoid accumulating rounding drift at fractional frame rates.
#[derive(Default)]
struct CaptureClock {
    origin: Option<Instant>,
    ticks: u64,
}

impl CaptureClock {
    fn advance(&mut self, stamp: Instant) -> Option<u32> {
        let Some(origin) = self.origin else {
            self.origin = Some(stamp);
            return Some(0);
        };
        let ticks = (stamp.saturating_duration_since(origin).as_nanos() * 90_000
            / 1_000_000_000) as u64;
        if ticks <= self.ticks {
            return None;
        }
        let delta = ticks - self.ticks;
        self.ticks = ticks;
        Some(delta as u32) // RTP timestamps wrap at 32 bits.
    }
}

pub(super) fn run(link: Arc<Link>, track: Arc<TrackLocalStaticRTP>, rt: tokio::runtime::Handle) {
    #[cfg(windows)]
    let media = super::hardware::Media::start();
    #[cfg(windows)]
    let hardware = media.is_some();
    #[cfg(not(windows))]
    let hardware = false;
    // Let short hardware submissions run promptly even if a core has
    // saturated the CPU. Leave the game and software encoder schedulable
    // across all processors, including machines with very few cores.
    #[cfg(windows)]
    let mut boosted = false;
    let mut adaptation = Adaptation::default();
    let mut codec: Option<Codec> = None;
    let mut last: Option<Instant> = None;
    // Allow transport of one frame to overlap encoding the next. Reserve
    // capacity BEFORE encoding, so congestion never drops H.264 references.
    let (send, mut packets) = mpsc::channel::<(bytes::Bytes, Instant)>(1);
    let output = link.clone();
    let sent = Arc::new(AtomicU32::new(0));
    let count = sent.clone();
    rt.spawn(async move {
        let Ok(payload) = track.codec().payloader_for_codec() else {
            return output.stop("H.264 packetizer unavailable.");
        };
        let mut rtp = new_packetizer(1200, 0, 0, payload, Box::new(new_random_sequencer()), 90_000);
        let mut clock = CaptureClock::default();
        while let Some((data, stamp)) = packets.recv().await {
            if !output.current() {
                break;
            }
            let send_frame = async {
                if stamp.elapsed() > Duration::from_millis(100)
                    || !control::send_video() || stamp < output.picture.lock().unwrap().since
                {
                    return false;
                }
                let Some(delta) = clock.advance(stamp) else { return false };
                rtp.skip_samples(delta);
                let Ok(packets) = rtp.packetize(&data, 0) else { return false };
                if packets.is_empty() { return false; }
                for packet in packets {
                    if track.write_rtp_with_extensions(&packet, &[]).await.is_err() {
                        return false;
                    }
                }
                true
            };
            if tokio::time::timeout(Duration::from_millis(60), send_frame).await.unwrap_or(false) {
                let mut picture = output.picture.lock().unwrap();
                if stamp >= picture.since {
                    picture.last = Some(stamp);
                }
                count.fetch_add(1, Relaxed);
            } else {
                output.missed.fetch_add(1, Relaxed);
                output.force_idr.store(true, Relaxed);
            }
        }
    });
    let mut window = Instant::now();
    let (mut frames, mut queued, mut encoded) = (0u32, Duration::ZERO, Duration::ZERO);
    while link.current() {
        let Some(frame) = link.next_frame() else {
            continue;
        };
        let started = Instant::now();
        let Ok(capacity) = send.try_reserve() else {
            adaptation.observe(&link, frame.stamp, Duration::ZERO, true);
            continue;
        };
        if frame.stamp.elapsed() > Duration::from_millis(45) {
            adaptation.observe(&link, frame.stamp, Duration::ZERO, true);
            continue;
        }
        let since = link.picture.lock().unwrap().since;
        if frame.stamp < since || last.is_some_and(|t| frame.stamp <= t) {
            continue;
        }
        if last.is_none_or(|t| t < since || frame.stamp.duration_since(t) > Duration::from_millis(300)) {
            // Loading a new game is not sustained network or decoder pressure.
            adaptation = Adaptation::default();
            link.missed.store(0, Relaxed);
            link.receiver_slow.store(false, Relaxed);
            link.force_idr.store(true, Relaxed);
        }
        if codec.as_ref().is_none_or(|c| c.size != frame.size) {
            drop(codec.take());
            codec = Some(Codec::new(frame.size, hardware));
            link.size.store(frame.size[1], Relaxed);
        }
        let key = link.force_idr.swap(false, Relaxed);
        let Some(result) = frame.with_planes(|data| codec.as_mut().unwrap().encode(data, key))
        else {
            continue;
        };
        let Some(bytes) = result else {
            link.stop("Video encoder failed.");
            break;
        };
        #[cfg(windows)]
        {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                THREAD_PRIORITY_NORMAL,
            };
            let using_hw = codec.as_ref().is_some_and(|c| c.hardware.is_some());
            if boosted != using_hw {
                // Only change the current encoder thread, never the process.
                unsafe {
                    if SetThreadPriority(
                        GetCurrentThread(),
                        if using_hw {
                            THREAD_PRIORITY_ABOVE_NORMAL
                        } else {
                            THREAD_PRIORITY_NORMAL
                        },
                    )
                    .is_ok()
                    {
                        boosted = using_hw;
                    }
                }
            }
        }
        let stamp = frame.stamp;
        drop(frame);
        if bytes.is_empty() {
            adaptation.observe(&link, stamp, started.elapsed(), true);
            continue;
        }
        last = Some(stamp);
        if !link.current() {
            break;
        }
        capacity.send((bytes.into(), stamp));
        let work = started.elapsed();
        adaptation.observe(&link, stamp, work, false);
        frames += 1;
        queued += started.saturating_duration_since(stamp);
        encoded += work;
        if window.elapsed() >= Duration::from_secs(5) {
            let span = window.elapsed().as_secs_f32();
            let input = link.produced.swap(0, Relaxed) as f32 / span;
            let tx = sent.swap(0, Relaxed) as f32 / span;
            if let Some(log) = LOG.get() {
                let c = codec.as_ref().unwrap();
                #[cfg(windows)]
                let hw = c.hardware.is_some();
                #[cfg(not(windows))]
                let hw = false;
                log(&format!(
                    "Remote Play {} {}x{} | input {input:.1} fps, sent {tx:.1} fps, prepare/queue {:.1} ms, encode {:.1} ms",
                    if hw { "hardware" } else { "OpenH264" },
                    c.size[0],
                    c.size[1],
                    queued.as_secs_f32() * 1000. / frames as f32,
                    encoded.as_secs_f32() * 1000. / frames as f32
                ));
            }
            window = Instant::now();
            (frames, queued, encoded) = (0, Duration::ZERO, Duration::ZERO);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_includes_the_whole_game_switch_on_the_first_frame_back() {
        let mut clock = CaptureClock::default();
        let start = Instant::now();
        assert_eq!(clock.advance(start), Some(0));
        assert_eq!(clock.advance(start + Duration::from_millis(20)), Some(1800));
        assert_eq!(clock.advance(start + Duration::from_millis(5020)), Some(450_000));
        assert_eq!(clock.advance(start + Duration::from_millis(5010)), None);
        assert_eq!(clock.advance(start + Duration::from_millis(5040)), Some(1800));
    }

    #[test]
    fn quality_tracks_sustained_pressure_and_recovers_gradually() {
        let mut a = Adaptation::default();
        for _ in 0..15 {
            assert_eq!(a.decide(0, 30, 0, false), 0);
        }
        assert_eq!(a.decide(0, 60, 14, false), 0);
        assert_eq!(a.decide(0, 60, 11, false), 1);
        assert_eq!(a.decide(1, 30, 0, true), 1);
        assert_eq!(a.decide(1, 30, 0, true), 2);
        for _ in 0..11 {
            assert_eq!(a.decide(2, 30, 0, false), 2);
        }
        assert_eq!(a.decide(2, 30, 0, false), 1);
        assert_eq!(a.decide(1, 60, 33, false), 2);
        assert_eq!(a.decide(3, 60, 40, false), 3);
    }
}

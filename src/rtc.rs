use super::*;
use tokio::time::{sleep, timeout};
use webrtc::{
    api::{
        APIBuilder,
        interceptor_registry::register_default_interceptors,
        media_engine::{MIME_TYPE_H264, MIME_TYPE_OPUS, MediaEngine},
        setting_engine::SettingEngine,
    },
    ice::network_type::NetworkType,
    interceptor::registry::Registry,
    media::Sample,
    peer_connection::{
        peer_connection_state::RTCPeerConnectionState as PCState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::RTCRtpCodecCapability,
    track::track_local::{
        TrackLocal, track_local_static_rtp::TrackLocalStaticRTP,
        track_local_static_sample::TrackLocalStaticSample as Track,
    },
};

fn codec(mime: &str) -> RTCRtpCodecCapability {
    let video = mime == MIME_TYPE_H264;
    RTCRtpCodecCapability {
        mime_type: mime.into(),
        clock_rate: if video { 90000 } else { 48000 },
        channels: if video { 0 } else { 2 },
        sdp_fmtp_line: if video {
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
        } else {
            "minptime=10;useinbandfec=1;stereo=1"
        }
        .into(),
        ..Default::default()
    }
}

pub(super) async fn answer(
    link: Arc<Link>,
    name: String,
    sdp: String,
) -> Result<String, webrtc::Error> {
    let mut media = MediaEngine::default();
    media.register_default_codecs()?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let mut settings = SettingEngine::default();
    let ip = link.address.ip();
    // Let a suspended handset recover its existing ICE path on a short lock.
    // The foreground input watchdog below still handles ordinary dropouts.
    settings.set_ice_timeouts(Some(Duration::from_secs(5)), Some(Duration::from_secs(120)), None);
    settings.set_network_types(vec![NetworkType::Udp4]);
    settings.set_ip_filter(Box::new(move |candidate| candidate == ip));
    let api = APIBuilder::new()
        .with_setting_engine(settings)
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .build();
    let pc = Arc::new(api.new_peer_connection(Default::default()).await?);
    let mut done = link.done.subscribe();
    let peer = pc.clone();
    let life = link.clone();
    tokio::spawn(async move {
        let start = Instant::now();
        while life.current() {
            tokio::select! {_=done.changed()=>break,_=sleep(Duration::from_millis(500))=>{}}
            let last = life.input.lock().unwrap().updated;
            let away = life.background.load(Relaxed);
            // A sleeping browser can keep WebRTC audio alive while freezing
            // JS timers. In that case ICE is the liveness signal, not the pad.
            if away && peer.connection_state() == PCState::Connected {
                continue;
            }
            let limit = if away { 120 } else if last.is_none() { 22 } else { 12 };
            if last.unwrap_or(start).elapsed() > Duration::from_secs(limit) {
                life.stop("Phone connection timed out.");
            }
        }
        let _ = peer.close().await;
    });
    let state = link.clone();
    pc.on_peer_connection_state_change(Box::new(move |s| {
        if matches!(s, PCState::Failed | PCState::Closed) {
            state.stop("Phone disconnected.")
        }
        Box::pin(async {})
    }));
    // Independent streams: audio can continue in the library or stop entirely
    // on PC-only output. Don't let lip sync hold video for an idle audio track.
    let video = Arc::new(TrackLocalStaticRTP::new(
        codec(MIME_TYPE_H264), "game".into(), "aes-game".into(),
    ));
    let audio = Arc::new(Track::new(codec(MIME_TYPE_OPUS), "sound".into(), "aes-sound".into()));
    let tracks: [Arc<dyn TrackLocal + Send + Sync>; 2] = [video.clone(), audio.clone()];
    for t in tracks {
        let sender = pc.add_track(t).await?;
        let feedback = link.clone();
        tokio::spawn(async move {
            while let Ok((packets, _)) = sender.read_rtcp().await {
                if packets.iter().any(|p|p.as_any().is::<webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication>()){
                    feedback.force_idr.store(true,Relaxed);
                }
            }
        });
    }
    pc.on_data_channel(Box::new(move |dc| {
        let link = link.clone();
        let name = name.clone();
        let video = video.clone();
        let audio = audio.clone();
        Box::pin(async move {
            if dc.label() == "control" {
                dc.on_message(Box::new(move |msg| {
                    link.command(&msg.data);
                    Box::pin(async {})
                }));
                return;
            }
            if dc.label() != "pad" {
                return;
            }
            let input = link.clone();
            let picture = AtomicBool::new(false);
            dc.on_message(Box::new(move |msg| {
                if msg.data.as_ref() == b"bye" {
                    input.stop("Phone disconnected.")
                } else if msg.data.as_ref() == b"picture" {
                    if !picture.swap(true, Relaxed) && let Some(log) = LOG.get() {
                        log("Remote Play phone reports video playback.");
                    }
                } else if msg.data.as_ref() == b"stalled" {
                    picture.store(false, Relaxed);
                    input.force_idr.store(true, Relaxed);
                    input.receiver_slow.store(true, Relaxed);
                } else if msg.data.as_ref() == b"slow" {
                    input.receiver_slow.store(true, Relaxed);
                } else if msg.data.as_ref() == b"away" {
                    input.set_background(true);
                } else if msg.data.as_ref() == b"idr" {
                    input.set_background(false);
                } else if input.current() {
                    input.input.lock().unwrap().receive(&msg.data)
                }
                Box::pin(async {})
            }));
            let closed = link.clone();
            dc.on_close(Box::new(move || {
                closed.stop("Phone disconnected.");
                Box::pin(async {})
            }));
            let channel = Arc::downgrade(&dc);
            dc.on_open(Box::new(move || {
                Box::pin(async move {
                    let Some(rx) = link.receivers.lock().unwrap().take() else {
                        return;
                    };
                    if !link.connected(name) {
                        return;
                    }
                    if let Some(log) = LOG.get() {
                        log("Remote Play phone connected.");
                    }
                    let video_link = link.clone();
                    let handle = tokio::runtime::Handle::current();
                    if std::thread::Builder::new()
                        .name("aes-h264".into())
                        .spawn(move || video::run(video_link, video, handle))
                        .is_err()
                    {
                        return link.stop("Video encoder unavailable.");
                    }
                    tokio::spawn(sound(link.clone(), rx.audio, audio));
                    tokio::spawn(async move {
                        let mut previous = String::new();
                        let mut sequence = 0u64;
                        let mut last = Instant::now();
                        let mut spectrum = link.spectrum.subscribe();
                        let mut meter_seq = 0u32;
                        let mut status = tokio::time::interval(Duration::from_millis(100));
                        status.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        while link.current() {
                            let Some(dc) = channel.upgrade() else { break };
                            tokio::select! {
                                _ = status.tick() => {}
                                changed = spectrum.changed() => {
                                    if changed.is_err() { break; }
                                    // The pad channel is unordered. Sequence these small
                                    // binary frames separately from JSON state messages.
                                    meter_seq = meter_seq.wrapping_add(1);
                                    let mut frame = [0u8; 36];
                                    frame[..4].copy_from_slice(&meter_seq.to_le_bytes());
                                    frame[4..].copy_from_slice(&*spectrum.borrow_and_update());
                                    if dc.send(&bytes::Bytes::copy_from_slice(&frame)).await.is_err() { break; }
                                    continue;
                                }
                            }
                            // Do not queue changing playback positions on a sleeping tab.
                            if link.background.load(Relaxed) && last.elapsed() < Duration::from_secs(1) {
                                continue;
                            }
                            let live = link
                                .picture
                                .lock()
                                .unwrap()
                                .last
                                .is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                            let color = ACCENT.load(Relaxed);
                            let height = link.size.load(Relaxed);
                            let state = link.bus.state.lock().unwrap().clone();
                            let state = if state.is_empty() { "null" } else { &state };
                            let msg = format!(
                                r##"{{"accent":"#{color:06x}","live":{live},"height":{height},"state":{state}}}"##
                            );
                            if msg != previous || last.elapsed() > Duration::from_secs(1) {
                                sequence += 1;
                                let packet = format!(r#"{{"seq":{sequence},{}"#, &msg[1..]);
                                if dc.send_text(packet).await.is_err() {
                                    break;
                                }
                                previous = msg;
                                last = Instant::now();
                            }
                        }
                    });
                })
            }));
        })
    }));
    pc.set_remote_description(RTCSessionDescription::offer(sdp)?)
        .await?;
    let answer = pc.create_answer(None).await?;
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(answer).await?;
    let _ = gathered.recv().await;
    Ok(pc.local_description().await.unwrap_or_default().sdp)
}

async fn sound(link: Arc<Link>, mut rx: mpsc::Receiver<[f32; 960]>, audio: Arc<Track>) {
    let Ok(mut encoder) =
        opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::Audio)
    else {
        return;
    };
    let _ = encoder.set_bitrate(opus::Bitrate::Bits(128000));
    let _ = encoder.set_complexity(5);
    let mut data = [0u8; 1500];
    let mut stop = link.done.subscribe();
    while link.current() {
        let frame = tokio::select! {_=stop.changed()=>break,f=rx.recv()=>f};
        let Some(mut pcm) = frame else { break };
        if ROUTE.load(Relaxed) == 2 { continue; }
        let gain = f32::from_bits(PHONE_GAIN.load(Relaxed));
        for v in &mut pcm { *v *= gain; }
        if let Ok(n) = encoder.encode_float(&pcm, &mut data) {
            let sample = Sample {
                data: bytes::Bytes::copy_from_slice(&data[..n]),
                duration: Duration::from_millis(10),
                ..Default::default()
            };
            let _ = timeout(Duration::from_millis(25), audio.write_sample(&sample)).await;
        }
    }
}

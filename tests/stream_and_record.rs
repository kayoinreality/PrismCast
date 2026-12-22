//! Transmissão e gravação de ponta a ponta: o motor real, o FFmpeg real e um servidor RTMP local.
//!
//! Pula (sem falhar) quando o FFmpeg não está no PATH; `PRISMCAST_TEST_FFMPEG` aponta outro binário.

use bytes::Bytes;
use prismcast_core::media_feed::pcm_to_bytes;
use prismcast_core::multistream::MultistreamEngine;
use prismcast_core::native_recorder::{NativeRecorder, NativeRecorderConfig};
use prismcast_core::protocol::{
    AudioOutputSettings, CanvasOrientation, Destination, DestinationStatus, DynamicBitrateSettings,
    EncoderKind, EncoderSettings, MultistreamEngineStatus, NetworkSettings, RateControl,
    RecordingFormat, VideoSettings,
};
use rml_rtmp::handshake::{Handshake, HandshakeProcessResult, PeerType};
use rml_rtmp::sessions::{
    ServerSession, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const W: u32 = 640;
const H: u32 = 360;
const FPS: u32 = 30;

fn ffmpeg() -> Option<String> {
    let bin = std::env::var("PRISMCAST_TEST_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string());
    let ok = std::process::Command::new(&bin)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("pulado: FFmpeg não encontrado ({bin})");
    }
    ok.then_some(bin)
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prismcast-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("pasta temporária");
    dir
}

fn video() -> VideoSettings {
    let mut v = VideoSettings {
        base_width: W,
        base_height: H,
        output_width: W,
        output_height: H,
        fps_num: FPS,
        fps_den: 1,
        ..VideoSettings::default()
    };
    v.normalize();
    v
}

#[derive(Default)]
struct Received {
    connections: AtomicU32,
    video: AtomicU32,
    audio: AtomicU32,
}

impl Received {
    fn video(&self) -> u32 {
        self.video.load(Ordering::Relaxed)
    }
    fn audio(&self) -> u32 {
        self.audio.load(Ordering::Relaxed)
    }
    fn connections(&self) -> u32 {
        self.connections.load(Ordering::Relaxed)
    }
}

/// Atende uma conexão RTMP até ela cair, contando o que chega.
async fn serve(mut socket: TcpStream, got: Arc<Received>) -> Option<()> {
    let mut buf = vec![0u8; 16 * 1024];
    let mut hs = Handshake::new(PeerType::Server);
    let mut pending = loop {
        let n = socket.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        match hs.process_bytes(&buf[..n]).ok()? {
            HandshakeProcessResult::InProgress { response_bytes } => {
                socket.write_all(&response_bytes).await.ok()?;
            }
            HandshakeProcessResult::Completed {
                response_bytes,
                remaining_bytes,
            } => {
                socket.write_all(&response_bytes).await.ok()?;
                break remaining_bytes;
            }
        }
    };
    let (mut session, mut results) = ServerSession::new(ServerSessionConfig::new()).ok()?;
    loop {
        for res in std::mem::take(&mut results) {
            match res {
                ServerSessionResult::OutboundResponse(p) => {
                    socket.write_all(&p.bytes).await.ok()?
                }
                ServerSessionResult::RaisedEvent(ev) => match ev {
                    ServerSessionEvent::ConnectionRequested { request_id, .. }
                    | ServerSessionEvent::PublishStreamRequested { request_id, .. } => {
                        for reply in session.accept_request(request_id).ok()? {
                            if let ServerSessionResult::OutboundResponse(p) = reply {
                                socket.write_all(&p.bytes).await.ok()?;
                            }
                        }
                    }
                    ServerSessionEvent::VideoDataReceived { .. } => {
                        got.video.fetch_add(1, Ordering::Relaxed);
                    }
                    ServerSessionEvent::AudioDataReceived { .. } => {
                        got.audio.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {}
                },
                ServerSessionResult::UnhandleableMessageReceived(_) => {}
            }
        }
        if pending.is_empty() {
            let n = socket.read(&mut buf).await.ok().filter(|n| *n > 0)?;
            pending.extend_from_slice(&buf[..n]);
        }
        results = session.handle_input(&std::mem::take(&mut pending)).ok()?;
    }
}

/// Servidor RTMP local. `port` 0 escolhe uma porta livre.
async fn rtmp_server(port: u16) -> (u16, Arc<Received>) {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.expect("bind");
    let port = listener.local_addr().expect("porta").port();
    let got = Arc::new(Received::default());
    let counters = got.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            counters.connections.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(serve(socket, counters.clone()));
        }
    });
    (port, got)
}

fn destination(id: &str, port: u16) -> (Destination, Option<String>) {
    let dest = Destination {
        id: id.to_string(),
        name: id.to_string(),
        enabled: true,
        server: format!("rtmp://127.0.0.1:{port}/live"),
        has_key: true,
        bitrate_kbps: 1500,
        ..Destination::default()
    };
    (dest, Some("chave".to_string()))
}

async fn engine(ffmpeg: &str, encoder: EncoderSettings, persistent: bool) -> MultistreamEngine {
    let mut engine = MultistreamEngine::new();
    engine.set_ffmpeg_path(Some(ffmpeg.to_string()));
    engine.set_native_mode(true);
    engine.set_canvas_dimensions((W, H), (H, W));
    engine.set_encoder_settings(encoder);
    engine.set_dynamic_bitrate(DynamicBitrateSettings {
        use_persistent_rtmp: persistent,
        ..DynamicBitrateSettings::default()
    });
    engine.set_network_settings(NetworkSettings {
        reconnect_delay_sec: 1,
        ..NetworkSettings::default()
    });
    engine
}

/// Quadro que muda a cada chamada, para o encoder ter o que codificar.
fn frame(n: u32) -> Bytes {
    let mut px = vec![0u8; (W * H * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        p.copy_from_slice(&[
            (i as u32 + n * 7) as u8,
            (n * 3) as u8,
            (i / 640) as u8,
            255,
        ]);
    }
    Bytes::from(px)
}

fn tone() -> Bytes {
    let samples: Vec<f32> = (0..48_000 / FPS)
        .flat_map(|i| {
            let s = (i as f32 * 0.0576).sin() * 0.2;
            [s, s]
        })
        .collect();
    pcm_to_bytes(&samples)
}

/// Alimenta `push` em tempo real por `secs`, ou até `done`.
async fn feed(secs: f32, mut push: impl FnMut(Bytes, Bytes), mut done: impl FnMut() -> bool) {
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / f64::from(FPS)));
    let started = Instant::now();
    let pcm = tone();
    let mut n = 0;
    while started.elapsed().as_secs_f32() < secs && !done() {
        tick.tick().await;
        push(frame(n), pcm.clone());
        n += 1;
    }
}

async fn stream(engine: &MultistreamEngine, secs: f32, done: impl FnMut() -> bool) {
    let tap = engine.tap();
    let push = |bgra: Bytes, pcm: Bytes| {
        tap.push_frame(CanvasOrientation::Horizontal, &bgra);
        tap.push_audio(&pcm);
    };
    feed(secs, push, done).await;
}

fn dest<'a>(status: &'a MultistreamEngineStatus, id: &str) -> &'a DestinationStatus {
    status
        .destinations
        .iter()
        .find(|d| d.id == id)
        .expect("destino no status")
}

/// Vídeo e áudio chegam ao servidor por uma conexão só, sem quedas.
async fn assert_streams(encoder: EncoderSettings, persistent: bool) {
    let Some(bin) = ffmpeg() else { return };
    let (port, got) = rtmp_server(0).await;
    let mut engine = engine(&bin, encoder, persistent).await;
    engine
        .start_destinations(&[destination("a", port)], video(), Some(bin))
        .await
        .expect("a transmissão inicia");
    stream(&engine, 20.0, || got.video() > 0).await;
    stream(&engine, 6.0, || false).await;
    let status = engine.engine_status();
    engine.stop_async().await;

    assert_eq!(dest(&status, "a").state, "live", "{status:?}");
    assert_eq!(dest(&status, "a").error, None);
    assert!(got.video() > 60, "vídeo recebido: {}", got.video());
    assert!(got.audio() > 60, "áudio recebido: {}", got.audio());
    assert_eq!(got.connections(), 1, "a conexão não cai nem se refaz");
}

#[tokio::test(flavor = "multi_thread")]
async fn persistent_rtmp_delivers_video_and_audio() {
    assert_streams(EncoderSettings::default(), true).await;
}

/// Na 5.2.0 este modo derrubava e refazia a conexão a cada poucos segundos.
#[tokio::test(flavor = "multi_thread")]
async fn direct_ffmpeg_rtmp_keeps_one_connection() {
    assert_streams(EncoderSettings::default(), false).await;
}

/// Encoder que o PC não tem, com opções avançadas ligadas: a live sai por outro encoder.
#[tokio::test(flavor = "multi_thread")]
async fn missing_gpu_encoder_still_goes_live() {
    let encoder = EncoderSettings {
        kind: EncoderKind::Nvenc,
        lookahead: true,
        adaptive_quantization: true,
        ..EncoderSettings::default()
    };
    assert_streams(encoder, true).await;
}

/// Um destino fora do ar não derruba o outro, aparece como reconectando e volta sozinho.
#[tokio::test(flavor = "multi_thread")]
async fn one_dead_destination_does_not_stop_the_other() {
    let Some(bin) = ffmpeg() else { return };
    let (port, got) = rtmp_server(0).await;
    // Porta livre, sem ninguém ouvindo por enquanto.
    let dead = {
        let probe = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        probe.local_addr().expect("porta").port()
    };
    let mut engine = engine(&bin, EncoderSettings::default(), true).await;
    let dests = [destination("a", port), destination("b", dead)];
    engine
        .start_destinations(&dests, video(), Some(bin))
        .await
        .expect("a transmissão inicia");
    stream(&engine, 20.0, || got.video() > 30).await;
    let status = engine.engine_status();
    assert_eq!(dest(&status, "a").state, "live", "{status:?}");
    assert_eq!(dest(&status, "b").state, "reconnecting", "{status:?}");
    assert!(dest(&status, "b").error.is_some());

    let (_, back) = rtmp_server(dead).await;
    stream(&engine, 20.0, || back.video() > 30 && back.audio() > 30).await;
    let status = engine.engine_status();
    engine.stop_async().await;
    assert!(back.video() > 30, "o destino voltou: {}", back.video());
    assert_eq!(dest(&status, "b").state, "live", "{status:?}");
    assert_eq!(got.connections(), 1, "o destino saudável não reconectou");
}

/// Sem destino utilizável, o início falha com o motivo em vez de anunciar "ao vivo".
#[tokio::test]
async fn missing_key_is_an_error() {
    let Some(bin) = ffmpeg() else { return };
    let mut engine = engine(&bin, EncoderSettings::default(), true).await;
    let (dest, _) = destination("Twitch", 1935);
    let err = engine
        .start_destinations(&[(dest, None)], video(), Some(bin))
        .await
        .expect_err("sem chave não transmite");
    assert!(err.contains("sem chave"), "{err}");
}

/// FFmpeg cujo encoder abre no teste rápido e falha na live: o destino nunca aparece "ao vivo".
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn encoder_that_dies_is_reported_and_never_live() {
    use std::os::unix::fs::PermissionsExt;
    let Some(bin) = ffmpeg() else { return };
    let dir = temp_dir("encoder");
    let fake = dir.join("ffmpeg");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = pipe:0 ]; then\n\
         echo '[h264_nvenc @ 0x1] Temporal AQ not supported' >&2\n\
         echo 'Error while opening encoder' >&2\nexit 218; fi; done\nexec {bin} \"$@\"\n"
    );
    std::fs::write(&fake, script).expect("script");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let fake = fake.to_string_lossy().into_owned();

    let (port, _got) = rtmp_server(0).await;
    let mut engine = engine(&fake, EncoderSettings::default(), true).await;
    engine
        .start_destinations(&[destination("a", port)], video(), Some(fake))
        .await
        .expect("a transmissão inicia");
    let mut seen_live = false;
    let mut attempts = 0;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) && attempts < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let status = engine.engine_status();
        seen_live |= dest(&status, "a").state == "live";
        attempts = dest(&status, "a").reconnect_attempt;
    }
    let status = engine.engine_status();
    engine.stop_async().await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!seen_live, "nada foi transmitido");
    assert!(attempts >= 2, "a contagem de falhas avança: {status:?}");
    let error = dest(&status, "a").error.clone().unwrap_or_default();
    assert!(error.contains("Temporal AQ not supported"), "{error}");
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, b| (acc << 8) | u64::from(*b))
}

/// Duração (s) no `mvhd` do `moov`, que é o que os players mostram, e se o arquivo é fragmentado.
fn mp4_header(path: &Path) -> (f64, bool) {
    let data = std::fs::read(path).expect("ler o arquivo");
    let (mut pos, mut duration, mut fragmented) = (0usize, 0.0, false);
    while pos + 16 <= data.len() {
        let size = match be(&data[pos..pos + 4]) {
            1 => be(&data[pos + 8..pos + 16]) as usize,
            n => n as usize,
        };
        match &data[pos + 4..pos + 8] {
            b"moof" => fragmented = true,
            b"moov" => {
                let body = &data[pos + 8..(pos + size).min(data.len())];
                let at = body.windows(4).position(|w| w == b"mvhd").expect("mvhd") + 4;
                let (scale, dur) = if body[at] == 1 {
                    (be(&body[at + 20..at + 24]), be(&body[at + 24..at + 32]))
                } else {
                    (be(&body[at + 12..at + 16]), be(&body[at + 16..at + 20]))
                };
                duration = dur as f64 / scale as f64;
            }
            _ => {}
        }
        pos += size.max(8);
    }
    (duration, fragmented)
}

async fn record(tag: &str, format: RecordingFormat, split_secs: u64, secs: f32) -> Vec<PathBuf> {
    let Some(bin) = ffmpeg() else { return vec![] };
    let dir = temp_dir(tag);
    let mut probe = MultistreamEngine::new();
    probe.set_ffmpeg_path(Some(bin.clone()));
    probe.refresh_probe().await;
    let mut recorder = NativeRecorder::new();
    recorder
        .start(NativeRecorderConfig {
            output_dir: dir,
            format,
            encoder: EncoderSettings {
                rate_control: RateControl::Cbr,
                bitrate_kbps: 2000,
                keyint_sec: 1,
                ..EncoderSettings::default()
            },
            detected_encoder: probe.detected_encoder().to_string(),
            ffmpeg_path: Some(bin),
            width: W,
            height: H,
            video: video(),
            filename_pattern: "teste".to_string(),
            split_secs,
            split_bytes: 0,
            audio_tracks: 1,
            audio_output: AudioOutputSettings::default(),
        })
        .await
        .expect("a gravação inicia");
    let tap = recorder.tap();
    let push = |bgra: Bytes, pcm: Bytes| {
        tap.push_frame(bgra);
        tap.push_track_pcm(1, &pcm);
    };
    feed(secs, push, || false).await;
    let session = recorder.take_session().expect("sessão");
    session.finish().await.expect("a gravação termina")
}

/// O arquivo tinha duração 0 no cabeçalho: o player não mostrava o tempo nem deixava avançar.
#[tokio::test(flavor = "multi_thread")]
async fn recorded_mp4_and_mov_have_a_duration() {
    for (tag, format) in [("mp4", RecordingFormat::Mp4), ("mov", RecordingFormat::Mov)] {
        for file in record(tag, format, 0, 4.0).await {
            let (duration, fragmented) = mp4_header(&file);
            assert!((2.0..8.0).contains(&duration), "{file:?}: {duration} s");
            assert!(!fragmented, "{file:?} ficou em fragmentos");
            let _ = std::fs::remove_dir_all(file.parent().expect("pasta"));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn split_recording_files_have_a_duration() {
    let files = record("divide", RecordingFormat::Mp4, 2, 6.0).await;
    if ffmpeg().is_none() {
        return;
    }
    assert!(files.len() >= 2, "{files:?}");
    for file in &files {
        let (duration, fragmented) = mp4_header(file);
        assert!(duration > 0.0 && duration < 5.0, "{file:?}: {duration} s");
        assert!(!fragmented, "{file:?} ficou em fragmentos");
    }
    let _ = std::fs::remove_dir_all(files[0].parent().expect("pasta"));
}

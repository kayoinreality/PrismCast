//! Teste de integração do Replay Buffer nativo com o FFmpeg real: liga o buffer, alimenta
//! quadros e PCM em tempo real (como o compositor e o mixer), salva e confere que o arquivo tem
//! vídeo e áudio cobrindo os últimos N segundos.
//!
//! Binários: `PRISMCAST_TEST_FFMPEG` / `PRISMCAST_TEST_FFPROBE`, senão `ffmpeg` / `ffprobe` do
//! PATH. Sem ffprobe, as durações são medidas pelo próprio FFmpeg. Pula (sem falhar) sem FFmpeg.

use prismcast_core::native_recorder::NativeRecorderConfig;
use prismcast_core::native_replay::{NativeReplay, REPLAY_SEGMENT_SECS};
use prismcast_core::protocol::{
    AudioOutputSettings, EncoderSettings, RecordingFormat, VideoSettings,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: u32 = 30;
const BUFFER_SECS: u32 = 4;
const FEED_SECS: u32 = 9;

fn tool(env: &str, default: &str) -> String {
    std::env::var(env)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn tool_ok(bin: &str) -> bool {
    Command::new(bin)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Encoder H.264 que o FFmpeg tem de fato. O empacotado é LGPL (sem libx264, com libopenh264);
/// `PRISMCAST_TEST_ENCODER` força outro (ex.: `h264_qsv`).
fn test_encoder(ffmpeg: &str) -> String {
    let forced = tool("PRISMCAST_TEST_ENCODER", "");
    if !forced.is_empty() {
        return forced;
    }
    let listed = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if listed.contains("libx264") || !listed.contains("libopenh264") {
        "libx264".to_string()
    } else {
        "libopenh264".to_string()
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "prismcast-replay-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("pasta temporária");
    dir
}

/// Duração de um tipo de stream (`v` ou `a`) do arquivo, em segundos.
fn stream_duration(ffmpeg: &str, ffprobe: Option<&str>, file: &Path, kind: &str) -> f64 {
    if let Some(probe) = ffprobe {
        // Duração pelos pacotes: funciona mesmo quando o contêiner não traz a do stream.
        let out = Command::new(probe)
            .args([
                "-v",
                "error",
                "-select_streams",
                &format!("{kind}:0"),
                "-show_entries",
                "packet=pts_time,duration_time",
                "-of",
                "csv=p=0",
            ])
            .arg(file)
            .output()
            .expect("ffprobe roda");
        let text = String::from_utf8_lossy(&out.stdout);
        let mut first: Option<f64> = None;
        let mut last_end = 0.0f64;
        for line in text.lines() {
            let mut parts = line.split(',');
            let pts: f64 = parts
                .next()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(f64::NAN);
            let dur: f64 = parts
                .next()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0.0);
            if pts.is_finite() {
                first = Some(first.map_or(pts, |f: f64| f.min(pts)));
                last_end = last_end.max(pts + dur);
            }
        }
        return first.map_or(0.0, |f| last_end - f);
    }
    // Sem ffprobe: copia só aquele stream para o muxer nulo e lê o último `time=`.
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostats", "-stats", "-i"])
        .arg(file)
        .args([
            "-map",
            &format!("0:{kind}:0"),
            "-c",
            "copy",
            "-f",
            "null",
            "-",
        ])
        .output()
        .expect("ffmpeg roda");
    let text = String::from_utf8_lossy(&out.stderr);
    let stamp = text
        .rsplit("time=")
        .next()
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("");
    let mut secs = 0.0;
    for part in stamp.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    secs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_buffer_saves_last_seconds_with_video_and_audio() {
    let ffmpeg = tool("PRISMCAST_TEST_FFMPEG", "ffmpeg");
    if !tool_ok(&ffmpeg) {
        eprintln!("FFmpeg ausente: teste do Replay Buffer pulado");
        return;
    }
    let ffprobe_bin = tool("PRISMCAST_TEST_FFPROBE", "ffprobe");
    let ffprobe = tool_ok(&ffprobe_bin).then_some(ffprobe_bin.as_str());
    let dir = temp_dir("save");

    let encoder = test_encoder(&ffmpeg);
    let video = VideoSettings {
        base_width: WIDTH,
        base_height: HEIGHT,
        output_width: WIDTH,
        output_height: HEIGHT,
        fps_num: FPS,
        fps_den: 1,
        ..VideoSettings::default()
    };
    let cfg = NativeRecorderConfig {
        output_dir: dir.clone(),
        format: RecordingFormat::Mp4,
        encoder: EncoderSettings {
            bitrate_kbps: 800,
            keyint_sec: REPLAY_SEGMENT_SECS as u32,
            ..EncoderSettings::default()
        },
        detected_encoder: encoder.clone(),
        ffmpeg_path: Some(ffmpeg.clone()),
        width: WIDTH,
        height: HEIGHT,
        video,
        filename_pattern: String::new(),
        split_secs: 0,
        split_bytes: 0,
        audio_tracks: 0b1,
        audio_output: AudioOutputSettings::default(),
    };

    // Liga o buffer.
    let mut replay = NativeReplay::new();
    replay
        .start(cfg, BUFFER_SECS, "teste".to_string())
        .await
        .unwrap_or_else(|e| panic!("o replay deve iniciar com {encoder}: {e}"));
    assert!(replay.is_active());
    assert_eq!(replay.frame_size(), Some((WIDTH, HEIGHT)));
    assert_eq!(replay.audio_track_mask(), 0b1);

    // Alimenta em tempo real (as entradas usam carimbo de relógio de parede), por mais tempo
    // que o buffer: o começo precisa ser descartado.
    let samples_per_frame = (48_000 / FPS) as usize;
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / f64::from(FPS)));
    let mut phase = 0.0f32;
    let mut frame = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for n in 0..(FEED_SECS * FPS) {
        tick.tick().await;
        let shade = (n % 256) as u8;
        for px in frame.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[shade, 255 - shade, 128, 255]);
        }
        replay.push_frame(&frame);
        let mut pcm = Vec::with_capacity(samples_per_frame * 2);
        for _ in 0..samples_per_frame {
            let s = (phase * std::f32::consts::TAU).sin() * 0.3;
            phase = (phase + 440.0 / 48_000.0).fract();
            pcm.extend_from_slice(&[s, s]);
        }
        replay.push_track_pcm(1, &pcm);
        // Faixa que o replay não usa: ignorada.
        replay.push_track_pcm(2, &pcm);
    }
    assert!(replay.buffered_seconds() >= BUFFER_SECS as f32 - 0.01);

    // Salva.
    let plan = replay
        .save_plan()
        .expect("replay ativo")
        .expect("FFmpeg do replay ainda rodando");
    let out = dir.join("replay.mp4");
    let saved = prismcast_core::native_replay::save_replay(&plan, &out, RecordingFormat::Mp4)
        .await
        .expect("o replay deve ser salvo");
    assert_eq!(saved, out);

    let v = stream_duration(&ffmpeg, ffprobe, &out, "v");
    let a = stream_duration(&ffmpeg, ffprobe, &out, "a");
    eprintln!(
        "replay salvo ({encoder}, {}): vídeo {v:.2} s, áudio {a:.2} s",
        if ffprobe.is_some() {
            "ffprobe"
        } else {
            "ffmpeg"
        }
    );
    let min = f64::from(BUFFER_SECS) - 0.5;
    // Os segmentos inteiros que somam N segundos passam de N em até um segmento.
    let max = f64::from(BUFFER_SECS) + REPLAY_SEGMENT_SECS as f64 + 0.5;
    assert!(
        (min..=max).contains(&v),
        "vídeo com {v:.2} s, esperado {min}..{max}"
    );
    assert!(
        (min..=max).contains(&a),
        "áudio com {a:.2} s, esperado {min}..{max}"
    );
    assert!(
        (v - a).abs() < 0.5,
        "vídeo {v:.2} s e áudio {a:.2} s fora de sincronia"
    );
    // Nunca o arquivo inteiro: o começo da alimentação ficou de fora.
    assert!(v < f64::from(FEED_SECS) - 1.0);

    // Desligar apaga os segmentos temporários.
    replay.stop().await;
    assert!(!replay.is_active());
    assert!(
        !plan.work_dir.exists(),
        "segmentos temporários devem ser apagados"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn save_without_buffer_has_no_plan() {
    let mut replay = NativeReplay::new();
    assert!(replay.save_plan().is_none());
    assert_eq!(replay.buffered_seconds(), 0.0);
}

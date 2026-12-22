//! Teste de integração com o FFmpeg real: grava 1 s pela montagem de argumentos do gravador
//! nativo (`build_recorder_args`) com a saída de áudio escolhida e confere a taxa e os canais
//! do arquivo com o ffprobe.
//!
//! Pula (sem falhar) quando `ffmpeg` ou `ffprobe` não estão no PATH.

use prismcast_core::multistream::build_ffmpeg_native_args;
use prismcast_core::native_recorder::{build_recorder_args, RecorderAudio};
use prismcast_core::protocol::{
    AudioOutputSettings, ChannelLayout, EncoderSettings, MeterDecay, PeakMeter, RecordingFormat,
    VideoSettings,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Encoder H.264 de software que o `ffmpeg` do PATH tem de fato. O FFmpeg empacotado é LGPL
/// (sem libx264, só libopenh264); `PRISMCAST_TEST_ENCODER` força outro (ex.: `h264_qsv`).
fn test_encoder() -> String {
    if let Ok(forced) = std::env::var("PRISMCAST_TEST_ENCODER") {
        if !forced.trim().is_empty() {
            return forced.trim().to_string();
        }
    }
    let listed = std::process::Command::new("ffmpeg")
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

const W: u32 = 320;
const H: u32 = 240;

fn tool_ok(bin: &str) -> bool {
    Command::new(bin)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn temp_file(tag: &str, ext: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "prismcast-audio-{tag}-{}-{nanos}.{ext}",
        std::process::id()
    ))
}

fn video_small() -> VideoSettings {
    VideoSettings {
        base_width: W,
        base_height: H,
        output_width: W,
        output_height: H,
        ..VideoSettings::default()
    }
}

/// Grava 1 s (30 quadros pretos) com o gravador nativo e devolve se o FFmpeg terminou bem.
fn record(format: RecordingFormat, audio: &AudioOutputSettings, out: &Path) -> bool {
    let video = video_small();
    let args = build_recorder_args(
        format,
        &EncoderSettings::default(),
        &test_encoder(),
        W,
        H,
        &video,
        // Sem fonte PCM: a faixa vira `anullsrc` estéreo, como quando a bridge não abriu.
        &[RecorderAudio {
            track: 1,
            source: None,
        }],
        out,
        0,
        audio,
        false,
    );
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg inicia");
    let frame = vec![0u8; (W * H * 4) as usize];
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for _ in 0..30 {
            if stdin.write_all(&frame).is_err() {
                break;
            }
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("ffmpeg termina");
    if !output.status.success() {
        eprintln!("ffmpeg falhou: {}", String::from_utf8_lossy(&output.stderr));
    }
    output.status.success()
}

/// (codec, taxa, canais, layout) da primeira faixa de áudio.
fn probe_audio(path: &Path) -> (String, u32, u32, String) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name,sample_rate,channels,channel_layout",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .expect("ffprobe roda");
    let text = String::from_utf8_lossy(&out.stdout);
    let fields: Vec<&str> = text.trim().split(',').collect();
    assert_eq!(fields.len(), 4, "saída do ffprobe: {text}");
    (
        fields[0].to_string(),
        fields[1].parse().expect("taxa"),
        fields[2].parse().expect("canais"),
        fields[3].to_string(),
    )
}

fn audio(rate: u32, layout: ChannelLayout) -> AudioOutputSettings {
    AudioOutputSettings {
        sample_rate: rate,
        channel_layout: layout,
        meter_decay: MeterDecay::Fast,
        peak_meter: PeakMeter::Sample,
    }
}

fn ffmpeg_ready() -> bool {
    if !tool_ok("ffmpeg") || !tool_ok("ffprobe") {
        eprintln!("teste de áudio pulado: ffmpeg ou ffprobe ausente");
        return false;
    }
    true
}

#[test]
fn mkv_5_1_at_44100_records_six_channels_and_44k() {
    if !ffmpeg_ready() {
        return;
    }
    let out = temp_file("51", "mkv");
    assert!(record(
        RecordingFormat::Mkv,
        &audio(44_100, ChannelLayout::FivePointOne),
        &out
    ));
    let (codec, rate, channels, layout) = probe_audio(&out);
    let _ = std::fs::remove_file(&out);
    assert_eq!(codec, "aac");
    assert_eq!(rate, 44_100);
    assert_eq!(channels, 6);
    assert_eq!(layout, "5.1");
}

#[test]
fn mkv_mono_records_one_channel() {
    if !ffmpeg_ready() {
        return;
    }
    let out = temp_file("mono", "mkv");
    assert!(record(
        RecordingFormat::Mkv,
        &audio(48_000, ChannelLayout::Mono),
        &out
    ));
    let (_, rate, channels, layout) = probe_audio(&out);
    let _ = std::fs::remove_file(&out);
    assert_eq!(rate, 48_000);
    assert_eq!(channels, 1);
    assert_eq!(layout, "mono");
}

#[test]
fn webm_7_1_records_opus_48k_eight_channels() {
    if !ffmpeg_ready() {
        return;
    }
    let out = temp_file("71", "webm");
    assert!(record(
        RecordingFormat::Webm,
        &audio(44_100, ChannelLayout::SevenPointOne),
        &out
    ));
    let (codec, rate, channels, layout) = probe_audio(&out);
    let _ = std::fs::remove_file(&out);
    assert_eq!(codec, "opus");
    assert_eq!(rate, 48_000);
    assert_eq!(channels, 8);
    assert_eq!(layout, "7.1");
}

/// Layout de cada opção no arquivo, por formato. AAC (MKV) não tem 4.1 e Opus (WebM) não tem
/// 2.1 nem 4.0 com esses nomes: o gravador troca pelo layout equivalente mais próximo.
#[test]
fn every_layout_reaches_the_file_with_its_channel_count() {
    if !ffmpeg_ready() {
        return;
    }
    let aac = [
        (ChannelLayout::Mono, 1, "mono"),
        (ChannelLayout::Stereo, 2, "stereo"),
        (ChannelLayout::TwoPointOne, 3, "2.1"),
        (ChannelLayout::Quad, 4, "4.0"),
        (ChannelLayout::FourPointOne, 5, "5.0"),
        (ChannelLayout::FivePointOne, 6, "5.1"),
        (ChannelLayout::SevenPointOne, 8, "7.1"),
    ];
    let opus = [
        (ChannelLayout::Mono, 1, "mono"),
        (ChannelLayout::Stereo, 2, "stereo"),
        (ChannelLayout::TwoPointOne, 3, "3.0"),
        (ChannelLayout::Quad, 4, "quad"),
        (ChannelLayout::FourPointOne, 5, "5.0"),
        (ChannelLayout::FivePointOne, 6, "5.1"),
        (ChannelLayout::SevenPointOne, 8, "7.1"),
    ];
    let cases = [
        (RecordingFormat::Mkv, "mkv", aac),
        (RecordingFormat::Webm, "webm", opus),
    ];
    for (format, ext, table) in cases {
        for (layout, channels, name) in table {
            let out = temp_file(&format!("{ext}-{name}"), ext);
            assert!(
                record(format, &audio(48_000, layout), &out),
                "gravação falhou: {ext} / {name}"
            );
            let (_, rate, got_channels, got_layout) = probe_audio(&out);
            let _ = std::fs::remove_file(&out);
            assert_eq!(rate, 48_000, "{ext} / {name}");
            assert_eq!(got_channels, channels, "{ext} / {name}");
            assert_eq!(got_layout, name, "{ext} / {name}");
        }
    }
}

/// Transmissão (caminho RTMP/FLV, o mesmo do modo nativo) com 5.1 em 44,1 kHz: o FLV sai em
/// estéreo AAC na taxa escolhida. Usa os argumentos reais de `build_ffmpeg_native_args`.
#[test]
fn stream_flv_clamps_5_1_to_stereo_at_44k() {
    if !ffmpeg_ready() {
        return;
    }
    let out = temp_file("stream", "flv");
    // 1 s de PCM f32le estéreo 48 kHz (finito, para o FFmpeg terminar junto com o vídeo).
    let pcm = temp_file("stream-pcm", "f32le");
    std::fs::write(&pcm, vec![0u8; 48_000 * 2 * 4]).expect("pcm de teste");
    let args = build_ffmpeg_native_args(
        &test_encoder(),
        &EncoderSettings::default(),
        W,
        H,
        &video_small(),
        2_000,
        Some(pcm.to_string_lossy().as_ref()),
        false,
        &[out.to_string_lossy().into_owned()],
        &audio(44_100, ChannelLayout::FivePointOne),
    );
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg inicia");
    let frame = vec![0u8; (W * H * 4) as usize];
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for _ in 0..30 {
            if stdin.write_all(&frame).is_err() {
                break;
            }
        }
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("ffmpeg termina");
    assert!(
        output.status.success(),
        "ffmpeg falhou: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (codec, rate, channels, layout) = probe_audio(&out);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&pcm);
    assert_eq!(codec, "aac");
    assert_eq!(rate, 44_100);
    assert_eq!(channels, 2);
    assert_eq!(layout, "stereo");
}

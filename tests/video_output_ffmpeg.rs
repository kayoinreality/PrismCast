//! Teste de integração com o FFmpeg real: grava 1 s pela mesma montagem de argumentos do
//! gravador nativo (`build_recorder_args`) e confere a saída com o ffprobe.
//!
//! Pula (sem falhar) quando `ffmpeg` ou `ffprobe` não estão no PATH.

use prismcast_core::native_recorder::{build_recorder_args, RecorderAudio};
use prismcast_core::protocol::{
    AudioOutputSettings, ColorRange, ColorSpace, EncoderCodec, EncoderKind, EncoderSettings,
    RecordingFormat, ScaleFilter, VideoSettings,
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
        "prismcast-video-{tag}-{}-{nanos}.{ext}",
        std::process::id()
    ))
}

/// Grava `frames` quadros BGRA brancos (`w`×`h`) com os argumentos do gravador nativo.
fn record(video: &VideoSettings, encoder: &EncoderSettings, detected: &str, out: &Path) {
    let args = build_recorder_args(
        RecordingFormat::Mp4,
        encoder,
        detected,
        video.base_width,
        video.base_height,
        video,
        &[RecorderAudio {
            track: 1,
            source: None,
        }],
        out,
        0,
        &AudioOutputSettings::default(),
    );
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg inicia");
    let frame = vec![0xFFu8; (video.base_width * video.base_height * 4) as usize];
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        // 1 s de vídeo: 30 quadros (a taxa de saída é a do VideoSettings, 29,97).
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
}

fn probe(path: &Path) -> std::collections::HashMap<String, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,r_frame_rate,color_space,color_range,color_primaries,color_transfer,pix_fmt",
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .expect("ffprobe roda");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Primeiro quadro decodificado em yuv420p (ou 10 bits) como bytes crus; só o plano Y importa aqui.
fn first_luma_sample(path: &Path, bytes_per_sample: usize) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt"])
        .arg(if bytes_per_sample == 2 {
            "yuv420p10le"
        } else {
            "yuv420p"
        })
        .arg("-")
        .output()
        .expect("ffmpeg decodifica");
    assert!(out.status.success());
    out.stdout
}

#[test]
fn scaled_rec709_limited_recording_is_tagged_and_converted() {
    if !tool_ok("ffmpeg") || !tool_ok("ffprobe") {
        eprintln!("ffmpeg/ffprobe ausentes: teste de vídeo pulado");
        return;
    }
    let video = VideoSettings {
        base_width: 1280,
        base_height: 720,
        output_width: 640,
        output_height: 360,
        scale_filter: ScaleFilter::Bilinear,
        fps_num: 30000,
        fps_den: 1001,
        color_space: ColorSpace::Rec709,
        color_range: ColorRange::Limited,
    };
    // Automático: usa o encoder que o FFmpeg tem (`test_encoder`), inclusive GPU.
    let encoder = EncoderSettings {
        kind: EncoderKind::Auto,
        codec: EncoderCodec::H264,
        ..EncoderSettings::default()
    };
    let out = temp_file("rec709", "mp4");
    record(&video, &encoder, &test_encoder(), &out);

    let info = probe(&out);
    assert_eq!(
        info.get("width").map(String::as_str),
        Some("640"),
        "{info:?}"
    );
    assert_eq!(
        info.get("height").map(String::as_str),
        Some("360"),
        "{info:?}"
    );
    assert_eq!(
        info.get("r_frame_rate").map(String::as_str),
        Some("30000/1001"),
        "{info:?}"
    );
    assert_eq!(
        info.get("color_space").map(String::as_str),
        Some("bt709"),
        "{info:?}"
    );
    assert_eq!(
        info.get("color_range").map(String::as_str),
        Some("tv"),
        "{info:?}"
    );

    // Branco BGRA full range deve virar Y = 235 (teto da faixa limitada BT.709), não 255.
    let luma = first_luma_sample(&out, 1);
    let y = luma[0];
    assert!(
        (231..=239).contains(&y),
        "luma do branco em faixa limitada deveria ser ~235, veio {y}"
    );
    let _ = std::fs::remove_file(&out);
}

#[test]
fn hdr_pq_hevc_recording_is_10_bit_and_bt2020() {
    if !tool_ok("ffmpeg") || !tool_ok("ffprobe") {
        eprintln!("ffmpeg/ffprobe ausentes: teste HDR pulado");
        return;
    }
    let encoder = EncoderSettings {
        kind: EncoderKind::X264,
        codec: EncoderCodec::Hevc,
        ..EncoderSettings::default()
    };
    // Sem libx265 no FFmpeg, o caminho HEVC não roda aqui: pula em vez de falhar.
    let has_x265 = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("libx265"))
        .unwrap_or(false);
    if !has_x265 {
        eprintln!("libx265 ausente: teste HDR pulado");
        return;
    }
    let video = VideoSettings {
        base_width: 640,
        base_height: 360,
        output_width: 640,
        output_height: 360,
        color_space: ColorSpace::Rec2100Pq,
        color_range: ColorRange::Limited,
        ..VideoSettings::default()
    };
    let out = temp_file("pq", "mp4");
    record(&video, &encoder, &test_encoder(), &out);
    let info = probe(&out);
    assert_eq!(
        info.get("pix_fmt").map(String::as_str),
        Some("yuv420p10le"),
        "{info:?}"
    );
    assert_eq!(
        info.get("color_space").map(String::as_str),
        Some("bt2020nc"),
        "{info:?}"
    );
    assert_eq!(
        info.get("color_transfer").map(String::as_str),
        Some("smpte2084"),
        "{info:?}"
    );
    assert_eq!(
        info.get("color_primaries").map(String::as_str),
        Some("bt2020"),
        "{info:?}"
    );
    let _ = std::fs::remove_file(&out);
}

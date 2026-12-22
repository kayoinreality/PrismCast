//! Teste de integração com o FFmpeg real: grava 1 s pela mesma montagem de argumentos do
//! gravador nativo (`build_recorder_args`) e confere a saída com o ffprobe.
//!
//! Pula (sem falhar) quando `ffmpeg` ou `ffprobe` não estão no PATH.

use prismcast_core::native_recorder::{build_recorder_args, RecorderAudio};
use prismcast_core::protocol::{
    AudioOutputSettings, ColorRange, ColorSpace, EncoderCodec, EncoderKind, EncoderSettings,
    EncoderTune, Multipass, RateControl, RecordingFormat, ScaleFilter, VideoSettings,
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
        false,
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

fn listed_encoders() -> String {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn small_video() -> VideoSettings {
    VideoSettings {
        base_width: 320,
        base_height: 240,
        ..VideoSettings::default()
    }
}

/// Todas as opções avançadas ligadas ao mesmo tempo.
fn advanced(kind: EncoderKind, codec: EncoderCodec, rate_control: RateControl) -> EncoderSettings {
    EncoderSettings {
        kind,
        codec,
        rate_control,
        bitrate_kbps: 3000,
        max_bitrate_kbps: 4500,
        buffer_kbps: 5000,
        tune: EncoderTune::Quality,
        lookahead: true,
        adaptive_quantization: true,
        multipass: Multipass::Full,
        ..EncoderSettings::default()
    }
}

#[test]
fn advanced_x264_options_reach_the_encoder() {
    if !tool_ok("ffmpeg") || !tool_ok("ffprobe") || !listed_encoders().contains(" libx264 ") {
        eprintln!("ffmpeg com libx264 ausente: teste pulado");
        return;
    }
    let mut encoder = advanced(EncoderKind::X264, EncoderCodec::H264, RateControl::Cbr);
    encoder.custom_options = "me=dia".into();
    let out = temp_file("advanced", "mp4");
    record(&small_video(), &encoder, "libx264", &out);
    let bytes = std::fs::read(&out).expect("ler a gravação");
    let _ = std::fs::remove_file(&out);
    // O x264 grava no arquivo os parâmetros que usou de fato.
    let start = bytes
        .windows(9)
        .position(|w| w == b"options: ")
        .expect("parâmetros do x264 no arquivo");
    let used = String::from_utf8_lossy(&bytes[start..(start + 1200).min(bytes.len())]).into_owned();
    for expected in ["vbv_bufsize=5000", "me=dia", "mbtree=1"] {
        assert!(used.contains(expected), "falta {expected}: {used}");
    }
    assert!(!used.contains("aq=0"), "{used}");
    assert!(!used.contains("rc_lookahead=0"), "{used}");
}

/// Sem a placa de vídeo o encoder não abre, mas o FFmpeg valida os nomes e os valores antes: erro de
/// opção aqui quebraria a transmissão no PC de quem tem a placa.
#[test]
fn advanced_hardware_options_are_known_to_ffmpeg() {
    let listed = listed_encoders();
    let backends = [
        (EncoderKind::Nvenc, "nvenc"),
        (EncoderKind::Qsv, "qsv"),
        (EncoderKind::Amf, "amf"),
        (EncoderKind::Vaapi, "vaapi"),
        (EncoderKind::VideoToolbox, "videotoolbox"),
    ];
    let codecs = [
        (EncoderCodec::H264, "h264"),
        (EncoderCodec::Hevc, "hevc"),
        (EncoderCodec::Av1, "av1"),
    ];
    let video = small_video();
    let frame = vec![255u8; (video.base_width * video.base_height * 4) as usize];
    for (kind, suffix) in backends {
        for (codec, prefix) in codecs {
            let name = format!("{prefix}_{suffix}");
            if !listed.contains(&format!(" {name} ")) {
                continue;
            }
            for rate in [RateControl::Cbr, RateControl::Vbr, RateControl::Cqp] {
                for tune in [
                    EncoderTune::Quality,
                    EncoderTune::LowLatency,
                    EncoderTune::UltraLowLatency,
                ] {
                    let mut encoder = advanced(kind, codec, rate);
                    encoder.tune = tune;
                    let out = temp_file(&name, "mp4");
                    let args = build_recorder_args(
                        RecordingFormat::Mp4,
                        &encoder,
                        &name,
                        video.base_width,
                        video.base_height,
                        &video,
                        &[RecorderAudio {
                            track: 1,
                            source: None,
                        }],
                        &out,
                        0,
                        &AudioOutputSettings::default(),
                        false,
                    );
                    assert!(args.contains(&name), "{name}: {args:?}");
                    let mut child = Command::new("ffmpeg")
                        .args(&args)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped())
                        .spawn()
                        .expect("iniciar o ffmpeg");
                    // O FFmpeg pode sair antes de ler: o que importa é a mensagem.
                    let _ = child.stdin.take().expect("stdin").write_all(&frame);
                    let output = child.wait_with_output().expect("esperar o ffmpeg");
                    let _ = std::fs::remove_file(&out);
                    let log = String::from_utf8_lossy(&output.stderr);
                    for bad in [
                        "Unrecognized option",
                        "Option not found",
                        "has not been used",
                        "Unable to parse",
                        "Undefined constant",
                        "Error setting option",
                        "out of range",
                        "Error applying encoder options",
                    ] {
                        assert!(
                            !log.contains(bad),
                            "{name} {rate:?} {tune:?}: {bad}\n{args:?}\n{log}"
                        );
                    }
                }
            }
        }
    }
}

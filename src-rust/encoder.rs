//! Argumentos de encoder de vídeo/áudio do FFmpeg a partir de [`EncoderSettings`].
//!
//! Dono: subagente "Encoder". Usado pela transmissão (`multistream.rs`) e pelo gravador
//! nativo (`native_recorder.rs`). Traduz as escolhas de encoder (tipo × codec), controle de
//! taxa, preset, perfil e B-frames para os flags específicos de cada família de encoder do
//! FFmpeg (software, NVIDIA NVENC, Intel QSV, AMD AMF, VAAPI e VideoToolbox).

use crate::multistream::{run_ffmpeg_probe, PROBE_TIMEOUT};
use crate::protocol::{
    ColorRange, ColorSpace, EncoderCodec, EncoderKind, EncoderPreset, EncoderProfile,
    EncoderSettings, RateControl, ScaleFilter, VideoSettings,
};

/// Encoders do FFmpeg que valem a pena testar. Cobre software e todas as famílias de
/// aceleração por hardware nas três codecs suportadas.
pub const ENCODER_CANDIDATES: &[&str] = &[
    "libx264",
    "libx265",
    "libsvtav1",
    "libopenh264",
    "h264_nvenc",
    "hevc_nvenc",
    "av1_nvenc",
    "h264_qsv",
    "hevc_qsv",
    "av1_qsv",
    "h264_amf",
    "hevc_amf",
    "av1_amf",
    "h264_vaapi",
    "hevc_vaapi",
    "av1_vaapi",
    "h264_videotoolbox",
    "hevc_videotoolbox",
];

/// Família de backend de um encoder final do FFmpeg. Define quais flags são válidos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    X264,
    X265,
    SvtAv1,
    OpenH264,
    Nvenc,
    Qsv,
    Amf,
    Vaapi,
    VideoToolbox,
}

/// Codec efetivamente produzida pelo encoder final (pode diferir da escolhida, ex. AV1 → HEVC no VideoToolbox).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutCodec {
    H264,
    Hevc,
    Av1,
}

fn software_name(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 => "libx264",
        EncoderCodec::Hevc => "libx265",
        EncoderCodec::Av1 => "libsvtav1",
    }
}

fn codec_prefix(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 => "h264",
        EncoderCodec::Hevc => "hevc",
        EncoderCodec::Av1 => "av1",
    }
}

fn videotoolbox_name(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 => "h264_videotoolbox",
        // O VideoToolbox não tem AV1: cai para HEVC.
        EncoderCodec::Hevc | EncoderCodec::Av1 => "hevc_videotoolbox",
    }
}

fn hw_name(suffix: &str, codec: EncoderCodec) -> String {
    if suffix == "videotoolbox" {
        return videotoolbox_name(codec).to_string();
    }
    format!("{}_{suffix}", codec_prefix(codec))
}

/// Nome do encoder FFmpeg para `kind` × `codec`. Em `Auto`, troca o prefixo de codec do
/// encoder H.264 `detected` (ex.: `h264_nvenc` → `hevc_nvenc`); sem detecção de hardware
/// usa a família x264 (`libx264` / `libx265` / `libsvtav1`).
pub fn ffmpeg_encoder_name(settings: &EncoderSettings, detected: &str) -> String {
    let codec = settings.codec;
    match settings.kind {
        EncoderKind::Auto => match detected.strip_prefix("h264_") {
            Some(suffix) => hw_name(suffix, codec),
            None => software_name(codec).to_string(),
        },
        EncoderKind::X264 => software_name(codec).to_string(),
        EncoderKind::OpenH264 => match codec {
            EncoderCodec::H264 => "libopenh264".to_string(),
            // OpenH264 só faz H.264: HEVC/AV1 usam a família x264.
            _ => software_name(codec).to_string(),
        },
        EncoderKind::Nvenc => hw_name("nvenc", codec),
        EncoderKind::Qsv => hw_name("qsv", codec),
        EncoderKind::Amf => hw_name("amf", codec),
        EncoderKind::Vaapi => hw_name("vaapi", codec),
        EncoderKind::VideoToolbox => videotoolbox_name(codec).to_string(),
    }
}

/// Classifica um nome final do FFmpeg em backend e codec de saída. Nomes desconhecidos
/// recebem os flags da família x264 (o único fallback seguro sem probe).
fn classify(name: &str) -> (Backend, OutCodec) {
    match name {
        "libx264" => (Backend::X264, OutCodec::H264),
        "libx265" => (Backend::X265, OutCodec::Hevc),
        "libsvtav1" => (Backend::SvtAv1, OutCodec::Av1),
        "libopenh264" => (Backend::OpenH264, OutCodec::H264),
        _ => {
            let out = if name.starts_with("hevc_") {
                OutCodec::Hevc
            } else if name.starts_with("av1_") {
                OutCodec::Av1
            } else {
                OutCodec::H264
            };
            let backend = if name.ends_with("_nvenc") {
                Backend::Nvenc
            } else if name.ends_with("_qsv") {
                Backend::Qsv
            } else if name.ends_with("_amf") {
                Backend::Amf
            } else if name.ends_with("_vaapi") {
                Backend::Vaapi
            } else if name.ends_with("_videotoolbox") {
                Backend::VideoToolbox
            } else {
                Backend::X264
            };
            (backend, out)
        }
    }
}

/// `true` quando o encoder final precisa do dispositivo VAAPI antes da entrada.
pub fn needs_vaapi_device(settings: &EncoderSettings, detected: &str) -> bool {
    ffmpeg_encoder_name(settings, detected).ends_with("_vaapi")
}

fn kbps_arg(kbps: u32) -> String {
    format!("{kbps}k")
}

/// `-b:v`, `-maxrate` e `-bufsize` (2× o pico), com o pico informado.
fn bitrate_block(kbps: u32, maxrate: u32) -> Vec<String> {
    vec![
        "-b:v".into(),
        kbps_arg(kbps),
        "-maxrate".into(),
        kbps_arg(maxrate),
        "-bufsize".into(),
        kbps_arg(maxrate.saturating_mul(2)),
    ]
}

/// Mapeia `cq` (0 = melhor, 51 = pior, escala x264) para a escala `-q:v` do VideoToolbox (1..100, maior = melhor).
fn videotoolbox_quality(cq: u32) -> String {
    100u32
        .saturating_sub(cq.saturating_mul(2))
        .clamp(1, 100)
        .to_string()
}

fn rate_control_args(
    backend: Backend,
    rc: RateControl,
    cq: u32,
    kbps: u32,
    max_kbps: u32,
) -> Vec<String> {
    let cq_str = cq.to_string();
    let cbr = || bitrate_block(kbps, kbps);
    let vbr = || bitrate_block(kbps, max_kbps);
    let s = |v: &str| v.to_string();

    match backend {
        Backend::X264 => match rc {
            RateControl::Cqp => vec![s("-crf"), cq_str],
            RateControl::Cbr => {
                let mut out = cbr();
                out.extend([
                    s("-tune"),
                    s("zerolatency"),
                    s("-x264-params"),
                    s("nal-hrd=cbr"),
                ]);
                out
            }
            RateControl::Vbr => vbr(),
        },
        Backend::X265 => match rc {
            RateControl::Cqp => vec![s("-crf"), cq_str],
            RateControl::Cbr => cbr(),
            RateControl::Vbr => vbr(),
        },
        // libsvtav1 (FFmpeg 6.x) rejeita -maxrate/-bufsize: usa só a taxa alvo.
        Backend::SvtAv1 => match rc {
            RateControl::Cqp => vec![s("-crf"), cq_str],
            RateControl::Cbr | RateControl::Vbr => vec![s("-b:v"), kbps_arg(kbps)],
        },
        // libopenh264 não tem um modo CQP confiável no FFmpeg: usa a taxa alvo.
        Backend::OpenH264 => match rc {
            RateControl::Cqp | RateControl::Cbr => cbr(),
            RateControl::Vbr => vbr(),
        },
        Backend::Nvenc => match rc {
            RateControl::Cqp => vec![s("-rc"), s("constqp"), s("-qp"), cq_str],
            RateControl::Cbr => [vec![s("-rc"), s("cbr")], cbr()].concat(),
            RateControl::Vbr => [vec![s("-rc"), s("vbr")], vbr()].concat(),
        },
        Backend::Qsv => match rc {
            RateControl::Cqp => vec![s("-global_quality"), cq_str],
            RateControl::Cbr => cbr(),
            RateControl::Vbr => vbr(),
        },
        Backend::Amf => match rc {
            RateControl::Cqp => vec![
                s("-rc"),
                s("cqp"),
                s("-qp_i"),
                cq_str.clone(),
                s("-qp_p"),
                cq_str,
            ],
            RateControl::Cbr => [vec![s("-rc"), s("cbr")], cbr()].concat(),
            RateControl::Vbr => [vec![s("-rc"), s("vbr_peak")], vbr()].concat(),
        },
        Backend::Vaapi => match rc {
            RateControl::Cqp => vec![s("-rc_mode"), s("CQP"), s("-qp"), cq_str],
            RateControl::Cbr => [vec![s("-rc_mode"), s("CBR")], cbr()].concat(),
            RateControl::Vbr => [vec![s("-rc_mode"), s("VBR")], vbr()].concat(),
        },
        Backend::VideoToolbox => match rc {
            RateControl::Cqp => vec![s("-q:v"), videotoolbox_quality(cq)],
            RateControl::Cbr => cbr(),
            RateControl::Vbr => vbr(),
        },
    }
}

fn preset_args(backend: Backend, preset: EncoderPreset) -> Vec<String> {
    let pair = |flag: &str, value: &str| vec![flag.to_string(), value.to_string()];
    match backend {
        Backend::X264 | Backend::X265 => {
            let v = match preset {
                EncoderPreset::Quality => "medium",
                EncoderPreset::Balanced => "veryfast",
                EncoderPreset::Performance => "ultrafast",
            };
            pair("-preset", v)
        }
        Backend::SvtAv1 => {
            let v = match preset {
                EncoderPreset::Quality => "6",
                EncoderPreset::Balanced => "8",
                EncoderPreset::Performance => "12",
            };
            pair("-preset", v)
        }
        Backend::Nvenc => {
            let v = match preset {
                EncoderPreset::Quality => "p7",
                EncoderPreset::Balanced => "p5",
                EncoderPreset::Performance => "p2",
            };
            let mut out = pair("-preset", v);
            if preset != EncoderPreset::Quality {
                out.extend(pair("-tune", "ll"));
            }
            out
        }
        Backend::Qsv => {
            let v = match preset {
                EncoderPreset::Quality => "slow",
                EncoderPreset::Balanced => "medium",
                EncoderPreset::Performance => "veryfast",
            };
            pair("-preset", v)
        }
        Backend::Amf => {
            let v = match preset {
                EncoderPreset::Quality => "quality",
                EncoderPreset::Balanced => "balanced",
                EncoderPreset::Performance => "speed",
            };
            pair("-quality", v)
        }
        Backend::OpenH264 | Backend::Vaapi | Backend::VideoToolbox => Vec::new(),
    }
}

fn profile_args(
    backend: Backend,
    out: OutCodec,
    profile: EncoderProfile,
    hdr: bool,
) -> Vec<String> {
    if backend == Backend::OpenH264 {
        return Vec::new();
    }
    let value = match out {
        OutCodec::H264 => match profile {
            EncoderProfile::Baseline => "baseline",
            EncoderProfile::Main => "main",
            EncoderProfile::High => "high",
        },
        // HEVC sempre Main; em HDR (10 bits) vira Main 10.
        OutCodec::Hevc if hdr => "main10",
        OutCodec::Hevc => "main",
        OutCodec::Av1 => return Vec::new(),
    };
    vec!["-profile:v".to_string(), value.to_string()]
}

/// `true` para os espaços HDR (Rec.2100 PQ e HLG), que pedem 10 bits e HEVC/AV1.
pub fn is_hdr(space: ColorSpace) -> bool {
    matches!(space, ColorSpace::Rec2100Pq | ColorSpace::Rec2100Hlg)
}

/// Taxa de quadros como o FFmpeg aceita: `30` ou fração `30000/1001`.
pub fn fps_string(num: u32, den: u32) -> String {
    if den <= 1 {
        num.to_string()
    } else {
        format!("{num}/{den}")
    }
}

/// Espaço de cor efetivamente usado. H.264 não carrega HDR: cai para Rec.709 com aviso.
pub fn effective_color_space(video: &VideoSettings, out_h264: bool) -> ColorSpace {
    if out_h264 && is_hdr(video.color_space) {
        log::warn!(
            "[encoder] HDR exige HEVC ou AV1; H.264 usa Rec.709 em vez de {:?}",
            video.color_space
        );
        return ColorSpace::Rec709;
    }
    video.color_space
}

fn scale_flags_name(filter: ScaleFilter) -> &'static str {
    match filter {
        ScaleFilter::Bilinear => "bilinear",
        ScaleFilter::Area => "area",
        ScaleFilter::Bicubic => "bicubic",
        ScaleFilter::Lanczos => "lanczos",
    }
}

fn matrix_name(space: ColorSpace) -> &'static str {
    match space {
        ColorSpace::Rec601 => "bt601",
        ColorSpace::Rec709 => "bt709",
        ColorSpace::Rec2100Pq | ColorSpace::Rec2100Hlg => "bt2020",
    }
}

fn range_name(range: ColorRange) -> &'static str {
    match range {
        ColorRange::Limited => "tv",
        ColorRange::Full => "pc",
    }
}

/// Formato de pixel default (sem aceleração) para o espaço de cor: 8 ou 10 bits.
fn default_pix_fmt(space: ColorSpace) -> &'static str {
    if is_hdr(space) {
        "yuv420p10le"
    } else {
        "yuv420p"
    }
}

/// Cadeia `-vf` da saída: `scale` (tamanho, filtro, matriz e faixa de cor) seguido do formato
/// de pixel. Sempre há conversão RGB→YUV, então a matriz precisa ir no `scale`; por isso o
/// `format=` vem depois (ele faz o `scale` converter para YUV com a matriz escolhida).
/// `format_tail` substitui o `format=` default (ex.: `format=nv12,hwupload` no VAAPI).
pub fn video_filter_chain(video: &VideoSettings, format_tail: Option<&str>) -> String {
    let tail = match format_tail {
        Some(t) => t.to_string(),
        None => format!("format={}", default_pix_fmt(video.color_space)),
    };
    format!(
        "scale={}:{}:flags={}:out_color_matrix={}:out_range={},{}",
        video.output_width,
        video.output_height,
        scale_flags_name(video.scale_filter),
        matrix_name(video.color_space),
        range_name(video.color_range),
        tail,
    )
}

/// Argumentos `-colorspace`/`-color_primaries`/`-color_trc`/`-color_range` (tags da saída).
pub fn color_tag_args(space: ColorSpace, range: ColorRange) -> Vec<String> {
    let (cs, prim, trc) = match space {
        ColorSpace::Rec601 => ("smpte170m", "smpte170m", "smpte170m"),
        ColorSpace::Rec709 => ("bt709", "bt709", "bt709"),
        ColorSpace::Rec2100Pq => ("bt2020nc", "bt2020", "smpte2084"),
        ColorSpace::Rec2100Hlg => ("bt2020nc", "bt2020", "arib-std-b67"),
    };
    let r = match range {
        ColorRange::Limited => "tv",
        ColorRange::Full => "pc",
    };
    [
        ("-colorspace", cs),
        ("-color_primaries", prim),
        ("-color_trc", trc),
        ("-color_range", r),
    ]
    .iter()
    .flat_map(|(k, v)| [(*k).to_string(), (*v).to_string()])
    .collect()
}

/// Pixel format de 10 bits para HDR: software (x265/SVT-AV1) usa `yuv420p10le`; hardware, `p010le`.
fn pix_fmt_for(backend: Backend, hdr: bool) -> &'static str {
    match (hdr, backend) {
        (false, _) => "yuv420p",
        (true, Backend::X265 | Backend::SvtAv1) => "yuv420p10le",
        (true, _) => "p010le",
    }
}

/// Núcleo do bloco de vídeo + áudio. `video = None` é o caminho WebM legado (sem escala, cor
/// ou fração de FPS); `Some` aplica [`VideoSettings`] inteiro.
fn encoder_args_core(
    settings: &EncoderSettings,
    detected: &str,
    fps_num: u32,
    fps_den: u32,
    video: Option<&VideoSettings>,
    bitrate_kbps: u32,
) -> Vec<String> {
    let name = ffmpeg_encoder_name(settings, detected);
    let (backend, out) = classify(&name);
    let fps_num = fps_num.max(1);
    let fps_den = fps_den.max(1);
    let fps_str = fps_string(fps_num, fps_den);
    let fps_real = f64::from(fps_num) / f64::from(fps_den);
    let gop = ((fps_real * f64::from(settings.keyint_sec.max(1))).round() as u32).max(1);
    let gop_str = gop.to_string();
    let max_kbps = settings.max_bitrate_kbps.max(bitrate_kbps);
    let color = video.map(|v| effective_color_space(v, out == OutCodec::H264));
    let hdr = color.is_some_and(is_hdr);

    let mut args: Vec<String> = vec!["-c:v".into(), name.clone()];
    args.extend(rate_control_args(
        backend,
        settings.rate_control,
        settings.cq,
        bitrate_kbps,
        max_kbps,
    ));
    args.extend(preset_args(backend, settings.preset));
    args.extend(profile_args(backend, out, settings.profile, hdr));

    // Baseline e OpenH264 não suportam B-frames.
    let no_bframes = backend == Backend::OpenH264
        || (out == OutCodec::H264 && settings.profile == EncoderProfile::Baseline);
    let bframes = if no_bframes { 0 } else { settings.bframes };
    args.extend(["-bf".into(), bframes.to_string()]);

    args.extend(["-g".into(), gop_str.clone(), "-keyint_min".into(), gop_str]);

    match (video, color) {
        (Some(v), Some(space)) => {
            let mut out_video = v.clone();
            out_video.color_space = space;
            // VAAPI exige o formato no dispositivo (NV12, ou P010 em HDR); o resto usa `-pix_fmt`.
            let pix = if backend == Backend::Vaapi {
                if hdr {
                    "p010le"
                } else {
                    "nv12"
                }
            } else {
                pix_fmt_for(backend, hdr)
            };
            let tail = if backend == Backend::Vaapi {
                format!("format={pix},hwupload")
            } else {
                format!("format={pix}")
            };
            args.extend(["-vf".into(), video_filter_chain(&out_video, Some(&tail))]);
            if backend != Backend::Vaapi {
                args.extend(["-pix_fmt".into(), pix.into()]);
            }
            args.extend(color_tag_args(space, v.color_range));
        }
        _ => {
            if backend == Backend::Vaapi {
                // VAAPI exige frames NV12 no dispositivo de hardware.
                args.extend(["-vf".into(), "format=nv12,hwupload".into()]);
            } else {
                args.extend(["-pix_fmt".into(), "yuv420p".into()]);
            }
        }
    }

    args.extend(["-r".into(), fps_str]);

    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        kbps_arg(settings.audio_bitrate_kbps),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
    ]);
    args
}

/// Argumentos de codificação de vídeo + áudio (`-c:v … -c:a aac …`) para `fps` inteiro, sem
/// escala nem tags de cor (caminho WebM legado).
///
/// `detected` é o encoder H.264 que o probe achou (`h264_nvenc`, `libx264`, …); `settings`
/// decide o encoder final (ver [`ffmpeg_encoder_name`]). `bitrate_kbps` é a taxa efetiva
/// (vinda do grupo/ABR na transmissão); o pico de VBR é `max(settings.max_bitrate_kbps, bitrate_kbps)`.
pub fn av_encoder_args(
    settings: &EncoderSettings,
    detected: &str,
    fps: u32,
    bitrate_kbps: u32,
) -> Vec<String> {
    encoder_args_core(settings, detected, fps.clamp(1, 240), 1, None, bitrate_kbps)
}

/// Argumentos de vídeo + áudio para a saída descrita por [`VideoSettings`]: FPS fracionário
/// (`-r 30000/1001`), GOP = round(fps × keyint), `-vf` de escala/cor e tags de cor.
pub fn av_encoder_args_video(
    settings: &EncoderSettings,
    detected: &str,
    video: &VideoSettings,
    bitrate_kbps: u32,
) -> Vec<String> {
    encoder_args_core(
        settings,
        detected,
        video.fps_num,
        video.fps_den,
        Some(video),
        bitrate_kbps,
    )
}

/// Testa cada encoder de [`ENCODER_CANDIDATES`] codificando 1 frame preto. Retorna os que funcionam,
/// na ordem da lista. Se o binário não existir, retorna vazio.
pub async fn probe_available_encoders(ffmpeg_bin: &str) -> Vec<String> {
    // Todos os candidatos em paralelo: um driver que trava custa no máximo um PROBE_TIMEOUT.
    let mut set = tokio::task::JoinSet::new();
    for (idx, &name) in ENCODER_CANDIDATES.iter().enumerate() {
        let bin = ffmpeg_bin.to_string();
        set.spawn(async move {
            let vaapi = name.ends_with("_vaapi");
            let mut args: Vec<&str> = vec!["-hide_banner", "-loglevel", "error"];
            if vaapi {
                args.extend(["-vaapi_device", "/dev/dri/renderD128"]);
            }
            args.extend([
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                name,
            ]);
            if vaapi {
                args.extend(["-vf", "format=nv12,hwupload"]);
            }
            args.extend(["-f", "null", "-"]);
            let ok = matches!(run_ffmpeg_probe(&bin, &args, PROBE_TIMEOUT).await, Ok(true));
            (idx, name, ok)
        });
    }
    let mut hits: Vec<(usize, &'static str)> = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok((idx, name, true)) = res {
            hits.push((idx, name));
        }
    }
    hits.sort_by_key(|(idx, _)| *idx);
    hits.into_iter().map(|(_, name)| name.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(
        kind: EncoderKind,
        codec: EncoderCodec,
        rc: RateControl,
        preset: EncoderPreset,
    ) -> EncoderSettings {
        EncoderSettings {
            kind,
            codec,
            rate_control: rc,
            preset,
            ..EncoderSettings::default()
        }
    }

    fn args_for(s: &EncoderSettings, detected: &str) -> Vec<String> {
        av_encoder_args(s, detected, 60, 6000)
    }

    fn value_of<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        value_of(args, flag) == Some(value)
    }

    fn has_token(args: &[String], token: &str) -> bool {
        args.iter().any(|a| a == token)
    }

    #[test]
    fn name_table_kind_times_codec() {
        use EncoderCodec::*;
        use EncoderKind::*;
        let cases: &[(EncoderKind, EncoderCodec, &str)] = &[
            (X264, H264, "libx264"),
            (X264, Hevc, "libx265"),
            (X264, Av1, "libsvtav1"),
            (OpenH264, H264, "libopenh264"),
            (OpenH264, Hevc, "libx265"),
            (OpenH264, Av1, "libsvtav1"),
            (Nvenc, H264, "h264_nvenc"),
            (Nvenc, Hevc, "hevc_nvenc"),
            (Nvenc, Av1, "av1_nvenc"),
            (Qsv, H264, "h264_qsv"),
            (Qsv, Hevc, "hevc_qsv"),
            (Qsv, Av1, "av1_qsv"),
            (Amf, H264, "h264_amf"),
            (Amf, Hevc, "hevc_amf"),
            (Amf, Av1, "av1_amf"),
            (Vaapi, H264, "h264_vaapi"),
            (Vaapi, Hevc, "hevc_vaapi"),
            (Vaapi, Av1, "av1_vaapi"),
            (VideoToolbox, H264, "h264_videotoolbox"),
            (VideoToolbox, Hevc, "hevc_videotoolbox"),
            (VideoToolbox, Av1, "hevc_videotoolbox"),
        ];
        for (kind, codec, expected) in cases {
            let s = EncoderSettings {
                kind: *kind,
                codec: *codec,
                ..EncoderSettings::default()
            };
            assert_eq!(
                ffmpeg_encoder_name(&s, "h264_nvenc"),
                *expected,
                "kind={kind:?} codec={codec:?}"
            );
        }
    }

    #[test]
    fn auto_swaps_codec_prefix_of_detected_encoder() {
        let mut s = EncoderSettings::default();
        assert_eq!(ffmpeg_encoder_name(&s, "h264_nvenc"), "h264_nvenc");
        s.codec = EncoderCodec::Hevc;
        assert_eq!(ffmpeg_encoder_name(&s, "h264_nvenc"), "hevc_nvenc");
        assert_eq!(ffmpeg_encoder_name(&s, "h264_amf"), "hevc_amf");
        assert_eq!(ffmpeg_encoder_name(&s, "h264_vaapi"), "hevc_vaapi");
        s.codec = EncoderCodec::Av1;
        assert_eq!(ffmpeg_encoder_name(&s, "h264_qsv"), "av1_qsv");
        assert_eq!(ffmpeg_encoder_name(&s, "libx264"), "libsvtav1");
        assert_eq!(ffmpeg_encoder_name(&s, ""), "libsvtav1");
        s.codec = EncoderCodec::H264;
        assert_eq!(ffmpeg_encoder_name(&s, "libx264"), "libx264");
        assert_eq!(ffmpeg_encoder_name(&s, ""), "libx264");
        assert_eq!(ffmpeg_encoder_name(&s, "nenhum"), "libx264");
    }

    #[test]
    fn explicit_kind_ignores_detected_encoder() {
        let s = settings(
            EncoderKind::X264,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "h264_nvenc");
        assert!(has_pair(&args, "-c:v", "libx264"));
        assert!(!has_token(&args, "h264_nvenc"));
    }

    #[test]
    fn x264_cbr_keeps_zerolatency_and_nal_hrd() {
        let s = settings(
            EncoderKind::X264,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "libx264");
        assert!(has_pair(&args, "-b:v", "6000k"));
        assert!(has_pair(&args, "-maxrate", "6000k"));
        assert!(has_pair(&args, "-bufsize", "12000k"));
        assert!(has_pair(&args, "-tune", "zerolatency"));
        assert!(has_pair(&args, "-x264-params", "nal-hrd=cbr"));
        assert!(has_pair(&args, "-preset", "veryfast"));
    }

    #[test]
    fn x264_vbr_uses_max_bitrate_as_peak() {
        let mut s = settings(
            EncoderKind::X264,
            EncoderCodec::H264,
            RateControl::Vbr,
            EncoderPreset::Quality,
        );
        s.max_bitrate_kbps = 9000;
        let args = args_for(&s, "libx264");
        assert!(has_pair(&args, "-b:v", "6000k"));
        assert!(has_pair(&args, "-maxrate", "9000k"));
        assert!(has_pair(&args, "-bufsize", "18000k"));
        assert!(has_pair(&args, "-preset", "medium"));
        assert!(!has_token(&args, "-tune"));
        assert!(!has_token(&args, "-x264-params"));
    }

    #[test]
    fn vbr_peak_never_below_target() {
        let mut s = EncoderSettings::default();
        s.rate_control = RateControl::Vbr;
        s.max_bitrate_kbps = 1000;
        let args = av_encoder_args(&s, "libx264", 60, 6000);
        assert!(has_pair(&args, "-maxrate", "6000k"));
    }

    #[test]
    fn x264_cqp_uses_crf_without_bitrate() {
        let mut s = settings(
            EncoderKind::X264,
            EncoderCodec::H264,
            RateControl::Cqp,
            EncoderPreset::Performance,
        );
        s.cq = 23;
        let args = args_for(&s, "libx264");
        assert!(has_pair(&args, "-crf", "23"));
        assert!(!has_token(&args, "-b:v"));
        assert!(!has_token(&args, "-maxrate"));
        assert!(has_pair(&args, "-preset", "ultrafast"));
    }

    #[test]
    fn x265_and_svtav1_rate_and_preset() {
        let s = settings(
            EncoderKind::X264,
            EncoderCodec::Hevc,
            RateControl::Cqp,
            EncoderPreset::Quality,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-c:v", "libx265"));
        assert!(has_pair(&args, "-crf", "20"));
        assert!(has_pair(&args, "-preset", "medium"));
        assert!(!has_token(&args, "-tune"));

        let s = settings(
            EncoderKind::X264,
            EncoderCodec::Av1,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-c:v", "libsvtav1"));
        assert!(has_pair(&args, "-preset", "8"));
        assert!(has_pair(&args, "-b:v", "6000k"));
        assert!(!has_token(&args, "-maxrate"));
        assert!(!has_token(&args, "-x264-params"));
        assert!(!has_token(&args, "-profile:v"));
    }

    #[test]
    fn openh264_no_profile_no_bframes_and_no_tune() {
        let mut s = settings(
            EncoderKind::OpenH264,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        s.bframes = 3;
        let args = args_for(&s, "libx264");
        assert!(has_pair(&args, "-c:v", "libopenh264"));
        assert!(!has_token(&args, "-profile:v"));
        assert!(has_pair(&args, "-bf", "0"));
        assert!(!has_token(&args, "-tune"));
        assert!(!has_token(&args, "-preset"));
        assert!(has_pair(&args, "-b:v", "6000k"));
    }

    #[test]
    fn nvenc_rate_control_and_presets() {
        let cases = [
            (RateControl::Cbr, EncoderPreset::Balanced, "cbr", "p5", true),
            (
                RateControl::Vbr,
                EncoderPreset::Performance,
                "vbr",
                "p2",
                true,
            ),
            (RateControl::Cbr, EncoderPreset::Quality, "cbr", "p7", false),
        ];
        for (rc, preset, rc_value, p, tune) in cases {
            let s = settings(EncoderKind::Nvenc, EncoderCodec::H264, rc, preset);
            let args = args_for(&s, "");
            assert!(has_pair(&args, "-c:v", "h264_nvenc"));
            assert!(has_pair(&args, "-rc", rc_value), "{rc:?}");
            assert!(has_pair(&args, "-preset", p));
            assert_eq!(has_pair(&args, "-tune", "ll"), tune, "{preset:?}");
        }
        let mut s = settings(
            EncoderKind::Nvenc,
            EncoderCodec::H264,
            RateControl::Cqp,
            EncoderPreset::Balanced,
        );
        s.cq = 18;
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc", "constqp"));
        assert!(has_pair(&args, "-qp", "18"));
        assert!(!has_token(&args, "-b:v"));
    }

    #[test]
    fn nvenc_default_matches_previous_skeleton() {
        let s = EncoderSettings {
            kind: EncoderKind::Nvenc,
            ..EncoderSettings::default()
        };
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc", "cbr"));
        assert!(has_pair(&args, "-preset", "p5"));
        assert!(has_pair(&args, "-tune", "ll"));
        assert!(has_pair(&args, "-bf", "2"));
        assert!(has_pair(&args, "-profile:v", "high"));
        assert!(has_pair(&args, "-pix_fmt", "yuv420p"));
    }

    #[test]
    fn qsv_rate_and_presets() {
        let s = settings(
            EncoderKind::Qsv,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Quality,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-preset", "slow"));
        assert!(has_pair(&args, "-b:v", "6000k"));
        assert!(!has_token(&args, "-rc"));

        let s = settings(
            EncoderKind::Qsv,
            EncoderCodec::Hevc,
            RateControl::Cqp,
            EncoderPreset::Performance,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-global_quality", "20"));
        assert!(has_pair(&args, "-preset", "veryfast"));
        assert!(!has_token(&args, "-b:v"));
    }

    #[test]
    fn amf_rate_control_modes() {
        let s = settings(
            EncoderKind::Amf,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc", "cbr"));
        assert!(has_pair(&args, "-quality", "balanced"));

        let s = settings(
            EncoderKind::Amf,
            EncoderCodec::H264,
            RateControl::Vbr,
            EncoderPreset::Performance,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc", "vbr_peak"));
        assert!(has_pair(&args, "-quality", "speed"));

        let mut s = settings(
            EncoderKind::Amf,
            EncoderCodec::Hevc,
            RateControl::Cqp,
            EncoderPreset::Quality,
        );
        s.cq = 25;
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc", "cqp"));
        assert!(has_pair(&args, "-qp_i", "25"));
        assert!(has_pair(&args, "-qp_p", "25"));
        assert!(has_pair(&args, "-quality", "quality"));
    }

    #[test]
    fn vaapi_uses_rc_mode_and_nv12_upload_filter() {
        let s = settings(
            EncoderKind::Vaapi,
            EncoderCodec::H264,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc_mode", "CBR"));
        assert!(has_pair(&args, "-vf", "format=nv12,hwupload"));
        assert!(!has_token(&args, "-pix_fmt"));
        assert!(!has_token(&args, "-preset"));

        let mut s = settings(
            EncoderKind::Vaapi,
            EncoderCodec::H264,
            RateControl::Cqp,
            EncoderPreset::Balanced,
        );
        s.cq = 30;
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc_mode", "CQP"));
        assert!(has_pair(&args, "-qp", "30"));

        let s = settings(
            EncoderKind::Vaapi,
            EncoderCodec::Hevc,
            RateControl::Vbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-rc_mode", "VBR"));
        assert!(has_pair(&args, "-c:v", "hevc_vaapi"));
    }

    #[test]
    fn videotoolbox_quality_mapping() {
        let s = settings(
            EncoderKind::VideoToolbox,
            EncoderCodec::H264,
            RateControl::Cqp,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        // cq padrão = 20 → 100 - 40 = 60
        assert!(has_pair(&args, "-q:v", "60"));
        assert!(!has_token(&args, "-b:v"));
        assert!(!has_token(&args, "-preset"));

        let mut s = s;
        s.cq = 0;
        assert!(has_pair(&av_encoder_args(&s, "", 60, 6000), "-q:v", "100"));
        s.cq = 51;
        assert!(has_pair(&av_encoder_args(&s, "", 60, 6000), "-q:v", "1"));
    }

    #[test]
    fn videotoolbox_av1_falls_back_to_hevc_args() {
        let s = settings(
            EncoderKind::VideoToolbox,
            EncoderCodec::Av1,
            RateControl::Cbr,
            EncoderPreset::Balanced,
        );
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-c:v", "hevc_videotoolbox"));
        assert!(has_pair(&args, "-profile:v", "main"));
    }

    #[test]
    fn profiles_for_h264_and_hevc() {
        let mut s = EncoderSettings::default();
        s.profile = EncoderProfile::Main;
        assert!(has_pair(&args_for(&s, "libx264"), "-profile:v", "main"));
        s.profile = EncoderProfile::High;
        assert!(has_pair(&args_for(&s, "libx264"), "-profile:v", "high"));
        s.profile = EncoderProfile::Baseline;
        assert!(has_pair(&args_for(&s, "libx264"), "-profile:v", "baseline"));

        s.codec = EncoderCodec::Hevc;
        s.profile = EncoderProfile::Baseline;
        assert!(has_pair(&args_for(&s, ""), "-profile:v", "main"));
    }

    #[test]
    fn baseline_forces_zero_bframes() {
        let mut s = EncoderSettings::default();
        s.profile = EncoderProfile::Baseline;
        s.bframes = 3;
        assert!(has_pair(&args_for(&s, "libx264"), "-bf", "0"));
        s.profile = EncoderProfile::High;
        assert!(has_pair(&args_for(&s, "libx264"), "-bf", "3"));
    }

    #[test]
    fn keyframe_interval_follows_fps_and_keyint() {
        let mut s = EncoderSettings::default();
        s.keyint_sec = 4;
        let args = av_encoder_args(&s, "libx264", 30, 6000);
        assert!(has_pair(&args, "-g", "120"));
        assert!(has_pair(&args, "-keyint_min", "120"));
        assert!(has_pair(&args, "-r", "30"));
    }

    #[test]
    fn audio_arguments_follow_settings() {
        let mut s = EncoderSettings::default();
        s.audio_bitrate_kbps = 192;
        let args = args_for(&s, "libx264");
        assert!(has_pair(&args, "-c:a", "aac"));
        assert!(has_pair(&args, "-b:a", "192k"));
        assert!(has_pair(&args, "-ar", "48000"));
        assert!(has_pair(&args, "-ac", "2"));
    }

    #[test]
    fn default_settings_reproduce_x264_stream_baseline() {
        let args = args_for(&EncoderSettings::default(), "libx264");
        assert!(has_pair(&args, "-c:v", "libx264"));
        assert!(has_pair(&args, "-preset", "veryfast"));
        assert!(has_pair(&args, "-profile:v", "high"));
        assert!(has_pair(&args, "-pix_fmt", "yuv420p"));
        assert!(has_pair(&args, "-g", "120"));
        assert!(has_pair(&args, "-b:a", "160k"));
    }

    #[test]
    fn needs_vaapi_device_tracks_final_encoder() {
        let mut s = EncoderSettings::default();
        assert!(!needs_vaapi_device(&s, "libx264"));
        s.kind = EncoderKind::Vaapi;
        assert!(needs_vaapi_device(&s, "libx264"));
        s.kind = EncoderKind::Auto;
        assert!(needs_vaapi_device(&s, "h264_vaapi"));
    }

    #[test]
    fn candidates_are_unique_and_cover_all_families() {
        let mut seen = std::collections::HashSet::new();
        for name in ENCODER_CANDIDATES {
            assert!(seen.insert(*name), "duplicado: {name}");
        }
        for needle in [
            "libx264",
            "libx265",
            "libsvtav1",
            "libopenh264",
            "_nvenc",
            "_qsv",
            "_amf",
            "_vaapi",
            "_videotoolbox",
        ] {
            assert!(
                ENCODER_CANDIDATES.iter().any(|n| n.contains(needle)),
                "faltando {needle}"
            );
        }
    }

    #[tokio::test]
    async fn probe_missing_binary_returns_empty() {
        let found = probe_available_encoders("/nonexistent/prismcast-ffmpeg-xyz").await;
        assert!(found.is_empty());
    }

    fn video(
        out: (u32, u32),
        filter: ScaleFilter,
        fps: (u32, u32),
        space: ColorSpace,
        range: ColorRange,
    ) -> VideoSettings {
        VideoSettings {
            base_width: 1280,
            base_height: 720,
            output_width: out.0,
            output_height: out.1,
            scale_filter: filter,
            fps_num: fps.0,
            fps_den: fps.1,
            color_space: space,
            color_range: range,
        }
    }

    #[test]
    fn fps_string_accepts_fractions() {
        assert_eq!(fps_string(30, 1), "30");
        assert_eq!(fps_string(30000, 1001), "30000/1001");
        assert_eq!(fps_string(60, 0), "60");
    }

    #[test]
    fn filter_chain_scales_with_flags_matrix_and_range() {
        let v = video(
            (640, 360),
            ScaleFilter::Lanczos,
            (30, 1),
            ColorSpace::Rec709,
            ColorRange::Limited,
        );
        assert_eq!(
            video_filter_chain(&v, None),
            "scale=640:360:flags=lanczos:out_color_matrix=bt709:out_range=tv,format=yuv420p"
        );
        let full = video(
            (1280, 720),
            ScaleFilter::Area,
            (30, 1),
            ColorSpace::Rec601,
            ColorRange::Full,
        );
        assert_eq!(
            video_filter_chain(&full, Some("format=nv12,hwupload")),
            "scale=1280:720:flags=area:out_color_matrix=bt601:out_range=pc,format=nv12,hwupload"
        );
    }

    #[test]
    fn filter_chain_flags_for_every_scale_filter() {
        for (f, name) in [
            (ScaleFilter::Bilinear, "bilinear"),
            (ScaleFilter::Area, "area"),
            (ScaleFilter::Bicubic, "bicubic"),
            (ScaleFilter::Lanczos, "lanczos"),
        ] {
            let v = video((2, 2), f, (30, 1), ColorSpace::Rec709, ColorRange::Limited);
            assert!(video_filter_chain(&v, None).contains(&format!("flags={name}")));
        }
    }

    #[test]
    fn color_tags_for_every_space_and_range() {
        let cases = [
            (ColorSpace::Rec601, "smpte170m", "smpte170m", "smpte170m"),
            (ColorSpace::Rec709, "bt709", "bt709", "bt709"),
            (ColorSpace::Rec2100Pq, "bt2020nc", "bt2020", "smpte2084"),
            (ColorSpace::Rec2100Hlg, "bt2020nc", "bt2020", "arib-std-b67"),
        ];
        for (space, cs, prim, trc) in cases {
            for (range, r) in [(ColorRange::Limited, "tv"), (ColorRange::Full, "pc")] {
                let args = color_tag_args(space, range);
                let expected = [
                    "-colorspace",
                    cs,
                    "-color_primaries",
                    prim,
                    "-color_trc",
                    trc,
                    "-color_range",
                    r,
                ];
                assert_eq!(args, expected, "space={space:?} range={range:?}");
            }
        }
    }

    #[test]
    fn hdr_is_rejected_for_h264_and_falls_back_to_rec709() {
        let hdr = video(
            (1280, 720),
            ScaleFilter::Bicubic,
            (30, 1),
            ColorSpace::Rec2100Pq,
            ColorRange::Limited,
        );
        assert_eq!(effective_color_space(&hdr, true), ColorSpace::Rec709);
        assert_eq!(effective_color_space(&hdr, false), ColorSpace::Rec2100Pq);
        let sdr = VideoSettings {
            color_space: ColorSpace::Rec601,
            ..hdr.clone()
        };
        assert_eq!(effective_color_space(&sdr, true), ColorSpace::Rec601);
    }

    #[test]
    fn video_args_use_fractional_fps_gop_and_scale() {
        let s = EncoderSettings {
            kind: EncoderKind::X264,
            codec: EncoderCodec::H264,
            keyint_sec: 2,
            ..EncoderSettings::default()
        };
        let v = video(
            (640, 360),
            ScaleFilter::Bicubic,
            (30000, 1001),
            ColorSpace::Rec709,
            ColorRange::Limited,
        );
        let args = av_encoder_args_video(&s, "", &v, 4000);
        assert!(has_pair(&args, "-r", "30000/1001"));
        // 29,97 × 2 s = 59,94 → 60 quadros de GOP.
        assert!(has_pair(&args, "-g", "60"));
        assert!(has_pair(&args, "-keyint_min", "60"));
        assert!(has_pair(&args, "-color_range", "tv"));
        assert!(has_pair(&args, "-colorspace", "bt709"));
        assert!(has_pair(&args, "-pix_fmt", "yuv420p"));
        let vf = value_of(&args, "-vf").unwrap();
        assert!(vf.starts_with("scale=640:360:flags=bicubic"), "{vf}");
        assert!(has_token(&args, "-c:v"));
    }

    #[test]
    fn hdr_hevc_uses_main10_and_10_bit_pixels() {
        let hevc = EncoderSettings {
            kind: EncoderKind::X264,
            codec: EncoderCodec::Hevc,
            ..EncoderSettings::default()
        };
        let v = video(
            (1920, 1080),
            ScaleFilter::Bicubic,
            (60, 1),
            ColorSpace::Rec2100Hlg,
            ColorRange::Limited,
        );
        let args = av_encoder_args_video(&hevc, "", &v, 12000);
        assert!(has_pair(&args, "-profile:v", "main10"));
        assert!(has_pair(&args, "-pix_fmt", "yuv420p10le"));
        assert!(has_pair(&args, "-color_trc", "arib-std-b67"));
        let vf = value_of(&args, "-vf").unwrap();
        assert!(vf.ends_with(",format=yuv420p10le"), "{vf}");
        assert!(vf.contains("out_color_matrix=bt2020"));

        let nvenc = EncoderSettings {
            kind: EncoderKind::Nvenc,
            codec: EncoderCodec::Hevc,
            ..EncoderSettings::default()
        };
        let args = av_encoder_args_video(&nvenc, "", &v, 12000);
        assert!(has_pair(&args, "-pix_fmt", "p010le"));
    }

    #[test]
    fn hdr_h264_request_encodes_rec709_8_bit() {
        let s = EncoderSettings {
            kind: EncoderKind::X264,
            codec: EncoderCodec::H264,
            ..EncoderSettings::default()
        };
        let v = video(
            (1280, 720),
            ScaleFilter::Bicubic,
            (30, 1),
            ColorSpace::Rec2100Pq,
            ColorRange::Full,
        );
        let args = av_encoder_args_video(&s, "", &v, 6000);
        assert!(has_pair(&args, "-color_trc", "bt709"));
        assert!(has_pair(&args, "-pix_fmt", "yuv420p"));
        assert!(!args.iter().any(|a| a == "smpte2084"));
    }

    #[test]
    fn vaapi_keeps_hwupload_chain_after_scale() {
        let s = EncoderSettings {
            kind: EncoderKind::Vaapi,
            codec: EncoderCodec::H264,
            ..EncoderSettings::default()
        };
        let v = video(
            (640, 360),
            ScaleFilter::Bilinear,
            (30, 1),
            ColorSpace::Rec709,
            ColorRange::Limited,
        );
        let args = av_encoder_args_video(&s, "h264_vaapi", &v, 3000);
        let vf = value_of(&args, "-vf").unwrap();
        assert!(vf.starts_with("scale=640:360"), "{vf}");
        assert!(vf.ends_with(",format=nv12,hwupload"), "{vf}");
        assert!(!args.iter().any(|a| a == "-pix_fmt"));
    }

    #[test]
    fn legacy_args_keep_integer_fps_without_scale_or_tags() {
        let s = EncoderSettings::default();
        let args = av_encoder_args(&s, "libx264", 60, 6000);
        assert!(has_pair(&args, "-r", "60"));
        assert!(!args.iter().any(|a| a == "-vf" || a == "-color_range"));
    }
}

//! Argumentos de encoder de vídeo/áudio do FFmpeg a partir de [`EncoderSettings`].
//!
//! Dono: subagente "Encoder". Usado pela transmissão (`multistream.rs`) e pelo gravador
//! nativo (`native_recorder.rs`). Traduz as escolhas de encoder (tipo × codec), controle de
//! taxa, preset, perfil e B-frames para os flags específicos de cada família de encoder do
//! FFmpeg (software, NVIDIA NVENC, Intel QSV, AMD AMF, VAAPI e VideoToolbox).

use crate::multistream::{run_ffmpeg_probe, PROBE_TIMEOUT};
use crate::protocol::{
    AudioOutputSettings, ChannelLayout, ColorRange, ColorSpace, EncoderCodec, EncoderKind,
    EncoderPreset, EncoderProfile, EncoderSettings, EncoderTune, Multipass, RateControl,
    ScaleFilter, VideoSettings,
};
use std::fmt::Write as _;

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

/// Software disponível num FFmpeg LGPL (sem libx264/libx265): OpenH264 para H.264 e também
/// para HEVC (não há encoder HEVC de software suportado), SVT-AV1 para AV1.
fn lgpl_software_name(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 | EncoderCodec::Hevc => "libopenh264",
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
    // O probe só devolve `libopenh264` quando o libx264 não funcionou (FFmpeg LGPL, como o
    // empacotado): aí a família x264/x265 não existe e pedir por ela quebra a gravação.
    let no_x264 = detected == "libopenh264";
    match settings.kind {
        EncoderKind::Auto | EncoderKind::X264 if no_x264 => lgpl_software_name(codec).to_string(),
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

/// Taxa AAC padrão (`EncoderSettings::audio_bitrate_kbps`). Só ela é escalada por canal (ver
/// [`audio_output_args`]); taxa escolhida pelo usuário é sempre respeitada.
pub const DEFAULT_AUDIO_BITRATE_KBPS: u32 = 160;

/// Codec de áudio do destino. O mesmo `AudioOutputSettings` vira AAC em RTMP/SRT/MP4/MOV/MKV
/// e Opus em WHIP e WebM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Aac,
    Opus,
}

/// Para onde vai o áudio. A transmissão (RTMP/FLV, SRT e WHIP) fica em estéreo no máximo;
/// a gravação recebe o layout completo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSink {
    Stream,
    Recording,
}

/// Destino de áudio de um processo FFmpeg: layout/taxa do usuário, codec e sink, mais um filtro
/// opcional que roda antes do layout (ex.: `aresample=async=1000`) na mesma cadeia `-af`.
#[derive(Debug, Clone, Copy)]
pub struct AudioTarget<'a> {
    pub output: &'a AudioOutputSettings,
    pub codec: AudioCodec,
    pub sink: AudioSink,
    pub prefilter: Option<&'a str>,
}

/// Canais de um layout (`2.1` = FL, FR, LFE; `4.0` = FL, FR, FC, BC; `5.1` = seis canais…).
pub fn layout_channels(layout: ChannelLayout) -> u32 {
    match layout {
        ChannelLayout::Mono => 1,
        ChannelLayout::Stereo => 2,
        ChannelLayout::TwoPointOne => 3,
        ChannelLayout::Quad => 4,
        ChannelLayout::FourPointOne => 5,
        ChannelLayout::FivePointOne => 6,
        ChannelLayout::SevenPointOne => 8,
    }
}

/// Layout que o FFmpeg recebe, com o nome que aparece no arquivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CodedLayout {
    name: &'static str,
    channels: u32,
}

/// Layout codificado para o codec. AAC e Opus não têm todos os layouts do OBS:
/// - 2.1 vira `3.0` no Opus (o Opus não aceita LFE com três canais); AAC mantém `2.1`.
/// - 4.0 vira `quad` no Opus (frente e traseiras, sem centro); AAC mantém `4.0`.
/// - 4.1 vira `5.0` nos dois: não há 4.1 (cinco canais com LFE) nem no AAC nem no Opus. O LFE,
///   que fica em silêncio, é descartado.
///
/// Os canais frontais (FL, FR) ficam sempre nas posições 0 e 1, então o `pan` não muda de forma.
fn coded_layout(layout: ChannelLayout, codec: AudioCodec, sink: AudioSink) -> CodedLayout {
    let (name, channels) = match (effective_layout(layout, sink), codec) {
        (ChannelLayout::Mono, _) => ("mono", 1),
        (ChannelLayout::Stereo, _) => ("stereo", 2),
        (ChannelLayout::TwoPointOne, AudioCodec::Aac) => ("2.1", 3),
        (ChannelLayout::TwoPointOne, AudioCodec::Opus) => ("3.0", 3),
        (ChannelLayout::Quad, AudioCodec::Aac) => ("4.0", 4),
        (ChannelLayout::Quad, AudioCodec::Opus) => ("quad", 4),
        (ChannelLayout::FourPointOne, _) => ("5.0", 5),
        (ChannelLayout::FivePointOne, _) => ("5.1", 6),
        (ChannelLayout::SevenPointOne, _) => ("7.1", 8),
    };
    CodedLayout { name, channels }
}

/// Layout que efetivamente sai: a transmissão nunca passa de estéreo (mono continua mono).
pub fn effective_layout(layout: ChannelLayout, sink: AudioSink) -> ChannelLayout {
    match sink {
        AudioSink::Stream if layout_channels(layout) > 2 => ChannelLayout::Stereo,
        _ => layout,
    }
}

/// Taxa de amostragem que sai: Opus só existe em 48 kHz; AAC segue a escolha (44,1 ou 48 kHz).
pub fn audio_sample_rate(out: &AudioOutputSettings, codec: AudioCodec) -> u32 {
    match codec {
        AudioCodec::Opus => 48_000,
        AudioCodec::Aac if out.sample_rate == 44_100 => 44_100,
        AudioCodec::Aac => 48_000,
    }
}

/// Filtro de canais (`pan`) que leva a entrada estéreo (FL, FR) ao layout de saída. Frente
/// esquerda e direita recebem o programa; os demais canais (centro, LFE, traseiros) ficam em
/// silêncio, como o OBS faz com fontes estéreo. Mono é a média dos dois lados. `None` quando
/// a saída já é estéreo.
pub fn audio_pan_filter(
    out: &AudioOutputSettings,
    codec: AudioCodec,
    sink: AudioSink,
) -> Option<String> {
    let coded = coded_layout(out.channel_layout, codec, sink);
    match coded.name {
        "stereo" => None,
        "mono" => Some("pan=mono|c0=0.5*c0+0.5*c1".to_string()),
        name => {
            // `0*c0` é a forma aceita pelo `pan` do FFmpeg para um canal em silêncio.
            let mut filter = format!("pan={name}|c0=c0|c1=c1");
            for ch in 2..coded.channels {
                let _ = write!(filter, "|c{ch}=0*c0");
            }
            Some(filter)
        }
    }
}

/// Avisos para o log quando a escolha do usuário não é aplicada como foi pedida (transmissão
/// em layout multicanal, Opus em 44,1 kHz, 4.1 que vira 5.0). Vazio quando tudo sai como
/// configurado.
pub fn audio_output_notes(
    out: &AudioOutputSettings,
    codec: AudioCodec,
    sink: AudioSink,
) -> Vec<String> {
    let mut notes = Vec::new();
    if codec == AudioCodec::Opus && out.sample_rate == 44_100 {
        notes.push("Opus aceita só 48 kHz: taxa de áudio 44,1 kHz trocada por 48 kHz.".to_string());
    }
    if sink == AudioSink::Stream && layout_channels(out.channel_layout) > 2 {
        notes.push(format!(
            "Transmissão usa no máximo estéreo: layout {} sai como estéreo (gravações mantêm o layout completo).",
            coded_layout(out.channel_layout, codec, AudioSink::Recording).name
        ));
    }
    if effective_layout(out.channel_layout, sink) == ChannelLayout::FourPointOne {
        notes.push(
            "Layout 4.1 não existe em AAC nem em Opus: sai como 5.0 (o LFE, em silêncio, é descartado)."
                .to_string(),
        );
    }
    notes
}

/// Argumentos de áudio do destino: `-c:a`, `-b:a`, `-ar`, `-ac`, `-mapping_family` (Opus com
/// mais de dois canais) e uma única `-af` com o `prefilter` seguido do `pan`.
///
/// Escolhas:
/// - `-ac N` e `-channel_layout <nome>` juntos. Sem o nome, o FFmpeg escolhe o layout padrão
///   para N canais, e para 3 canais esse padrão é 2.1, que o Opus recusa (o `pan` já declarou
///   3.0). `-channel_layout` é o nome antigo da opção; `-ch_layout` veio com o FFmpeg 5.1.
///   Verificado com o FFmpeg 6.1; 4.x e 5.x não foram testados.
/// - AAC escala a taxa padrão pelo número de pares de canais (`ceil(canais / 2)`): 160 kbps
///   vira 320 em 2.1/4.0, 480 em 4.1/5.1 e 640 em 7.1. Taxa diferente da padrão é respeitada.
/// - Opus não escala a taxa: vale a do usuário para qualquer layout.
pub fn audio_output_args(target: AudioTarget<'_>, bitrate_kbps: u32) -> Vec<String> {
    let out = target.output;
    let coded = coded_layout(out.channel_layout, target.codec, target.sink);
    let channels = coded.channels;
    let rate = audio_sample_rate(out, target.codec);

    let (codec_name, bitrate) = match target.codec {
        AudioCodec::Aac => {
            let scaled = if channels > 2 && bitrate_kbps == DEFAULT_AUDIO_BITRATE_KBPS {
                DEFAULT_AUDIO_BITRATE_KBPS * channels.div_ceil(2)
            } else {
                bitrate_kbps
            };
            ("aac", scaled)
        }
        AudioCodec::Opus => ("libopus", bitrate_kbps),
    };

    let mut args: Vec<String> = vec![
        "-c:a".into(),
        codec_name.into(),
        "-b:a".into(),
        kbps_arg(bitrate),
        "-ar".into(),
        rate.to_string(),
        "-ac".into(),
        channels.to_string(),
        "-channel_layout".into(),
        coded.name.into(),
    ];
    if target.codec == AudioCodec::Opus && channels > 2 {
        args.extend(["-mapping_family".into(), "1".into()]);
    }

    let mut chain: Vec<String> = target.prefilter.map(str::to_string).into_iter().collect();
    chain.extend(audio_pan_filter(out, target.codec, target.sink));
    if !chain.is_empty() {
        args.extend(["-af".into(), chain.join(",")]);
    }
    args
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

/// Qualidade constante na escala do encoder. No AV1 o índice vai de 0 a 255: como no OBS, o valor de
/// 0 a 51 da tela é multiplicado por 4 (cru, 20 daria um arquivo quase sem perdas e enorme).
fn constant_qp(backend: Backend, out: OutCodec, cq: u32) -> u32 {
    let av1_index =
        out == OutCodec::Av1 && matches!(backend, Backend::Nvenc | Backend::Amf | Backend::Vaapi);
    if av1_index {
        (cq * 4).clamp(1, 255)
    } else {
        cq
    }
}

fn rate_control_args(
    backend: Backend,
    out: OutCodec,
    rc: RateControl,
    cq: u32,
    kbps: u32,
    max_kbps: u32,
) -> Vec<String> {
    let cq_str = constant_qp(backend, out, cq).to_string();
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
            // O `av1_vaapi` não tem `-qp`: ele lê a qualidade global.
            RateControl::Cqp if out == OutCodec::Av1 => {
                vec![s("-rc_mode"), s("CQP"), s("-global_quality"), cq_str]
            }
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

/// Troca o valor de `flag`, ou acrescenta o par se ele não existe.
fn set_arg(args: &mut Vec<String>, flag: &str, value: &str) {
    match args.iter().position(|a| a == flag) {
        Some(i) if i + 1 < args.len() => args[i + 1] = value.to_string(),
        _ => args.extend([flag.to_string(), value.to_string()]),
    }
}

fn remove_arg(args: &mut Vec<String>, flag: &str) {
    if let Some(i) = args.iter().position(|a| a == flag) {
        args.drain(i..(i + 2).min(args.len()));
    }
}

/// `(flag, valor)` do ajuste fino em cada encoder. `None` = o encoder não tem esse ajuste.
fn tune_arg(backend: Backend, tune: EncoderTune) -> Option<(&'static str, &'static str)> {
    use EncoderTune as T;
    match (backend, tune) {
        (Backend::Nvenc, T::Quality) => Some(("-tune", "hq")),
        (Backend::Nvenc, T::LowLatency) => Some(("-tune", "ll")),
        (Backend::Nvenc, T::UltraLowLatency) => Some(("-tune", "ull")),
        (Backend::Amf, T::Quality) => Some(("-usage", "transcoding")),
        (Backend::Amf, T::LowLatency) => Some(("-usage", "lowlatency")),
        (Backend::Amf, T::UltraLowLatency) => Some(("-usage", "ultralowlatency")),
        (Backend::X264 | Backend::X265, T::LowLatency | T::UltraLowLatency) => {
            Some(("-tune", "zerolatency"))
        }
        (Backend::X264, T::Film) => Some(("-tune", "film")),
        (Backend::X264 | Backend::X265, T::Animation) => Some(("-tune", "animation")),
        _ => None,
    }
}

/// Recursos avançados que o encoder final aceita (a interface esconde os outros).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderFeatures {
    pub tunes: Vec<EncoderTune>,
    /// Aceita o tamanho do buffer (VBV) em CBR e VBR.
    pub buffer: bool,
    pub lookahead: bool,
    pub adaptive_quantization: bool,
    pub multipass: bool,
}

pub fn encoder_features(settings: &EncoderSettings, detected: &str) -> EncoderFeatures {
    let (backend, out) = classify(&ffmpeg_encoder_name(settings, detected));
    use EncoderTune as T;
    let mut tunes = vec![T::Auto];
    // No x264, "Qualidade" é tirar o `zerolatency` que o CBR liga por padrão.
    if matches!(backend, Backend::X264 | Backend::X265) {
        tunes.push(T::Quality);
    }
    for tune in [
        T::Quality,
        T::LowLatency,
        T::UltraLowLatency,
        T::Film,
        T::Animation,
    ] {
        // x264/x265 têm um só modo de baixa latência.
        let duplicate =
            tune == T::UltraLowLatency && matches!(backend, Backend::X264 | Backend::X265);
        if !duplicate && tune_arg(backend, tune).is_some() {
            tunes.push(tune);
        }
    }
    let x26x = matches!(backend, Backend::X264 | Backend::X265);
    EncoderFeatures {
        tunes,
        buffer: settings.rate_control != RateControl::Cqp && backend != Backend::SvtAv1,
        lookahead: x26x
            || matches!(backend, Backend::Nvenc | Backend::Amf)
            || (backend == Backend::Qsv && out == OutCodec::H264),
        adaptive_quantization: x26x
            || backend == Backend::Nvenc
            || (backend == Backend::Amf && out != OutCodec::Av1),
        multipass: backend == Backend::Nvenc,
    }
}

/// Opções avançadas (estilo OBS). Com os valores padrão não muda nenhum argumento.
fn apply_advanced(
    args: &mut Vec<String>,
    backend: Backend,
    out: OutCodec,
    settings: &EncoderSettings,
) {
    let x26x = matches!(backend, Backend::X264 | Backend::X265);
    match (tune_arg(backend, settings.tune), settings.tune) {
        (Some((flag, value)), _) => set_arg(args, flag, value),
        (None, EncoderTune::Quality) if x26x => remove_arg(args, "-tune"),
        _ => {}
    }
    // Só onde o modo atual já usa um buffer (CQP e SVT-AV1 não usam).
    if settings.buffer_kbps > 0 && args.iter().any(|a| a == "-bufsize") {
        set_arg(args, "-bufsize", &kbps_arg(settings.buffer_kbps));
    }
    if settings.lookahead {
        match backend {
            // `zerolatency` desliga a análise à frente; o valor explícito a religa.
            Backend::X264 => set_arg(args, "-rc-lookahead", "40"),
            Backend::X265 => add_codec_param(args, "-x265-params", "rc-lookahead=40"),
            Backend::Nvenc => set_arg(args, "-rc-lookahead", "32"),
            Backend::Amf => set_arg(args, "-preanalysis", "true"),
            Backend::Qsv if out == OutCodec::H264 => {
                set_arg(args, "-look_ahead", "1");
                set_arg(args, "-look_ahead_depth", "40");
            }
            _ => {}
        }
    }
    if settings.adaptive_quantization {
        match backend {
            // Modo 3: como o padrão, com mais bits nas áreas escuras, onde o bloco aparece.
            Backend::X264 => set_arg(args, "-aq-mode", "3"),
            Backend::X265 => add_codec_param(args, "-x265-params", "aq-mode=3"),
            Backend::Nvenc => {
                set_arg(args, "-spatial-aq", "1");
                set_arg(args, "-temporal-aq", "1");
            }
            Backend::Amf if out != OutCodec::Av1 => set_arg(args, "-vbaq", "true"),
            _ => {}
        }
    }
    if backend == Backend::Nvenc {
        match settings.multipass {
            Multipass::Off => {}
            Multipass::Quarter => set_arg(args, "-multipass", "qres"),
            Multipass::Full => set_arg(args, "-multipass", "fullres"),
        }
    }
    for (key, value) in parse_custom_options(backend, &settings.custom_options).accepted {
        match codec_params_flag(backend) {
            Some(flag) => add_codec_param(args, flag, &format!("{key}={value}")),
            None => set_arg(args, &format!("-{key}"), &value),
        }
    }
}

/// Flag que leva `chave=valor:chave=valor` direto à biblioteca do encoder de software.
fn codec_params_flag(backend: Backend) -> Option<&'static str> {
    match backend {
        Backend::X264 => Some("-x264-params"),
        Backend::X265 => Some("-x265-params"),
        Backend::SvtAv1 => Some("-svtav1-params"),
        _ => None,
    }
}

fn add_codec_param(args: &mut Vec<String>, flag: &str, pair: &str) {
    match args.iter().position(|a| a == flag) {
        Some(i) if i + 1 < args.len() => {
            args[i + 1].push(':');
            args[i + 1].push_str(pair);
        }
        _ => args.extend([flag.to_string(), pair.to_string()]),
    }
}

/// Opções de encoder de hardware aceitas nas opções personalizadas. Lista fechada: estas viram
/// argumentos do FFmpeg, e um nome livre poderia trocar a entrada, a saída ou o destino.
const HW_CUSTOM_OPTIONS: &[&str] = &[
    "aq-strength",
    "aq_mode",
    "async_depth",
    "adaptive_b",
    "adaptive_i",
    "b_adapt",
    "b_depth",
    "b_ref_mode",
    "b_strategy",
    "bf_ref",
    "blbrc",
    "coder",
    "constant_bit_rate",
    "cq",
    "delay",
    "dpb_size",
    "enforce_hrd",
    "extbrc",
    "filler_data",
    "forced-idr",
    "frame_skipping",
    "gpu",
    "idr_interval",
    "init_qpB",
    "init_qpI",
    "init_qpP",
    "level",
    "look_ahead_depth",
    "low_delay_brc",
    "low_power",
    "max_ref_frames",
    "mbbrc",
    "no-scenecut",
    "nonref_p",
    "prio_speed",
    "qmax",
    "qmin",
    "rc-lookahead",
    "realtime",
    "refs",
    "scenario",
    "spatial-aq",
    "strict_gop",
    "surfaces",
    "temporal-aq",
    "tier",
    "weighted_pred",
    "zerolatency",
];

/// Trechos de nome que, nos encoders de software, leem ou gravam arquivos.
const SW_FORBIDDEN_PARTS: &[&str] = &[
    "file", "stats", "csv", "dump", "recon", "log", "analysis", "rpu", "clbin", "table", "input",
    "output", "pass",
];

/// Resultado de ler as opções personalizadas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CustomOptions {
    accepted: Vec<(String, String)>,
    rejected: Vec<String>,
}

fn parse_custom_options(backend: Backend, text: &str) -> CustomOptions {
    let mut out = CustomOptions::default();
    for raw in text.split_whitespace() {
        let parsed = raw.split_once('=').filter(|(key, value)| {
            let safe = |s: &str, extra: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
            };
            // Sem `:` (separa parâmetros) nem barras (caminhos).
            let shape = safe(key, "-_") && !key.starts_with('-') && safe(value, "-_.,+");
            let known = if codec_params_flag(backend).is_some() {
                let lower = key.to_ascii_lowercase();
                !SW_FORBIDDEN_PARTS.iter().any(|part| lower.contains(part))
            } else {
                backend != Backend::OpenH264 && HW_CUSTOM_OPTIONS.contains(key)
            };
            shape && known
        });
        match parsed {
            Some((key, value)) => out.accepted.push((key.to_string(), value.to_string())),
            None => out.rejected.push(raw.to_string()),
        }
    }
    out
}

/// Opções personalizadas que não serão usadas com o encoder atual (nome desconhecido ou formato
/// errado), para a interface avisar.
pub fn rejected_custom_options(settings: &EncoderSettings, detected: &str) -> Vec<String> {
    let (backend, _) = classify(&ffmpeg_encoder_name(settings, detected));
    parse_custom_options(backend, &settings.custom_options).rejected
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
    audio: AudioTarget<'_>,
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
        out,
        settings.rate_control,
        settings.cq,
        bitrate_kbps,
        max_kbps,
    ));
    args.extend(preset_args(backend, settings.preset));
    apply_advanced(&mut args, backend, out, settings);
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

    args.extend(audio_output_args(audio, settings.audio_bitrate_kbps));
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
    audio: AudioTarget<'_>,
) -> Vec<String> {
    encoder_args_core(
        settings,
        detected,
        fps.clamp(1, 240),
        1,
        None,
        bitrate_kbps,
        audio,
    )
}

/// Argumentos de vídeo + áudio para a saída descrita por [`VideoSettings`]: FPS fracionário
/// (`-r 30000/1001`), GOP = round(fps × keyint), `-vf` de escala/cor e tags de cor.
pub fn av_encoder_args_video(
    settings: &EncoderSettings,
    detected: &str,
    video: &VideoSettings,
    bitrate_kbps: u32,
    audio: AudioTarget<'_>,
) -> Vec<String> {
    encoder_args_core(
        settings,
        detected,
        video.fps_num,
        video.fps_den,
        Some(video),
        bitrate_kbps,
        audio,
    )
}

/// Ajustes de encoder que abriram de verdade neste PC (ver [`choose_working_encoder`]).
#[derive(Debug, Clone, PartialEq)]
pub struct EncoderChoice {
    pub settings: EncoderSettings,
    /// Encoder H.264 base, como o devolvido pelo probe.
    pub detected: String,
    /// Aviso para o usuário quando os ajustes pedidos não abriram e outros foram usados.
    pub notice: Option<String>,
}

/// Combinações a tentar, da mais fiel ao pedido à mais segura: os ajustes do usuário; sem as
/// opções avançadas; sem B-frames; H.264 automático; H.264 por software.
fn encoder_attempts(settings: &EncoderSettings, detected: &str) -> Vec<(EncoderSettings, String)> {
    let plain = EncoderSettings {
        tune: EncoderTune::Auto,
        buffer_kbps: 0,
        lookahead: false,
        adaptive_quantization: false,
        multipass: Multipass::Off,
        custom_options: String::new(),
        ..settings.clone()
    };
    let no_bframes = EncoderSettings {
        bframes: 0,
        profile: EncoderProfile::High,
        ..plain.clone()
    };
    let auto = EncoderSettings {
        kind: EncoderKind::Auto,
        codec: EncoderCodec::H264,
        ..no_bframes.clone()
    };
    let mut attempts = vec![
        (settings.clone(), detected.to_string()),
        (plain, detected.to_string()),
        (no_bframes, detected.to_string()),
        (auto.clone(), detected.to_string()),
    ];
    for software in crate::multistream::SOFTWARE_H264_FALLBACKS {
        attempts.push((auto.clone(), (*software).to_string()));
    }
    attempts.dedup();
    attempts
}

/// Teste de abertura: 3 quadros com os mesmos argumentos e o mesmo tamanho da saída real.
fn encoder_test_args(
    settings: &EncoderSettings,
    detected: &str,
    canvas: (u32, u32),
    video: &VideoSettings,
    bitrate_kbps: u32,
) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let mut args = vec![s("-hide_banner"), s("-loglevel"), s("error")];
    if needs_vaapi_device(settings, detected) {
        args.extend([s("-vaapi_device"), s("/dev/dri/renderD128")]);
    }
    args.extend([
        s("-f"),
        s("lavfi"),
        s("-i"),
        format!(
            "color=c=black:s={}x{}:r={},format=bgra",
            canvas.0,
            canvas.1,
            fps_string(video.fps_num, video.fps_den)
        ),
        s("-f"),
        s("lavfi"),
        s("-i"),
        s("anullsrc=channel_layout=stereo:sample_rate=48000"),
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s("1:a:0"),
    ]);
    let output = AudioOutputSettings::default();
    let audio = AudioTarget {
        output: &output,
        codec: AudioCodec::Aac,
        sink: AudioSink::Stream,
        prefilter: None,
    };
    args.extend(av_encoder_args_video(
        settings,
        detected,
        video,
        bitrate_kbps,
        audio,
    ));
    args.extend([
        s("-frames:v"),
        s("3"),
        s("-shortest"),
        s("-f"),
        s("null"),
        s("-"),
    ]);
    args
}

/// Combinações que já abriram neste PC, para o próximo início não repetir o teste.
static VERIFIED_ENCODERS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Confere se o encoder abre com os ajustes do usuário antes de transmitir ou gravar.
///
/// O probe só testa cada encoder com opções básicas. Um encoder que a placa não tem, ou uma opção
/// que ela recusa (AQ temporal, B-frames em HEVC, multipass…), fazia o FFmpeg morrer ao abrir: a
/// transmissão ficava "ao vivo" sem enviar nada e a gravação só falhava ao parar. Aqui isso é
/// descoberto antes, e a primeira combinação que funciona é usada, com um aviso.
pub async fn choose_working_encoder(
    ffmpeg_bin: &str,
    settings: &EncoderSettings,
    detected: &str,
    canvas: (u32, u32),
    video: &VideoSettings,
    bitrate_kbps: u32,
) -> EncoderChoice {
    use crate::multistream::{run_ffmpeg_check, FfmpegCheck, HW_PROBE_TIMEOUT};
    let wanted = ffmpeg_encoder_name(settings, detected);
    let mut first_error: Option<String> = None;
    for (attempt, base) in encoder_attempts(settings, detected) {
        let args = encoder_test_args(&attempt, &base, canvas, video, bitrate_kbps);
        let key = format!("{ffmpeg_bin}\u{0}{}", args.join("\u{0}"));
        let verified = |list: &Vec<String>| list.contains(&key);
        let known = verified(&VERIFIED_ENCODERS.lock().unwrap_or_else(|e| e.into_inner()));
        let opened = known
            || match run_ffmpeg_check(ffmpeg_bin, &args, HW_PROBE_TIMEOUT).await {
                FfmpegCheck::Ok => {
                    let mut list = VERIFIED_ENCODERS.lock().unwrap_or_else(|e| e.into_inner());
                    if list.len() >= 32 {
                        list.remove(0);
                    }
                    list.push(key);
                    true
                }
                // Driver lento não é recusa: segue com o que o usuário pediu.
                FfmpegCheck::TimedOut => true,
                FfmpegCheck::Failed(reason) => {
                    log::warn!(
                        "[encoder] {} não abriu com estes ajustes: {reason}",
                        ffmpeg_encoder_name(&attempt, &base)
                    );
                    first_error.get_or_insert(reason);
                    false
                }
            };
        if !opened {
            continue;
        }
        let used = ffmpeg_encoder_name(&attempt, &base);
        let notice = first_error.as_ref().map(|_| {
            if used == wanted {
                format!(
                    "O encoder {used} recusou parte das opções de Saída. Usando ajustes compatíveis."
                )
            } else {
                format!("O encoder {wanted} não funciona neste PC. Usando {used}.")
            }
        });
        return EncoderChoice {
            settings: attempt,
            detected: base,
            notice,
        };
    }
    // Nada abriu: segue com o pedido original, e o erro do FFmpeg aparece para o usuário.
    EncoderChoice {
        settings: settings.clone(),
        detected: detected.to_string(),
        notice: None,
    }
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

    /// Saída padrão do usuário (48 kHz, estéreo) e o destino AAC de transmissão que a usa.
    const AUDIO_DEFAULT: AudioOutputSettings = AudioOutputSettings {
        sample_rate: 48_000,
        channel_layout: ChannelLayout::Stereo,
        meter_decay: crate::protocol::MeterDecay::Fast,
        peak_meter: crate::protocol::PeakMeter::Sample,
    };

    fn aac_stream_default() -> AudioTarget<'static> {
        AudioTarget {
            output: &AUDIO_DEFAULT,
            codec: AudioCodec::Aac,
            sink: AudioSink::Stream,
            prefilter: None,
        }
    }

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

    #[test]
    fn fallbacks_go_from_the_request_to_plain_software() {
        let asked = EncoderSettings {
            kind: EncoderKind::Nvenc,
            codec: EncoderCodec::Hevc,
            lookahead: true,
            custom_options: "temporal-aq=1".to_string(),
            ..EncoderSettings::default()
        };
        let attempts = encoder_attempts(&asked, "h264_nvenc");
        assert_eq!(
            attempts[0].0, asked,
            "primeiro, exatamente o que foi pedido"
        );
        let names: Vec<String> = attempts
            .iter()
            .map(|(s, d)| ffmpeg_encoder_name(s, d))
            .collect();
        assert_eq!(names[..3], ["hevc_nvenc", "hevc_nvenc", "hevc_nvenc"]);
        assert_eq!(names[3..], ["h264_nvenc", "libx264", "libopenh264"]);
        for (settings, _) in &attempts[1..] {
            assert!(!settings.lookahead && settings.custom_options.is_empty());
            assert_eq!(settings.bitrate_kbps, asked.bitrate_kbps);
        }
    }

    #[test]
    fn advanced_options_default_to_the_same_arguments() {
        let base = EncoderSettings::default();
        for enc in ENCODER_CANDIDATES {
            let mut plain = vec!["-c:v".to_string()];
            let (backend, out) = classify(enc);
            let before = plain.clone();
            apply_advanced(&mut plain, backend, out, &base);
            assert_eq!(plain, before, "{enc}");
        }
    }

    #[test]
    fn advanced_options_map_to_each_encoder() {
        let on = |kind, rc| EncoderSettings {
            tune: EncoderTune::Quality,
            buffer_kbps: 8000,
            lookahead: true,
            adaptive_quantization: true,
            multipass: Multipass::Full,
            ..settings(kind, EncoderCodec::H264, rc, EncoderPreset::Balanced)
        };
        let nv = args_for(&on(EncoderKind::Nvenc, RateControl::Cbr), "");
        for (flag, value) in [
            ("-tune", "hq"),
            ("-bufsize", "8000k"),
            ("-rc-lookahead", "32"),
            ("-spatial-aq", "1"),
            ("-temporal-aq", "1"),
            ("-multipass", "fullres"),
        ] {
            assert_eq!(value_of(&nv, flag), Some(value), "{flag}");
            assert_eq!(nv.iter().filter(|a| *a == flag).count(), 1, "{flag}");
        }

        let x = args_for(&on(EncoderKind::X264, RateControl::Cbr), "libx264");
        assert_eq!(value_of(&x, "-tune"), None, "qualidade tira o zerolatency");
        assert_eq!(value_of(&x, "-x264-params"), Some("nal-hrd=cbr"));
        assert_eq!(value_of(&x, "-aq-mode"), Some("3"));
        assert!(!x.iter().any(|a| a == "-multipass"));

        // CQP não tem buffer: a opção não cria um.
        let cqp = args_for(&on(EncoderKind::Nvenc, RateControl::Cqp), "");
        assert_eq!(value_of(&cqp, "-bufsize"), None);
        assert!(!encoder_features(&on(EncoderKind::Nvenc, RateControl::Cqp), "").buffer);
    }

    #[test]
    fn custom_options_are_validated() {
        let with = |kind, text: &str| EncoderSettings {
            custom_options: text.to_string(),
            ..settings(
                kind,
                EncoderCodec::H264,
                RateControl::Cbr,
                EncoderPreset::Balanced,
            )
        };
        let x = with(
            EncoderKind::X264,
            "ref=4 bframes=3 stats=/tmp/x qpfile=a log-file=b deblock=1:1 solto",
        );
        let args = args_for(&x, "libx264");
        assert_eq!(
            value_of(&args, "-x264-params"),
            Some("nal-hrd=cbr:ref=4:bframes=3")
        );
        assert_eq!(
            rejected_custom_options(&x, "libx264"),
            [
                "stats=/tmp/x",
                "qpfile=a",
                "log-file=b",
                "deblock=1:1",
                "solto"
            ]
        );

        // Hardware: vira argumento do FFmpeg, então só nomes conhecidos passam.
        let nv = with(
            EncoderKind::Nvenc,
            "aq-strength=10 i=/etc/passwd f=null map=0 -y=1 surfaces=32",
        );
        let args = args_for(&nv, "");
        assert_eq!(value_of(&args, "-aq-strength"), Some("10"));
        assert_eq!(value_of(&args, "-surfaces"), Some("32"));
        assert!(!args.iter().any(|a| a.contains("passwd") || a == "-map"));
        assert_eq!(rejected_custom_options(&nv, "").len(), 4);
    }

    #[test]
    fn features_match_what_the_encoder_accepts() {
        let of = |kind, codec| {
            encoder_features(
                &settings(kind, codec, RateControl::Cbr, EncoderPreset::Balanced),
                "",
            )
        };
        let nv = of(EncoderKind::Nvenc, EncoderCodec::H264);
        assert!(nv.multipass && nv.lookahead && nv.adaptive_quantization && nv.buffer);
        assert!(!nv.tunes.contains(&EncoderTune::Film));
        let x = of(EncoderKind::X264, EncoderCodec::H264);
        assert!(x.tunes.contains(&EncoderTune::Film) && !x.multipass);
        assert_eq!(
            x.tunes
                .iter()
                .filter(|t| **t == EncoderTune::Quality)
                .count(),
            1
        );
        let open = of(EncoderKind::OpenH264, EncoderCodec::H264);
        assert_eq!(open.tunes, [EncoderTune::Auto]);
        assert!(!open.lookahead && !open.adaptive_quantization);
        assert!(!of(EncoderKind::Amf, EncoderCodec::Av1).adaptive_quantization);
    }

    fn args_for(s: &EncoderSettings, detected: &str) -> Vec<String> {
        av_encoder_args(s, detected, 60, 6000, aac_stream_default())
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
    fn lgpl_ffmpeg_without_x264_uses_openh264() {
        // Probe devolveu libopenh264 = libx264 não existe (FFmpeg LGPL empacotado).
        let mut s = EncoderSettings::default();
        assert_eq!(ffmpeg_encoder_name(&s, "libopenh264"), "libopenh264");
        s.codec = EncoderCodec::Hevc;
        assert_eq!(ffmpeg_encoder_name(&s, "libopenh264"), "libopenh264");
        s.codec = EncoderCodec::Av1;
        assert_eq!(ffmpeg_encoder_name(&s, "libopenh264"), "libsvtav1");
        // x264 escolhido à mão também cai para o que existe, em vez de falhar.
        s.kind = EncoderKind::X264;
        s.codec = EncoderCodec::H264;
        assert_eq!(ffmpeg_encoder_name(&s, "libopenh264"), "libopenh264");
        // GPU escolhida à mão não é trocada.
        s.kind = EncoderKind::Qsv;
        assert_eq!(ffmpeg_encoder_name(&s, "libopenh264"), "h264_qsv");
        // Gravação (CQP) com OpenH264 gera flags válidos: sem -crf/-preset do x264.
        let mut rec = EncoderSettings::recording_default();
        rec.kind = EncoderKind::Auto;
        let args = args_for(&rec, "libopenh264");
        assert!(has_pair(&args, "-c:v", "libopenh264"));
        assert!(!has_token(&args, "libx264"));
        assert!(!has_token(&args, "-crf"));
        assert!(!has_token(&args, "-preset"));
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
        let args = av_encoder_args(&s, "libx264", 60, 6000, aac_stream_default());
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
        // AV1: índice de 0 a 255.
        s.codec = EncoderCodec::Av1;
        assert!(has_pair(&args_for(&s, ""), "-qp", "72"));
        s.kind = EncoderKind::Vaapi;
        let args = args_for(&s, "");
        assert!(has_pair(&args, "-global_quality", "72"));
        assert!(!has_token(&args, "-qp"));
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
        assert!(has_pair(
            &av_encoder_args(&s, "", 60, 6000, aac_stream_default()),
            "-q:v",
            "100"
        ));
        s.cq = 51;
        assert!(has_pair(
            &av_encoder_args(&s, "", 60, 6000, aac_stream_default()),
            "-q:v",
            "1"
        ));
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
        let args = av_encoder_args(&s, "libx264", 30, 6000, aac_stream_default());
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
        let args = av_encoder_args_video(&s, "", &v, 4000, aac_stream_default());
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
        let args = av_encoder_args_video(&hevc, "", &v, 12000, aac_stream_default());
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
        let args = av_encoder_args_video(&nvenc, "", &v, 12000, aac_stream_default());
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
        let args = av_encoder_args_video(&s, "", &v, 6000, aac_stream_default());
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
        let args = av_encoder_args_video(&s, "h264_vaapi", &v, 3000, aac_stream_default());
        let vf = value_of(&args, "-vf").unwrap();
        assert!(vf.starts_with("scale=640:360"), "{vf}");
        assert!(vf.ends_with(",format=nv12,hwupload"), "{vf}");
        assert!(!args.iter().any(|a| a == "-pix_fmt"));
    }

    #[test]
    fn legacy_args_keep_integer_fps_without_scale_or_tags() {
        let s = EncoderSettings::default();
        let args = av_encoder_args(&s, "libx264", 60, 6000, aac_stream_default());
        assert!(has_pair(&args, "-r", "60"));
        assert!(!args.iter().any(|a| a == "-vf" || a == "-color_range"));
    }
}

#[cfg(test)]
mod audio_output_tests {
    use super::*;
    use crate::protocol::{MeterDecay, PeakMeter};

    const ALL_LAYOUTS: [ChannelLayout; 7] = [
        ChannelLayout::Mono,
        ChannelLayout::Stereo,
        ChannelLayout::TwoPointOne,
        ChannelLayout::Quad,
        ChannelLayout::FourPointOne,
        ChannelLayout::FivePointOne,
        ChannelLayout::SevenPointOne,
    ];

    fn out(rate: u32, layout: ChannelLayout) -> AudioOutputSettings {
        AudioOutputSettings {
            sample_rate: rate,
            channel_layout: layout,
            meter_decay: MeterDecay::Fast,
            peak_meter: PeakMeter::Sample,
        }
    }

    fn target(o: &AudioOutputSettings, codec: AudioCodec, sink: AudioSink) -> AudioTarget<'_> {
        AudioTarget {
            output: o,
            codec,
            sink,
            prefilter: None,
        }
    }

    /// Valor que segue `flag` na lista de argumentos.
    fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    fn af(args: &[String]) -> Option<&str> {
        value(args, "-af")
    }

    #[test]
    fn default_bitrate_constant_matches_encoder_default() {
        assert_eq!(
            EncoderSettings::default().audio_bitrate_kbps,
            DEFAULT_AUDIO_BITRATE_KBPS
        );
    }

    #[test]
    fn matrix_layout_codec_sink_sets_rate_channels_and_codec() {
        for rate in [44_100u32, 48_000] {
            for layout in ALL_LAYOUTS {
                let o = out(rate, layout);
                for codec in [AudioCodec::Aac, AudioCodec::Opus] {
                    for sink in [AudioSink::Stream, AudioSink::Recording] {
                        let args = audio_output_args(target(&o, codec, sink), 160);
                        let eff = effective_layout(layout, sink);
                        let ch = layout_channels(eff);
                        let ctx =
                            format!("rate={rate} layout={layout:?} codec={codec:?} sink={sink:?}");

                        let want_codec = if codec == AudioCodec::Aac {
                            "aac"
                        } else {
                            "libopus"
                        };
                        assert_eq!(value(&args, "-c:a"), Some(want_codec), "{ctx}");
                        let want_rate = match codec {
                            AudioCodec::Opus => "48000",
                            AudioCodec::Aac if rate == 44_100 => "44100",
                            AudioCodec::Aac => "48000",
                        };
                        assert_eq!(value(&args, "-ar"), Some(want_rate), "{ctx}");
                        assert_eq!(value(&args, "-ac"), Some(ch.to_string().as_str()), "{ctx}");
                        let coded = coded_layout(layout, codec, sink);
                        assert_eq!(value(&args, "-channel_layout"), Some(coded.name), "{ctx}");
                        assert_eq!(coded.channels, ch, "{ctx}");

                        let mapping = value(&args, "-mapping_family");
                        assert_eq!(
                            mapping.is_some(),
                            codec == AudioCodec::Opus && ch > 2,
                            "{ctx}"
                        );

                        match audio_pan_filter(&o, codec, sink) {
                            None => assert!(af(&args).is_none(), "{ctx}"),
                            Some(pan) => {
                                assert_eq!(af(&args), Some(pan.as_str()), "{ctx}");
                                assert!(pan.starts_with("pan="), "{ctx}");
                            }
                        }
                        // Estéreo de saída sem prefiltro não precisa de -af.
                        assert_eq!(eff == ChannelLayout::Stereo, af(&args).is_none(), "{ctx}");
                    }
                }
            }
        }
    }

    #[test]
    fn pan_places_program_on_front_pair_and_silences_rest() {
        let seven = audio_pan_filter(
            &out(48_000, ChannelLayout::SevenPointOne),
            AudioCodec::Aac,
            AudioSink::Recording,
        )
        .unwrap();
        assert_eq!(
            seven,
            "pan=7.1|c0=c0|c1=c1|c2=0*c0|c3=0*c0|c4=0*c0|c5=0*c0|c6=0*c0|c7=0*c0"
        );
        let five_one = audio_pan_filter(
            &out(48_000, ChannelLayout::FivePointOne),
            AudioCodec::Aac,
            AudioSink::Recording,
        )
        .unwrap();
        assert_eq!(
            five_one,
            "pan=5.1|c0=c0|c1=c1|c2=0*c0|c3=0*c0|c4=0*c0|c5=0*c0"
        );
        let mono = audio_pan_filter(
            &out(48_000, ChannelLayout::Mono),
            AudioCodec::Aac,
            AudioSink::Recording,
        )
        .unwrap();
        assert_eq!(mono, "pan=mono|c0=0.5*c0+0.5*c1");
        assert!(audio_pan_filter(
            &out(48_000, ChannelLayout::Stereo),
            AudioCodec::Aac,
            AudioSink::Recording
        )
        .is_none());
    }

    #[test]
    fn stream_clamps_multichannel_to_stereo_but_keeps_mono() {
        let o = out(48_000, ChannelLayout::FivePointOne);
        let args = audio_output_args(target(&o, AudioCodec::Aac, AudioSink::Stream), 160);
        assert_eq!(value(&args, "-ac"), Some("2"));
        assert!(af(&args).is_none());

        let m = out(48_000, ChannelLayout::Mono);
        let args = audio_output_args(target(&m, AudioCodec::Aac, AudioSink::Stream), 160);
        assert_eq!(value(&args, "-ac"), Some("1"));
        assert!(af(&args).unwrap().starts_with("pan=mono"));
    }

    #[test]
    fn aac_bitrate_scales_only_when_default_and_multichannel() {
        let o = out(48_000, ChannelLayout::FivePointOne);
        let rec = |codec, kbps| audio_output_args(target(&o, codec, AudioSink::Recording), kbps);
        // 5.1 = 3 pares: 160 × 3.
        assert_eq!(value(&rec(AudioCodec::Aac, 160), "-b:a"), Some("480k"));
        // Taxa escolhida pelo usuário é respeitada.
        assert_eq!(value(&rec(AudioCodec::Aac, 256), "-b:a"), Some("256k"));
        // Opus não escala.
        assert_eq!(value(&rec(AudioCodec::Opus, 160), "-b:a"), Some("160k"));

        let seven = out(48_000, ChannelLayout::SevenPointOne);
        let args = audio_output_args(target(&seven, AudioCodec::Aac, AudioSink::Recording), 160);
        assert_eq!(value(&args, "-b:a"), Some("640k"));

        // Estéreo e mono ficam na taxa padrão.
        let st = out(48_000, ChannelLayout::Stereo);
        let args = audio_output_args(target(&st, AudioCodec::Aac, AudioSink::Recording), 160);
        assert_eq!(value(&args, "-b:a"), Some("160k"));
        // Transmissão em 5.1 vai como estéreo, então não escala.
        let args = audio_output_args(target(&o, AudioCodec::Aac, AudioSink::Stream), 160);
        assert_eq!(value(&args, "-b:a"), Some("160k"));
    }

    #[test]
    fn prefilter_and_pan_share_one_af_chain() {
        let o = out(44_100, ChannelLayout::FivePointOne);
        let t = AudioTarget {
            output: &o,
            codec: AudioCodec::Aac,
            sink: AudioSink::Recording,
            prefilter: Some("aresample=async=1000"),
        };
        let args = audio_output_args(t, 160);
        assert_eq!(args.iter().filter(|a| *a == "-af").count(), 1);
        assert_eq!(
            af(&args),
            Some("aresample=async=1000,pan=5.1|c0=c0|c1=c1|c2=0*c0|c3=0*c0|c4=0*c0|c5=0*c0")
        );
        assert_eq!(value(&args, "-ar"), Some("44100"));
    }

    #[test]
    fn opus_forces_48k_and_notes_explain_changes() {
        let o = out(44_100, ChannelLayout::FivePointOne);
        let notes = audio_output_notes(&o, AudioCodec::Opus, AudioSink::Recording);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("48 kHz"));

        let notes = audio_output_notes(&o, AudioCodec::Aac, AudioSink::Stream);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("estéreo"));

        let plain = out(48_000, ChannelLayout::Stereo);
        assert!(audio_output_notes(&plain, AudioCodec::Aac, AudioSink::Stream).is_empty());
        assert!(audio_output_notes(&o, AudioCodec::Aac, AudioSink::Recording).is_empty());
    }

    #[test]
    fn default_stream_output_is_unchanged_stereo_48k() {
        let o = AudioOutputSettings::default();
        let args = audio_output_args(target(&o, AudioCodec::Aac, AudioSink::Stream), 160);
        assert_eq!(
            args,
            [
                "-c:a",
                "aac",
                "-b:a",
                "160k",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-channel_layout",
                "stereo"
            ]
            .map(String::from)
            .to_vec()
        );
    }

    #[test]
    fn coded_layout_names_follow_what_each_codec_accepts() {
        let names = |layout, codec| {
            let c = coded_layout(layout, codec, AudioSink::Recording);
            (c.name, c.channels)
        };
        // AAC aceita 2.1, 4.0 e 5.1; Opus usa 3.0 e quad no lugar deles.
        assert_eq!(
            names(ChannelLayout::TwoPointOne, AudioCodec::Aac),
            ("2.1", 3)
        );
        assert_eq!(
            names(ChannelLayout::TwoPointOne, AudioCodec::Opus),
            ("3.0", 3)
        );
        assert_eq!(names(ChannelLayout::Quad, AudioCodec::Aac), ("4.0", 4));
        assert_eq!(names(ChannelLayout::Quad, AudioCodec::Opus), ("quad", 4));
        // 4.1 não existe em nenhum dos dois: vira 5.0 (cinco canais).
        assert_eq!(
            names(ChannelLayout::FourPointOne, AudioCodec::Aac),
            ("5.0", 5)
        );
        assert_eq!(
            names(ChannelLayout::FourPointOne, AudioCodec::Opus),
            ("5.0", 5)
        );
        // O pan declara o nome que o encoder recebe.
        let opus_2_1 = audio_pan_filter(
            &out(48_000, ChannelLayout::TwoPointOne),
            AudioCodec::Opus,
            AudioSink::Recording,
        );
        assert_eq!(opus_2_1.as_deref(), Some("pan=3.0|c0=c0|c1=c1|c2=0*c0"));
        // A transmissão cai para estéreo antes de chegar aqui.
        let stream = coded_layout(
            ChannelLayout::SevenPointOne,
            AudioCodec::Aac,
            AudioSink::Stream,
        );
        assert_eq!((stream.name, stream.channels), ("stereo", 2));
    }
}

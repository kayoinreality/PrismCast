//! Argumentos de encoder de vídeo/áudio do FFmpeg a partir de [`EncoderSettings`].
//!
//! Dono: subagente "Encoder". Usado pela transmissão (`multistream.rs`) e pelo gravador
//! nativo (`native_recorder.rs`). Esta primeira versão é um esqueleto: só H.264 com o
//! encoder detectado, sem respeitar codec/controle de taxa/preset/perfil.

use crate::protocol::EncoderSettings;

/// Argumentos de codificação de vídeo + áudio (`-c:v … -c:a aac …`) para `fps` e `bitrate_kbps`.
///
/// `detected` é o encoder H.264 que o probe achou (`h264_nvenc`, `libx264`, …), usado quando
/// `settings.kind` é `Auto`.
pub fn av_encoder_args(
    settings: &EncoderSettings,
    detected: &str,
    fps: u32,
    bitrate_kbps: u32,
) -> Vec<String> {
    let fps = fps.clamp(1, 240);
    let gop = (fps * settings.keyint_sec.max(1)).to_string();
    let enc = if detected.is_empty() { "libx264" } else { detected };
    let mut args: Vec<String> = vec![
        "-c:v".into(),
        enc.into(),
        "-b:v".into(),
        format!("{bitrate_kbps}k"),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-r".into(),
        fps.to_string(),
        "-g".into(),
        gop.clone(),
        "-keyint_min".into(),
        gop,
    ];
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", settings.audio_bitrate_kbps),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
    ]);
    args
}

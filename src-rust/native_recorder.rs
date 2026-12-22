//! Gravador nativo: envia os frames BGRA do compositor e o PCM mixado diretamente ao FFmpeg,
//! que grava o arquivo final no contêiner escolhido. Não há WebM intermediário.
//!
//! - MP4/MOV: fragmentado enquanto grava, então uma queda do processo ainda deixa um arquivo
//!   reproduzível; ao fechar vira um MP4 comum, com duração e índice (ver [`MP4_HYBRID_FLAGS`]).
//! - MKV: Matroska direto.
//! - WebM: VP9 + Opus forçados (WebM não aceita H.264/AAC).
//!
//! Sincronia A/V: as duas entradas recebem carimbo de relógio de parede e a saída é CFR. Quando
//! quadros são perdidos, o FFmpeg os duplica e reamostra o áudio, então o arquivo não deriva.
//!
//! Divisão e pausa: a divisão por tempo usa o muxer `segment` do FFmpeg (corta em quadros-chave).
//! A divisão por tamanho e a pausa trocam o processo do FFmpeg: a troca aceita ~1 quadro de
//! intervalo. Pausar fecha o arquivo atual e retomar abre outro, então cada trecho é um arquivo.
//!
//! O áudio chega ao FFmpeg pela bridge TCP loopback usada na transmissão (uma por processo).

use crate::child_pipes::{PipeReader, PipeWriter};
use crate::encoder::{
    audio_output_args, audio_output_notes, av_encoder_args_video, fps_string, video_filter_chain,
    AudioCodec, AudioSink, AudioTarget,
};
use crate::media_feed::pcm_to_bytes;
use crate::multistream::{
    resolve_ffmpeg_bin, start_native_audio_bridge, MultistreamInputMode, AUDIO_INPUT_QUEUE,
    VIDEO_INPUT_QUEUE,
};
use crate::protocol::{AudioOutputSettings, EncoderSettings, RecordingFormat, VideoSettings};
use crate::recorder::recording_extension;
use bytes::Bytes;
use chrono::{DateTime, Local};
use std::collections::{HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Frames de vídeo em espera antes de descartar (cada frame 1080p BGRA ocupa ~8 MiB).
const VIDEO_QUEUE_CAP: usize = 6;
/// Tempo máximo para o FFmpeg finalizar o arquivo após o fim da entrada.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const STDERR_TAIL_CAP: usize = 20;
/// Valor devolvido por `probe_encoder` quando nenhum encoder foi encontrado.
const NO_ENCODER: &str = "nenhum";
/// Padrão do nome quando o configurado não gera um nome válido.
pub const DEFAULT_FILENAME_PATTERN: &str = "PrismCast_%Y-%m-%d_%H-%M-%S";
/// Dígitos do índice dos segmentos (`nome_000.mp4`).
const SEGMENT_DIGITS: usize = 3;
/// Intervalo em que o monitor verifica o tamanho do arquivo atual.
const SPLIT_CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// Reamostragem assíncrona: estica ou encurta o áudio para acompanhar o vídeo.
///
/// O carimbo das entradas é o relógio de parede de quando o FFmpeg leu o bloco, então ele treme
/// alguns milissegundos a cada leitura. Com `async=1000` o filtro perseguia esse tremor e mudava
/// a velocidade do som o tempo todo: um tom de 1 kHz oscilava ~9 Hz, audível em música e em notas
/// longas. Agora ele só age quando o desvio passa de 50 ms e corrige no máximo 48 amostras por
/// segundo (0,1%, inaudível); acima de 200 ms (falha real na entrada) realinha de uma vez.
///
/// Depois rebaseia o áudio para começar em zero: a entrada TCP ainda não tem dados quando o FFmpeg sonda as
/// entradas, então o deslocamento de início não é aplicado e o áudio sairia com carimbos de
/// relógio de parede (~10^13 em 1/48000). O MP4 descarta esses pacotes e o arquivo ficava
/// praticamente sem som; o MKV tolerava.
pub(crate) const AUDIO_RESAMPLE_FILTER: &str =
    "aresample=async=48:min_comp=0.05:min_hard_comp=0.2,asetpts=PTS-STARTPTS";
const MP4_FRAGMENT_FLAGS: &str = "+frag_keyframe+empty_moov+default_base_moof";
/// Grava em fragmentos e, ao fechar, vira um MP4 comum, com a duração e o índice no cabeçalho.
/// Só fragmentado, o cabeçalho dizia duração 0 e o player não mostrava o tempo nem avançava.
const MP4_HYBRID_FLAGS: &str = "+hybrid_fragmented+frag_keyframe+empty_moov+default_base_moof";

/// Flags do muxer MP4/MOV. O modo híbrido existe do FFmpeg 7.1 em diante; nos mais antigos o
/// arquivo é convertido ao fechar (ver [`finalize_mp4`]).
fn mp4_flags(hybrid: bool) -> &'static str {
    if hybrid {
        MP4_HYBRID_FLAGS
    } else {
        MP4_FRAGMENT_FLAGS
    }
}

/// O FFmpeg em `bin` grava MP4 híbrido? Perguntado uma vez por binário.
async fn supports_hybrid_mp4(bin: &str) -> bool {
    static KNOWN: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    if let Some((_, yes)) = locked(&KNOWN).iter().find(|(b, _)| b == bin) {
        return *yes;
    }
    let mut cmd = Command::new(bin);
    cmd.args(["-hide_banner", "-h", "muxer=mp4"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let only_out = crate::child_pipes::Pipes {
        stdout: true,
        ..Default::default()
    };
    let ask = async {
        let (mut child, pipes) = crate::child_pipes::spawn(&mut cmd, only_out).await.ok()?;
        let mut help = Vec::new();
        let _ = pipes.stdout?.read_to_end(&mut help).await;
        let _ = child.wait().await;
        Some(String::from_utf8_lossy(&help).contains("hybrid_fragmented"))
    };
    match tokio::time::timeout(Duration::from_secs(5), ask).await {
        Ok(Some(yes)) => {
            locked(&KNOWN).push((bin.to_string(), yes));
            yes
        }
        // Sem resposta, não guarda: o arquivo é convertido ao fechar.
        _ => false,
    }
}

/// O MP4/MOV ainda está em fragmentos (sem duração no cabeçalho)? Lê só os cabeçalhos das caixas.
fn is_fragmented_mp4(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        file.seek(SeekFrom::Start(pos))?;
        let mut head = [0u8; 8];
        file.read_exact(&mut head)?;
        if &head[4..8] == b"moof" {
            return Ok(true);
        }
        let size = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            0 => break,
            1 => {
                let mut large = [0u8; 8];
                file.read_exact(&mut large)?;
                u64::from_be_bytes(large)
            }
            n => u64::from(n),
        };
        pos = pos.saturating_add(size.max(8));
    }
    Ok(false)
}

/// Converte um MP4/MOV que ficou em fragmentos (FFmpeg antigo, ou encerrado à força) num arquivo
/// comum, sem recodificar. O original só é trocado depois que a cópia termina bem.
async fn finalize_mp4(bin: &str, path: &Path) {
    if !matches!(is_fragmented_mp4(path), Ok(true)) {
        return;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let temp = path.with_extension(format!("finalizando.{ext}"));
    let mut cmd = Command::new(bin);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args(["-map", "0", "-c", "copy", "-movflags", "+faststart"])
        .arg(&temp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let copied = matches!(cmd.status().await, Ok(st) if st.success()) && file_len(&temp) > 0;
    let replaced = copied && fs::rename(&temp, path).is_ok();
    if !replaced {
        log::warn!(
            "[native_recorder] {} ficou em fragmentos: pode aparecer sem duração em alguns players",
            path.display()
        );
        let _ = fs::remove_file(&temp);
    }
}
const NO_ACTIVE_SESSION: &str = "Nenhuma gravação ativa";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Parâmetros de uma gravação nativa.
#[derive(Debug, Clone)]
pub struct NativeRecorderConfig {
    pub output_dir: PathBuf,
    pub format: RecordingFormat,
    pub encoder: EncoderSettings,
    /// Encoder H.264 detectado pelo probe do FFmpeg (vazio ou `nenhum` = libx264).
    pub detected_encoder: String,
    pub ffmpeg_path: Option<String>,
    /// Tamanho do canvas de entrada (base); a saída é escalada por `video`.
    pub width: u32,
    pub height: u32,
    /// Saída de vídeo (resolução, FPS fracionário, filtro de escala, cor).
    pub video: VideoSettings,
    /// Padrão strftime do nome, sem extensão (vazio usa [`DEFAULT_FILENAME_PATTERN`]).
    pub filename_pattern: String,
    /// Divide a gravação a cada N segundos (0 = desligado).
    pub split_secs: u64,
    /// Divide a gravação quando o arquivo atual passa de N bytes (0 = desligado).
    pub split_bytes: u64,
    /// Faixas de áudio gravadas, como máscara de bits (bit 0 = faixa 1). Vazia cai na faixa 1.
    pub audio_tracks: u8,
    /// Taxa e layout do áudio gravado (gravação recebe o layout completo).
    pub audio_output: AudioOutputSettings,
}

/// Faixas de áudio (1 a 6, em ordem) gravadas no arquivo. WebM aceita só uma faixa de áudio
/// neste pipeline, então grava a primeira. Máscara vazia cai na faixa 1.
pub fn recorded_audio_tracks(format: RecordingFormat, mask: u8) -> Vec<u8> {
    let mut tracks: Vec<u8> = (1..=6u8).filter(|t| mask & (1 << (t - 1)) != 0).collect();
    if tracks.is_empty() {
        tracks.push(1);
    }
    if format == RecordingFormat::Webm {
        tracks.truncate(1);
    }
    tracks
}

/// Uma entrada de áudio do arquivo: a faixa que ela representa e a bridge PCM (`None` = silêncio).
#[derive(Debug, Clone, Copy)]
pub struct RecorderAudio<'a> {
    pub track: u8,
    pub source: Option<&'a str>,
}

/// Estado observável do gravador nativo.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeRecorderStatus {
    pub recording: bool,
    pub paused: bool,
    pub path: Option<PathBuf>,
    pub elapsed_sec: u64,
    pub dropped_frames: u64,
}

/// Resolve o padrão strftime do nome para `now` e higieniza o resultado. Um padrão inválido ou
/// vazio cai no padrão do PrismCast.
pub fn resolve_file_stem(pattern: &str, now: DateTime<Local>) -> String {
    let trimmed = pattern.trim();
    let configured = if trimmed.is_empty() {
        None
    } else {
        format_stem(trimmed, now)
            .map(|s| sanitize_file_stem(&s))
            .filter(|s| !s.is_empty())
    };
    configured.unwrap_or_else(|| {
        format_stem(DEFAULT_FILENAME_PATTERN, now)
            .map(|s| sanitize_file_stem(&s))
            .unwrap_or_else(|| "PrismCast".to_string())
    })
}

/// Nome completo (com extensão) que a gravação usaria agora. Usado pela tela de ajustes.
pub fn preview_file_name(pattern: &str, format: RecordingFormat) -> String {
    format!(
        "{}.{}",
        resolve_file_stem(pattern, Local::now()),
        recording_extension(format)
    )
}

fn format_stem(pattern: &str, now: DateTime<Local>) -> Option<String> {
    let mut out = String::new();
    // Especificador inválido faz o `Display` do strftime falhar em vez de entrar em pânico.
    write!(out, "{}", now.format(pattern)).ok()?;
    Some(out)
}

/// Troca caracteres proibidos no Windows por `_` e remove pontos e espaços finais.
pub fn sanitize_file_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    cleaned.trim().trim_end_matches(['.', ' ']).to_string()
}

fn segment_format_name(format: RecordingFormat) -> &'static str {
    match format {
        RecordingFormat::Mp4 => "mp4",
        RecordingFormat::Mov => "mov",
        RecordingFormat::Mkv => "matroska",
        RecordingFormat::Webm => "webm",
    }
}

/// Caminho de um segmento já numerado (`stem_000.ext`).
fn segment_file(dir: &Path, stem: &str, ext: &str, index: u32) -> PathBuf {
    dir.join(format!(
        "{stem}_{index:0width$}.{ext}",
        width = SEGMENT_DIGITS
    ))
}

/// Padrão de nome que o muxer `segment` preenche com o índice (`stem_%03d.ext`).
fn segment_pattern(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    dir.join(format!("{stem}_%0{SEGMENT_DIGITS}d.{ext}"))
}

/// Segmentos `stem_NNN.ext` existentes no diretório, em ordem de índice.
fn list_segment_files(dir: &Path, stem: &str, ext: &str) -> Vec<PathBuf> {
    let prefix = format!("{stem}_");
    let suffix = format!(".{ext}");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let digits = name.strip_prefix(&prefix)?.strip_suffix(&suffix)?;
            if digits.len() < SEGMENT_DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((digits.parse().ok()?, entry.path()))
        })
        .collect();
    found.sort_by_key(|(index, _)| *index);
    found.into_iter().map(|(_, path)| path).collect()
}

/// Nome-base que ainda não existe no diretório nem foi usado nesta sessão: `_2`, `_3`… quando
/// preciso. Nunca sobrescreve uma gravação anterior.
fn unique_stem(
    dir: &Path,
    stem: &str,
    ext: &str,
    segmented: bool,
    taken: &HashSet<String>,
) -> String {
    let occupied = |candidate: &str| {
        if taken.contains(candidate) {
            return true;
        }
        if segmented {
            segment_file(dir, candidate, ext, 0).exists()
        } else {
            dir.join(format!("{candidate}.{ext}")).exists()
        }
    };
    if !occupied(stem) {
        return stem.to_string();
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{stem}_{n}");
        if !occupied(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Destino de áudio de uma gravação: layout completo, com a reamostragem assíncrona na mesma
/// cadeia `-af` que o `pan` do layout.
fn recording_audio_target(out: &AudioOutputSettings, codec: AudioCodec) -> AudioTarget<'_> {
    AudioTarget {
        output: out,
        codec,
        sink: AudioSink::Recording,
        prefilter: Some(AUDIO_RESAMPLE_FILTER),
    }
}

/// Monta os argumentos do FFmpeg que gravam direto no arquivo final.
///
/// Entrada 0: BGRA cru em `pipe:0`. Entrada 1: PCM f32le 48 kHz estéreo em `audio_input`
/// (ou `anullsrc` quando a bridge não abriu, com `-shortest` para encerrar junto do vídeo).
/// Com `segment_secs > 0`, `output` é o padrão `nome_%03d.ext` e o muxer `segment` corta a cada
/// N segundos em quadros-chave forçados.
#[allow(clippy::too_many_arguments)]
pub fn build_recorder_args(
    format: RecordingFormat,
    encoder: &EncoderSettings,
    detected_encoder: &str,
    width: u32,
    height: u32,
    video: &VideoSettings,
    audio: &[RecorderAudio<'_>],
    output: &Path,
    segment_secs: u64,
    audio_output: &AudioOutputSettings,
    hybrid_mp4: bool,
) -> Vec<String> {
    let fps = fps_string(video.fps_num, video.fps_den);
    let detected = if detected_encoder == NO_ENCODER {
        ""
    } else {
        detected_encoder
    };
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-y"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    if format != RecordingFormat::Webm && crate::encoder::needs_vaapi_device(encoder, detected) {
        args.extend(
            ["-vaapi_device", "/dev/dri/renderD128"]
                .iter()
                .map(|s| s.to_string()),
        );
    }

    // Entrada 0: vídeo BGRA cru do compositor, com carimbo de relógio (ver docs do módulo)
    args.extend(
        [
            "-thread_queue_size",
            VIDEO_INPUT_QUEUE,
            "-use_wallclock_as_timestamps",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &fps,
            "-i",
            "pipe:0",
        ]
        .iter()
        .map(|s| s.to_string()),
    );

    // Entradas 1..: uma por faixa de áudio, com PCM da bridge ou silêncio se ela não abriu.
    // Cada entrada tem a mesma sincronia de relógio de parede que o vídeo.
    let mut needs_shortest = false;
    for entry in audio {
        match entry.source.map(str::trim).filter(|s| !s.is_empty()) {
            Some(src) => {
                args.extend(
                    [
                        "-thread_queue_size",
                        AUDIO_INPUT_QUEUE,
                        "-use_wallclock_as_timestamps",
                        "1",
                        "-f",
                        "f32le",
                        "-ar",
                        "48000",
                        "-ac",
                        "2",
                        "-i",
                        src,
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
            None => {
                needs_shortest = true;
                args.extend(
                    [
                        "-f",
                        "lavfi",
                        "-i",
                        "anullsrc=channel_layout=stereo:sample_rate=48000",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
        }
    }

    args.extend(["-map".to_string(), "0:v:0".to_string()]);
    for index in 0..audio.len() {
        args.extend(["-map".to_string(), format!("{}:a:0", index + 1)]);
    }
    // Saída CFR: quadros perdidos viram duplicatas em vez de encurtar o vídeo.
    args.extend(["-fps_mode", "cfr"].iter().map(|s| s.to_string()));
    // Várias faixas: cada uma com título, para o editor reconhecer (ex.: "Faixa 2").
    if audio.len() > 1 {
        for (index, entry) in audio.iter().enumerate() {
            args.push(format!("-metadata:s:a:{index}"));
            args.push(format!("title=Faixa {}", entry.track));
        }
    }

    let bitrate = encoder.bitrate_kbps.max(500);
    match format {
        RecordingFormat::Webm => {
            let fps_real = f64::from(video.fps_num.max(1)) / f64::from(video.fps_den.max(1));
            let gop = ((fps_real * f64::from(encoder.keyint_sec.max(1))).round() as u32).max(1);
            args.extend(
                [
                    "-c:v",
                    "libvpx-vp9",
                    "-b:v",
                    &format!("{bitrate}k"),
                    "-vf",
                    &video_filter_chain(video, None),
                    "-r",
                    &fps,
                    "-g",
                    &gop.to_string(),
                    // Sem isto o libvpx usa o modo "good"/cpu-used 0, feito para codificar
                    // offline: em 1080p60 rodava a ~0,09x do tempo real, a fila estourava e o
                    // arquivo saía truncado. Em tempo real: ~1,8x num Core i5 com GPU Intel UHD.
                    "-deadline",
                    "realtime",
                    "-cpu-used",
                    "8",
                    "-row-mt",
                    "1",
                    "-tile-columns",
                    "2",
                    "-lag-in-frames",
                    "0",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
            args.extend(audio_output_args(
                recording_audio_target(audio_output, AudioCodec::Opus),
                encoder.audio_bitrate_kbps.max(32),
            ));
        }
        RecordingFormat::Mp4 | RecordingFormat::Mov => {
            args.extend(av_encoder_args_video(
                encoder,
                detected,
                video,
                bitrate,
                recording_audio_target(audio_output, AudioCodec::Aac),
            ));
            // Com segmentos, o movflags vai para `-segment_format_options` (abaixo).
            if segment_secs == 0 {
                args.extend(
                    ["-movflags", mp4_flags(hybrid_mp4)]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
        }
        RecordingFormat::Mkv => {
            args.extend(av_encoder_args_video(
                encoder,
                detected,
                video,
                bitrate,
                recording_audio_target(audio_output, AudioCodec::Aac),
            ));
        }
    }

    if needs_shortest {
        args.push("-shortest".to_string());
    }
    if segment_secs > 0 {
        // Quadro-chave exatamente em cada múltiplo do intervalo: o corte cai no limite pedido.
        args.extend(
            [
                "-force_key_frames",
                &format!("expr:gte(t,n_forced*{segment_secs})"),
                "-f",
                "segment",
                "-segment_time",
                &segment_secs.to_string(),
                "-reset_timestamps",
                "1",
                "-segment_format",
                segment_format_name(format),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        if matches!(format, RecordingFormat::Mp4 | RecordingFormat::Mov) {
            args.extend(
                [
                    "-segment_format_options",
                    &format!("movflags={}", mp4_flags(hybrid_mp4)),
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
    }
    args.push(output.to_string_lossy().into_owned());
    args
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Canais que alimentam o processo atual do FFmpeg. `None` quando pausado ou sem processo.
struct Pipes {
    frame_tx: mpsc::Sender<Bytes>,
    /// Um canal por faixa gravada, na mesma ordem de [`Shared::tracks`]. `None` = sem bridge.
    audio_txs: Vec<Option<mpsc::Sender<Bytes>>>,
}

/// Um processo do FFmpeg e as tarefas que alimentam seus pipes.
struct Segment {
    bin: String,
    dir: PathBuf,
    stem: String,
    ext: &'static str,
    /// `true` quando o processo usa o muxer `segment` (arquivos `stem_NNN.ext`).
    segmented: bool,
    child: Child,
    writer_task: JoinHandle<()>,
    /// Uma tarefa de bridge por faixa de áudio.
    audio_tasks: Vec<JoinHandle<()>>,
    stderr_task: JoinHandle<()>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

/// Resultado de fechar um processo: arquivos gravados e, se houve, o erro.
struct Closed {
    files: Vec<PathBuf>,
    error: Option<String>,
}

impl Segment {
    fn first_path(&self) -> PathBuf {
        if self.segmented {
            segment_file(&self.dir, &self.stem, self.ext, 0)
        } else {
            self.dir.join(format!("{}.{}", self.stem, self.ext))
        }
    }

    /// Bytes gravados por este processo (somando os segmentos, quando houver).
    fn bytes(&self) -> u64 {
        if self.segmented {
            list_segment_files(&self.dir, &self.stem, self.ext)
                .iter()
                .map(|p| file_len(p))
                .sum()
        } else {
            file_len(&self.first_path())
        }
    }

    /// Espera o FFmpeg finalizar. Quem chama deve ter soltado os senders antes.
    async fn close(mut self) -> Closed {
        let waited = tokio::time::timeout(STOP_TIMEOUT, async {
            let _ = (&mut self.writer_task).await;
            self.child.wait().await
        })
        .await;
        let exit = match waited {
            Ok(Ok(status)) => Some(status),
            Ok(Err(_)) => None,
            Err(_) => {
                log::warn!("[native_recorder] FFmpeg não encerrou em 15 s; finalizando à força");
                let _ = self.child.start_kill();
                let _ = self.child.wait().await;
                None
            }
        };

        for task in self.audio_tasks.drain(..) {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), &mut self.stderr_task).await;

        let tail = self
            .stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();

        let candidates = if self.segmented {
            list_segment_files(&self.dir, &self.stem, self.ext)
        } else {
            vec![self.first_path()]
        };
        let mut files = Vec::new();
        for path in candidates {
            match fs::metadata(&path) {
                // Segmento vazio (troca de processo logo após abrir) não é gravação.
                Ok(m) if m.len() == 0 => {
                    let _ = fs::remove_file(&path);
                }
                Ok(_) => {
                    if matches!(self.ext, "mp4" | "mov") {
                        finalize_mp4(&self.bin, &path).await;
                    }
                    files.push(path);
                }
                Err(_) => {}
            }
        }

        let error = match exit {
            Some(st) if st.success() => None,
            Some(_) => Some(if tail.is_empty() {
                "o FFmpeg encerrou com erro durante a gravação".to_string()
            } else {
                format!("o FFmpeg encerrou com erro durante a gravação: {tail}")
            }),
            None => Some("o FFmpeg não encerrou a tempo; o arquivo pode estar incompleto".into()),
        };
        Closed { files, error }
    }
}

/// Segmentos já fechados e o processo atual, guardados sob o lock assíncrono da sessão.
#[derive(Default)]
struct Chain {
    current: Option<Segment>,
    /// Nomes-base usados nesta sessão. Evita reutilizar um nome que o FFmpeg ainda não criou.
    taken: HashSet<String>,
    files: Vec<PathBuf>,
    errors: Vec<String>,
}

fn absorb(chain: &mut Chain, closed: Closed) {
    chain.files.extend(closed.files);
    if let Some(message) = closed.error {
        log::warn!("[native_recorder] {message}");
        chain.errors.push(message);
    }
}

/// Relógio de gravação: o tempo em pausa não conta.
#[derive(Default)]
struct Clock {
    accumulated: Duration,
    running_since: Option<Instant>,
}

impl Clock {
    fn elapsed(&self) -> Duration {
        self.accumulated + self.running_since.map(|t| t.elapsed()).unwrap_or_default()
    }
}

/// Estado compartilhado entre a API síncrona de frames, o monitor e pausa/retomada.
struct Shared {
    cfg: NativeRecorderConfig,
    /// Faixas de áudio gravadas, em ordem (ver [`recorded_audio_tracks`]).
    tracks: Vec<u8>,
    paused: AtomicBool,
    /// Ligado quando uma divisão por tamanho falha; evita tentar de novo a cada intervalo.
    split_failed: AtomicBool,
    /// O FFmpeg encerrou sozinho no meio da gravação.
    died: AtomicBool,
    dropped_frames: AtomicU64,
    dropped_audio: AtomicU64,
    pipes: Mutex<Option<Pipes>>,
    clock: Mutex<Clock>,
    last_path: Mutex<Option<PathBuf>>,
    chain: AsyncMutex<Chain>,
    cancel: CancellationToken,
}

impl Shared {
    fn new(cfg: NativeRecorderConfig) -> Self {
        let tracks = recorded_audio_tracks(cfg.format, cfg.audio_tracks);
        Self {
            cfg,
            tracks,
            paused: AtomicBool::new(false),
            split_failed: AtomicBool::new(false),
            died: AtomicBool::new(false),
            dropped_frames: AtomicU64::new(0),
            dropped_audio: AtomicU64::new(0),
            pipes: Mutex::new(None),
            clock: Mutex::new(Clock {
                accumulated: Duration::ZERO,
                running_since: Some(Instant::now()),
            }),
            last_path: Mutex::new(None),
            chain: AsyncMutex::new(Chain::default()),
            cancel: CancellationToken::new(),
        }
    }

    /// Troca os canais de entrada. O canal anterior, devolvido, é solto pelo chamador, o que
    /// encerra o processo antigo do FFmpeg.
    fn install(&self, pipes: Option<Pipes>) -> Option<Pipes> {
        std::mem::replace(&mut *locked(&self.pipes), pipes)
    }

    fn frame_len(&self) -> usize {
        (self.cfg.width as usize)
            .saturating_mul(self.cfg.height as usize)
            .saturating_mul(4)
    }

    fn track_slot(&self, track: u8) -> Option<usize> {
        self.tracks.iter().position(|&t| t == track)
    }

    fn push_frame(&self, bgra: Bytes) {
        let guard = locked(&self.pipes);
        // Pausado ou entre processos: não é perda, só não há para onde enviar.
        let Some(pipes) = guard.as_ref() else {
            return;
        };
        if bgra.len() != self.frame_len() || pipes.frame_tx.try_send(bgra).is_err() {
            self.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn push_track_pcm(&self, track: u8, pcm: &Bytes) {
        // Faixa que a gravação não usa: nada a enviar.
        let (Some(slot), false) = (self.track_slot(track), pcm.is_empty()) else {
            return;
        };
        let guard = locked(&self.pipes);
        let Some(Some(tx)) = guard.as_ref().and_then(|p| p.audio_txs.get(slot)) else {
            return;
        };
        if tx.try_send(pcm.clone()).is_err() {
            self.dropped_audio.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Entrada de quadros e áudio da gravação ativa, para as threads de tempo real.
///
/// O gravador fica atrás de um mutex assíncrono, ocupado enquanto a gravação inicia, pausa ou é
/// consultada pela interface. O compositor e o mixer usavam `try_lock` e perdiam o quadro ou os
/// 10 ms de áudio quando ele estava ocupado. Por aqui a entrega só disputa um mutex segurado por
/// alguns nanossegundos.
#[derive(Clone, Default)]
pub struct RecorderTap(Arc<Mutex<Option<Arc<Shared>>>>);

impl RecorderTap {
    fn current(&self) -> Option<Arc<Shared>> {
        locked(&self.0).clone()
    }

    fn set(&self, shared: Option<Arc<Shared>>) {
        *locked(&self.0) = shared;
    }

    /// Há gravação ativa recebendo quadros (falso em pausa: não vale copiar o quadro).
    pub fn wants_frames(&self) -> bool {
        self.current()
            .is_some_and(|s| !s.paused.load(Ordering::Acquire))
    }

    /// Enfileira um quadro BGRA do tamanho do canvas. Nunca bloqueia: com a fila cheia, descarta
    /// e conta.
    pub fn push_frame(&self, bgra: Bytes) {
        if let Some(shared) = self.current() {
            shared.push_frame(bgra);
        }
    }

    /// Enfileira PCM `f32le` 48 kHz estéreo de uma faixa (ver [`pcm_to_bytes`]).
    pub fn push_track_pcm(&self, track: u8, pcm: &Bytes) {
        if let Some(shared) = self.current() {
            shared.push_track_pcm(track, pcm);
        }
    }
}

/// Inicia um processo do FFmpeg com nome único. Devolve o segmento, os canais e o caminho que
/// ele vai gravar primeiro.
async fn spawn_segment(
    cfg: &NativeRecorderConfig,
    chain: &mut Chain,
) -> Result<(Segment, Pipes, PathBuf), String> {
    let ext = recording_extension(cfg.format);
    let segmented = cfg.split_secs > 0;
    let base = resolve_file_stem(&cfg.filename_pattern, Local::now());
    let stem = unique_stem(&cfg.output_dir, &base, ext, segmented, &chain.taken);
    chain.taken.insert(stem.clone());
    let output = if segmented {
        segment_pattern(&cfg.output_dir, &stem, ext)
    } else {
        cfg.output_dir.join(format!("{stem}.{ext}"))
    };

    let bin = resolve_ffmpeg_bin(cfg.ffmpeg_path.as_deref());
    let is_mp4 = matches!(cfg.format, RecordingFormat::Mp4 | RecordingFormat::Mov);
    let hybrid_mp4 = is_mp4 && supports_hybrid_mp4(&bin).await;
    let tracks = recorded_audio_tracks(cfg.format, cfg.audio_tracks);
    let mut bridges = Vec::with_capacity(tracks.len());
    for _ in &tracks {
        bridges.push(start_native_audio_bridge(MultistreamInputMode::NativeRaw).await);
    }
    let args = {
        let audio: Vec<RecorderAudio<'_>> = tracks
            .iter()
            .zip(&bridges)
            .map(|(&track, (addr, _, _))| RecorderAudio {
                track,
                source: addr.as_deref(),
            })
            .collect();
        build_recorder_args(
            cfg.format,
            &cfg.encoder,
            &cfg.detected_encoder,
            cfg.width,
            cfg.height,
            &cfg.video,
            &audio,
            &output,
            cfg.split_secs,
            &cfg.audio_output,
            hybrid_mp4,
        )
    };
    let codec = if cfg.format == RecordingFormat::Webm {
        AudioCodec::Opus
    } else {
        AudioCodec::Aac
    };
    for note in audio_output_notes(&cfg.audio_output, codec, AudioSink::Recording) {
        log::info!("[native_recorder] {note}");
    }
    let mut audio_txs = Vec::with_capacity(bridges.len());
    let mut audio_tasks: Vec<JoinHandle<()>> = Vec::new();
    for (_, tx, task) in bridges {
        audio_txs.push(tx);
        audio_tasks.extend(task);
    }

    let mut cmd = Command::new(&bin);
    cmd.args(&args).stdout(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let in_and_err = crate::child_pipes::Pipes {
        stdin: true,
        stdout: false,
        stderr: true,
    };
    let (mut child, pipes) = match crate::child_pipes::spawn(&mut cmd, in_and_err).await {
        Ok(c) => c,
        Err(e) => {
            audio_tasks.iter().for_each(JoinHandle::abort);
            return Err(if e.kind() == std::io::ErrorKind::NotFound {
                "FFmpeg não encontrado".to_string()
            } else {
                format!("Falha ao iniciar o FFmpeg: {e}")
            });
        }
    };
    let (Some(stdin), Some(stderr)) = (pipes.stdin, pipes.stderr) else {
        let _ = child.start_kill();
        audio_tasks.iter().for_each(JoinHandle::abort);
        return Err("Falha ao abrir a entrada do FFmpeg".to_string());
    };

    let (frame_tx, frame_rx) = mpsc::channel::<Bytes>(VIDEO_QUEUE_CAP);
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let segment = Segment {
        bin,
        dir: cfg.output_dir.clone(),
        stem,
        ext,
        segmented,
        child,
        writer_task: spawn_frame_writer(stdin, frame_rx),
        audio_tasks,
        stderr_task: spawn_stderr_reader(stderr, tail.clone()),
        stderr_tail: tail,
    };
    let first = segment.first_path();
    Ok((
        segment,
        Pipes {
            frame_tx,
            audio_txs,
        },
        first,
    ))
}

/// Troca o processo atual por um novo quando o arquivo passa do limite de tamanho.
async fn rotate_for_size(shared: &Shared) {
    let mut chain = shared.chain.lock().await;
    if chain.current.is_none() {
        return;
    }
    match spawn_segment(&shared.cfg, &mut chain).await {
        Ok((segment, pipes, first)) => {
            // Instala os canais novos antes de fechar o antigo: a troca não perde quadros.
            shared.install(Some(pipes));
            *locked(&shared.last_path) = Some(first);
            if let Some(old) = chain.current.replace(segment) {
                let closed = old.close().await;
                absorb(&mut chain, closed);
            }
        }
        Err(message) => {
            // O arquivo atual continua gravando; só a divisão deixa de funcionar.
            log::warn!("[native_recorder] divisão por tamanho desativada: {message}");
            shared.split_failed.store(true, Ordering::Relaxed);
        }
    }
}

/// Verifica a cada intervalo se o FFmpeg continua vivo e se o arquivo passou do limite de tamanho.
fn spawn_monitor(shared: Arc<Shared>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shared.cancel.cancelled() => break,
                _ = tokio::time::sleep(SPLIT_CHECK_INTERVAL) => {}
            }
            let exited = {
                let mut chain = shared.chain.lock().await;
                chain
                    .current
                    .as_mut()
                    .is_some_and(|seg| matches!(seg.child.try_wait(), Ok(Some(_))))
            };
            if exited {
                shared.died.store(true, Ordering::Release);
                break;
            }
            let split_on =
                shared.cfg.split_bytes > 0 && !shared.split_failed.load(Ordering::Relaxed);
            if !split_on || shared.paused.load(Ordering::Acquire) {
                continue;
            }
            let over_limit = {
                let chain = shared.chain.lock().await;
                chain
                    .current
                    .as_ref()
                    .is_some_and(|seg| seg.bytes() >= shared.cfg.split_bytes)
            };
            if over_limit {
                rotate_for_size(&shared).await;
            }
        }
    })
}

/// Gravador nativo. Guarda no máximo uma sessão de FFmpeg ativa.
#[derive(Default)]
pub struct NativeRecorder {
    session: Option<RecordingSession>,
    tap: RecorderTap,
}

impl NativeRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Entrada de quadros e áudio que não depende do lock deste gravador.
    pub fn tap(&self) -> RecorderTap {
        self.tap.clone()
    }

    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    /// O FFmpeg encerrou sozinho (disco cheio, encoder que falhou…): a gravação precisa ser parada.
    pub fn has_died(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.shared.died.load(Ordering::Acquire))
    }

    /// Dimensões do canvas da sessão ativa (`None` quando parado).
    pub fn frame_size(&self) -> Option<(u32, u32)> {
        self.session
            .as_ref()
            .map(|s| (s.shared.cfg.width, s.shared.cfg.height))
    }

    pub fn status(&self) -> NativeRecorderStatus {
        match self.session.as_ref() {
            Some(s) => NativeRecorderStatus {
                recording: true,
                paused: s.shared.paused.load(Ordering::Acquire),
                path: locked(&s.shared.last_path).clone(),
                elapsed_sec: s.elapsed_sec(),
                dropped_frames: s.shared.dropped_frames.load(Ordering::Relaxed),
            },
            None => NativeRecorderStatus::default(),
        }
    }

    /// Inicia o FFmpeg e a gravação. Se já houver uma gravação, devolve o status atual.
    pub async fn start(
        &mut self,
        cfg: NativeRecorderConfig,
    ) -> Result<NativeRecorderStatus, String> {
        if self.session.is_some() {
            return Ok(self.status());
        }
        if cfg.width == 0 || cfg.height == 0 {
            return Err("Canvas indisponível para gravar".to_string());
        }
        if !cfg.width.is_multiple_of(2) || !cfg.height.is_multiple_of(2) {
            return Err(format!(
                "Dimensões ímpares do canvas não podem ser gravadas ({}x{})",
                cfg.width, cfg.height
            ));
        }
        fs::create_dir_all(&cfg.output_dir).map_err(|e| format!("Falha ao criar pasta: {e}"))?;

        let wanted = cfg.audio_tracks.count_ones();
        if cfg.format == RecordingFormat::Webm && wanted > 1 {
            log::warn!(
                "[native_recorder] WebM grava só uma faixa de áudio; as outras {} foram ignoradas",
                wanted - 1
            );
        }
        let shared = Arc::new(Shared::new(cfg));
        {
            let mut chain = shared.chain.lock().await;
            let (segment, pipes, first) = spawn_segment(&shared.cfg, &mut chain).await?;
            shared.install(Some(pipes));
            *locked(&shared.last_path) = Some(first);
            chain.current = Some(segment);
        }
        let monitor = spawn_monitor(shared.clone());
        self.tap.set(Some(shared.clone()));
        self.session = Some(RecordingSession {
            shared,
            monitor: Some(monitor),
        });
        Ok(self.status())
    }

    /// Pausa: fecha o arquivo atual e descarta quadros e áudio até a retomada.
    pub async fn pause(&self) -> Result<(), String> {
        match self.session.as_ref() {
            Some(session) => session.pause().await,
            None => Err(NO_ACTIVE_SESSION.to_string()),
        }
    }

    /// Retoma após pausa: abre um novo arquivo. Sem efeito se não estiver pausada.
    pub async fn resume(&self) -> Result<(), String> {
        match self.session.as_ref() {
            Some(session) => session.resume().await,
            None => Err(NO_ACTIVE_SESSION.to_string()),
        }
    }

    /// Enfileira um frame BGRA (`width * height * 4` bytes). Nunca bloqueia: descarta e conta
    /// quando a fila está cheia ou o tamanho não bate com o canvas da gravação.
    pub fn push_frame(&self, bgra: &[u8]) {
        if let Some(session) = self.session.as_ref() {
            session.shared.push_frame(Bytes::copy_from_slice(bgra));
        }
    }

    /// Enfileira PCM f32 intercalado 48 kHz estéreo.
    pub fn push_track_pcm(&self, track: u8, pcm_f32: &[f32]) {
        if let Some(session) = self.session.as_ref() {
            session.shared.push_track_pcm(track, &pcm_to_bytes(pcm_f32));
        }
    }

    /// Máscara (bit 0 = faixa 1) das faixas de áudio da gravação ativa; 0 quando parado.
    pub fn audio_track_mask(&self) -> u8 {
        self.session.as_ref().map_or(0, |s| {
            s.shared.tracks.iter().fold(0u8, |m, &t| m | (1 << (t - 1)))
        })
    }

    /// Retira a sessão ativa sem esperar o FFmpeg. Quem chama deve soltar o lock do motor
    /// antes de chamar [`RecordingSession::finish`], que pode levar até 15 s.
    pub fn take_session(&mut self) -> Option<RecordingSession> {
        self.tap.set(None);
        self.session.take()
    }
}

/// Sessão de gravação em curso: processo(s) FFmpeg e o monitor de divisão.
pub struct RecordingSession {
    shared: Arc<Shared>,
    monitor: Option<JoinHandle<()>>,
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.shared.cancel.cancel();
    }
}

impl RecordingSession {
    /// Último caminho gravado (o primeiro segmento, quando a gravação é dividida).
    pub fn path(&self) -> PathBuf {
        locked(&self.shared.last_path)
            .clone()
            .unwrap_or_else(|| self.shared.cfg.output_dir.clone())
    }

    /// Tempo de gravação, sem contar pausas.
    pub fn elapsed_sec(&self) -> u64 {
        locked(&self.shared.clock).elapsed().as_secs()
    }

    async fn pause(&self) -> Result<(), String> {
        let shared = &self.shared;
        let mut chain = shared.chain.lock().await;
        if shared.paused.load(Ordering::Acquire) {
            return Ok(());
        }
        shared.paused.store(true, Ordering::Release);
        // Solta os canais primeiro: o processo recebe EOF e finaliza o arquivo.
        shared.install(None);
        {
            let mut clock = locked(&shared.clock);
            if let Some(since) = clock.running_since.take() {
                clock.accumulated += since.elapsed();
            }
        }
        if let Some(seg) = chain.current.take() {
            let closed = seg.close().await;
            absorb(&mut chain, closed);
        }
        Ok(())
    }

    async fn resume(&self) -> Result<(), String> {
        let shared = &self.shared;
        let mut chain = shared.chain.lock().await;
        if !shared.paused.load(Ordering::Acquire) {
            return Ok(());
        }
        let (segment, pipes, first) = spawn_segment(&shared.cfg, &mut chain).await?;
        shared.install(Some(pipes));
        *locked(&shared.last_path) = Some(first);
        chain.current = Some(segment);
        locked(&shared.clock).running_since = Some(Instant::now());
        shared.paused.store(false, Ordering::Release);
        Ok(())
    }

    /// Fecha as entradas, espera o último processo finalizar (até 15 s, depois mata o processo)
    /// e devolve os arquivos gravados em ordem, ou uma mensagem em português explicando a falha.
    pub async fn finish(mut self) -> Result<Vec<PathBuf>, String> {
        self.shared.cancel.cancel();
        if let Some(monitor) = self.monitor.take() {
            let _ = monitor.await;
        }
        // Soltar os senders encerra a escrita: stdin do FFmpeg recebe EOF e a bridge fecha.
        self.shared.install(None);

        let mut chain = self.shared.chain.lock().await;
        if let Some(seg) = chain.current.take() {
            let closed = seg.close().await;
            absorb(&mut chain, closed);
        }
        let dropped_frames = self.shared.dropped_frames.load(Ordering::Relaxed);
        let dropped_audio = self.shared.dropped_audio.load(Ordering::Relaxed);
        if dropped_frames > 0 || dropped_audio > 0 {
            log::warn!(
                "[native_recorder] quadros descartados: {dropped_frames}, áudio descartado: {dropped_audio}"
            );
        }

        let files = std::mem::take(&mut chain.files);
        let errors = std::mem::take(&mut chain.errors);
        if !errors.is_empty() {
            return Err(errors.join(" | "));
        }
        if files.is_empty() {
            return Err("a gravação ficou vazia (nenhum quadro foi gravado)".to_string());
        }
        Ok(files)
    }
}

fn spawn_frame_writer(mut stdin: PipeWriter, mut rx: mpsc::Receiver<Bytes>) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if stdin.write_all(&frame).await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    })
}

fn spawn_stderr_reader(stderr: PipeReader, tail: Arc<Mutex<VecDeque<String>>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            if let Ok(mut ring) = tail.lock() {
                if ring.len() >= STDERR_TAIL_CAP {
                    ring.pop_front();
                }
                ring.push_back(line);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn args_for(format: RecordingFormat, audio: Option<&str>) -> Vec<String> {
        build_recorder_args(
            format,
            &EncoderSettings::default(),
            "libx264",
            1920,
            1080,
            &VideoSettings::default(),
            &[RecorderAudio {
                track: 1,
                source: audio,
            }],
            Path::new("/tmp/out.bin"),
            0,
            &AudioOutputSettings::default(),
            true,
        )
    }

    fn segment_args(format: RecordingFormat, secs: u64) -> Vec<String> {
        build_recorder_args(
            format,
            &EncoderSettings::default(),
            "libx264",
            1920,
            1080,
            &VideoSettings::default(),
            &[RecorderAudio {
                track: 1,
                source: Some("tcp://127.0.0.1:9"),
            }],
            Path::new("/tmp/out_%03d.bin"),
            secs,
            &AudioOutputSettings::default(),
            true,
        )
    }

    fn has_pair(args: &[String], key: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == key && w[1] == value)
    }

    #[test]
    fn mp4_is_fragmented_h264_aac() {
        let args = args_for(RecordingFormat::Mp4, Some("tcp://127.0.0.1:9"));
        assert!(has_pair(&args, "-movflags", MP4_HYBRID_FLAGS));
        assert!(has_pair(&args, "-c:v", "libx264"));
        assert!(args.contains(&"aac".to_string()));
        assert!(args.contains(&"pipe:0".to_string()));
        assert!(args.contains(&"tcp://127.0.0.1:9".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.bin"));
    }

    #[test]
    fn mov_is_fragmented_too() {
        let args = args_for(RecordingFormat::Mov, Some("tcp://127.0.0.1:9"));
        assert!(args.contains(&MP4_HYBRID_FLAGS.to_string()));
    }

    #[test]
    fn mkv_has_no_movflags_and_keeps_encoder() {
        let args = args_for(RecordingFormat::Mkv, Some("tcp://127.0.0.1:9"));
        assert!(!args.iter().any(|a| a == "-movflags"));
        assert!(has_pair(&args, "-c:v", "libx264"));
        assert!(args.contains(&"aac".to_string()));
    }

    #[test]
    fn webm_forces_vp9_and_opus() {
        let args = args_for(RecordingFormat::Webm, Some("tcp://127.0.0.1:9"));
        assert!(has_pair(&args, "-c:v", "libvpx-vp9"));
        assert!(has_pair(&args, "-c:a", "libopus"));
        assert!(!args.iter().any(|a| a == "libx264" || a == "aac"));
        assert!(!args.iter().any(|a| a == "-movflags"));
        // VP9 em tempo real: o modo padrão do libvpx não acompanha 1080p60 ao vivo.
        assert!(has_pair(&args, "-deadline", "realtime"));
        assert!(has_pair(&args, "-cpu-used", "8"));
        assert!(has_pair(&args, "-row-mt", "1"));
    }

    #[test]
    fn video_input_matches_canvas() {
        let args = args_for(RecordingFormat::Mkv, None);
        assert!(has_pair(&args, "-video_size", "1920x1080"));
        assert!(has_pair(&args, "-pix_fmt", "bgra"));
        assert!(has_pair(&args, "-framerate", "30"));
    }

    #[test]
    fn inputs_are_wallclock_timestamped_and_output_is_cfr() {
        let args = args_for(RecordingFormat::Mp4, Some("tcp://127.0.0.1:9"));
        let wallclock = args
            .windows(2)
            .filter(|w| w[0] == "-use_wallclock_as_timestamps" && w[1] == "1")
            .count();
        assert_eq!(wallclock, 2, "vídeo e áudio precisam de carimbo de relógio");
        assert!(has_pair(&args, "-fps_mode", "cfr"));
        assert!(has_pair(&args, "-af", AUDIO_RESAMPLE_FILTER));
    }

    #[test]
    fn missing_audio_bridge_uses_silence_and_shortest() {
        let args = args_for(RecordingFormat::Mp4, None);
        assert!(args.iter().any(|a| a.starts_with("anullsrc")));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.bin"));
        assert!(args.contains(&"-shortest".to_string()));
    }

    #[test]
    fn no_encoder_sentinel_falls_back_to_libx264() {
        let args = build_recorder_args(
            RecordingFormat::Mp4,
            &EncoderSettings::default(),
            NO_ENCODER,
            640,
            480,
            &VideoSettings::default(),
            &[RecorderAudio {
                track: 1,
                source: None,
            }],
            Path::new("/tmp/x.mp4"),
            0,
            &AudioOutputSettings::default(),
            true,
        );
        assert!(has_pair(&args, "-c:v", "libx264"));
    }

    #[test]
    fn time_split_uses_segment_muxer_with_keyframes_at_boundaries() {
        let args = segment_args(RecordingFormat::Mp4, 60);
        assert!(has_pair(&args, "-f", "segment"));
        assert!(has_pair(&args, "-segment_time", "60"));
        assert!(has_pair(&args, "-reset_timestamps", "1"));
        assert!(has_pair(&args, "-segment_format", "mp4"));
        assert!(has_pair(
            &args,
            "-force_key_frames",
            "expr:gte(t,n_forced*60)"
        ));
        assert!(has_pair(
            &args,
            "-segment_format_options",
            &format!("movflags={MP4_HYBRID_FLAGS}")
        ));
        // O movflags global não pode aparecer junto do muxer segment.
        assert!(!args.iter().any(|a| a == "-movflags"));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out_%03d.bin"));
    }

    #[test]
    fn mkv_segments_use_matroska_without_movflags() {
        let args = segment_args(RecordingFormat::Mkv, 30);
        assert!(has_pair(&args, "-segment_format", "matroska"));
        assert!(!args.iter().any(|a| a == "-segment_format_options"));
    }

    #[test]
    fn no_split_keeps_plain_output() {
        let args = args_for(RecordingFormat::Mp4, Some("tcp://127.0.0.1:9"));
        assert!(!args.iter().any(|a| a == "segment"));
        assert!(!args.iter().any(|a| a.starts_with("expr:")));
    }

    #[test]
    fn stem_follows_the_pattern_and_fixed_clock() {
        let now = Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap();
        assert_eq!(
            resolve_file_stem("PrismCast_%Y-%m-%d_%H-%M-%S", now),
            "PrismCast_2026-03-04_05-06-07"
        );
        assert_eq!(resolve_file_stem("aula_%d.%m", now), "aula_04.03");
    }

    #[test]
    fn stem_sanitizes_windows_invalid_characters() {
        let now = Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap();
        assert_eq!(
            resolve_file_stem("a<b>:c/d\\e|f?g*h", now),
            "a_b__c_d_e_f_g_h"
        );
        assert_eq!(sanitize_file_stem("nome. "), "nome");
    }

    #[test]
    fn empty_or_invalid_pattern_falls_back_to_default() {
        let now = Local.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap();
        assert_eq!(
            resolve_file_stem("   ", now),
            "PrismCast_2026-03-04_05-06-07"
        );
        assert_eq!(
            resolve_file_stem("%Q_invalido", now),
            "PrismCast_2026-03-04_05-06-07"
        );
        assert_eq!(
            resolve_file_stem("... ", now),
            "PrismCast_2026-03-04_05-06-07"
        );
    }

    #[test]
    fn unique_stem_never_overwrites() {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-unique-{}-{}",
            std::process::id(),
            line!()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("clip.mp4"), b"x").unwrap();
        let mut taken = HashSet::new();
        assert_eq!(unique_stem(&dir, "clip", "mp4", false, &taken), "clip_2");
        fs::write(dir.join("clip_2.mp4"), b"x").unwrap();
        assert_eq!(unique_stem(&dir, "clip", "mp4", false, &taken), "clip_3");
        taken.insert("clip_3".to_string());
        assert_eq!(unique_stem(&dir, "clip", "mp4", false, &taken), "clip_4");
        assert_eq!(unique_stem(&dir, "novo", "mp4", false, &taken), "novo");
        fs::write(dir.join("seg_000.mp4"), b"x").unwrap();
        assert_eq!(
            unique_stem(&dir, "seg", "mp4", true, &HashSet::new()),
            "seg_2"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_segment_files_orders_by_index_and_ignores_others() {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-segments-{}-{}",
            std::process::id(),
            line!()
        ));
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "rec_001.mp4",
            "rec_000.mp4",
            "rec_1.mp4",
            "rec_002.mkv",
            "other_000.mp4",
            "rec_1000.mp4",
        ] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let names: Vec<String> = list_segment_files(&dir, "rec", "mp4")
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["rec_000.mp4", "rec_001.mp4", "rec_1000.mp4"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn start_without_ffmpeg_reports_portuguese_error() {
        let dir = std::env::temp_dir().join("prismcast-native-rec-missing");
        let mut rec = NativeRecorder::new();
        let cfg = NativeRecorderConfig {
            output_dir: dir,
            format: RecordingFormat::Mp4,
            encoder: EncoderSettings::default(),
            detected_encoder: String::new(),
            ffmpeg_path: Some("/nonexistent/ffmpeg-prismcast-test".to_string()),
            width: 64,
            height: 64,
            video: VideoSettings::default(),
            filename_pattern: DEFAULT_FILENAME_PATTERN.to_string(),
            split_secs: 0,
            split_bytes: 0,
            audio_tracks: 1,
            audio_output: AudioOutputSettings::default(),
        };
        let err = rec.start(cfg).await.unwrap_err();
        assert_eq!(err, "FFmpeg não encontrado");
        assert!(!rec.is_active());
    }

    async fn ffmpeg_ready() -> bool {
        matches!(
            Command::new("ffmpeg")
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await,
            Ok(st) if st.success()
        )
    }

    fn ffprobe_ready() -> bool {
        std::process::Command::new("ffprobe")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|st| st.success())
            .unwrap_or(false)
    }

    /// Pasta exclusiva de um teste (evita colisão entre testes paralelos).
    fn case_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "prismcast-native-rec-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    /// Software H.264 que o `ffmpeg` do PATH tem de fato: libx264 (build GPL) ou
    /// libopenh264 (build LGPL, o que o PrismCast empacota).
    fn software_encoder_in_path() -> String {
        // Permite rodar a suíte de gravação contra qualquer encoder (ex.: h264_qsv).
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
            String::new()
        } else {
            "libopenh264".to_string()
        }
    }

    /// O OpenH264 escolhe o nível H.264 pela resolução; em 64x64 o nível não comporta 6 Mbps
    /// de ruído e o encoder aborta. Em resoluções reais (≥320) isso não ocorre.
    fn test_encoder_settings() -> EncoderSettings {
        let mut enc = EncoderSettings::default();
        if software_encoder_in_path() == "libopenh264" {
            enc.bitrate_kbps = 300;
            enc.max_bitrate_kbps = 300;
        }
        enc
    }

    fn test_config(
        dir: PathBuf,
        format: RecordingFormat,
        size: u32,
        split_secs: u64,
        split_bytes: u64,
    ) -> NativeRecorderConfig {
        NativeRecorderConfig {
            output_dir: dir,
            format,
            encoder: test_encoder_settings(),
            detected_encoder: software_encoder_in_path(),
            ffmpeg_path: None,
            width: size,
            height: size,
            video: VideoSettings {
                base_width: size,
                base_height: size,
                output_width: size,
                output_height: size,
                ..VideoSettings::default()
            },
            filename_pattern: DEFAULT_FILENAME_PATTERN.to_string(),
            split_secs,
            split_bytes,
            audio_tracks: 1,
            audio_output: AudioOutputSettings::default(),
        }
    }

    #[tokio::test]
    async fn tap_delivers_while_the_recorder_is_locked_and_stops_with_the_session() {
        let shared = Arc::new(Shared::new(test_config(
            std::env::temp_dir(),
            RecordingFormat::Mkv,
            64,
            0,
            0,
        )));
        let (frame_tx, mut frames) = mpsc::channel(1);
        let (audio_tx, mut audio) = mpsc::channel(4);
        shared.install(Some(Pipes {
            frame_tx,
            audio_txs: vec![Some(audio_tx)],
        }));
        let rec = NativeRecorder::new();
        let tap = rec.tap();
        assert!(!tap.wants_frames());
        rec.tap.set(Some(shared.clone()));
        let rec = AsyncMutex::new(rec);
        let mut guard = rec.lock().await;

        assert!(tap.wants_frames());
        let frame = Bytes::from(vec![3u8; 64 * 64 * 4]);
        tap.push_frame(frame.clone());
        tap.push_frame(frame.clone());
        tap.push_track_pcm(1, &Bytes::from_static(&[0; 8]));
        tap.push_track_pcm(2, &Bytes::from_static(&[0; 8]));
        assert_eq!(frames.try_recv().unwrap().as_ptr(), frame.as_ptr());
        assert_eq!(shared.dropped_frames.load(Ordering::Relaxed), 1);
        assert!(audio.try_recv().is_ok());
        assert!(audio.try_recv().is_err(), "faixa 2 não é gravada");

        shared.paused.store(true, Ordering::Release);
        assert!(!tap.wants_frames(), "em pausa não vale copiar o quadro");
        shared.paused.store(false, Ordering::Release);
        guard.take_session();
        assert!(!tap.wants_frames());
    }

    /// Alimenta a sessão por `duration` com um quadro e 30 ms de áudio a cada 30 ms.
    async fn feed(rec: &NativeRecorder, size: u32, duration: Duration, noisy: bool) {
        let pcm = vec![0.0f32; 48_000 * 30 / 1000 * 2];
        let begin = Instant::now();
        let mut n = 0u64;
        while begin.elapsed() < duration {
            rec.push_track_pcm(1, &pcm);
            let frame = if noisy {
                noise_frame(size, n)
            } else {
                vec![0x80u8; (size * size * 4) as usize]
            };
            rec.push_frame(&frame);
            n += 1;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Quadro com ruído pseudo-aleatório (xorshift): comprime mal, então o tamanho cresce depressa.
    fn noise_frame(size: u32, seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..(size * size * 4))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state & 0xFF) as u8
            })
            .collect()
    }

    /// Início e fim (em segundos) do último pacote de um fluxo, medidos com ffprobe.
    fn stream_span(path: &Path, selector: &str) -> Option<(f64, f64)> {
        let out = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                selector,
                "-show_entries",
                "packet=pts_time,duration_time",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let first = lines.next()?;
        let first_pts: f64 = first.split(',').next()?.trim().parse().ok()?;
        let last = text.lines().rev().find(|l| !l.trim().is_empty())?;
        let mut cols = last.split(',');
        let pts: f64 = cols.next()?.trim().parse().ok()?;
        let dur: f64 = cols.next()?.trim().parse().ok()?;
        Some((first_pts, pts + dur))
    }

    fn file_duration(path: &Path) -> f64 {
        let (start, end) = stream_span(path, "v:0").expect("duração do vídeo");
        end - start
    }

    /// Grava ~1 s de quadros 64x64 + silêncio. Pula quando não há `ffmpeg` no PATH.
    async fn record_roundtrip(format: RecordingFormat) -> Option<PathBuf> {
        if !ffmpeg_ready().await {
            eprintln!("ffmpeg ausente no PATH: teste de integração ignorado");
            return None;
        }
        let dir = case_dir(recording_extension(format));
        let mut rec = NativeRecorder::new();
        let mut cfg = test_config(dir, format, 64, 0, 0);
        // Como o app: usa o encoder que o probe achou (o FFmpeg LGPL não tem libx264).
        cfg.detected_encoder = crate::multistream::probe_encoder(None).await.encoder;
        rec.start(cfg)
            .await
            .expect("start deve funcionar com ffmpeg");
        feed(&rec, 64, Duration::from_millis(1000), false).await;
        let session = rec.take_session().expect("sessão ativa");
        let files = session.finish().await.expect("finish deve concluir");
        let path = files.last().cloned().expect("ao menos um arquivo");
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert!(size > 0, "arquivo gravado vazio: {}", path.display());
        Some(path)
    }

    #[tokio::test]
    async fn integration_records_mp4_with_ffmpeg() {
        if let Some(path) = record_roundtrip(RecordingFormat::Mp4).await {
            assert!(path.exists());
        }
    }

    /// Fluxo real do app: probe de encoder + gravação MP4 com o padrão de gravação (CQP).
    /// Com o FFmpeg LGPL empacotado (sem libx264) isso falhava com "Unknown encoder 'libx264'".
    async fn record_with_detected(detected: String) -> PathBuf {
        let dir = case_dir("mp4");
        let mut cfg = test_config(dir, RecordingFormat::Mp4, 64, 0, 0);
        cfg.encoder = EncoderSettings::recording_default();
        cfg.detected_encoder = detected.clone();
        let mut rec = NativeRecorder::new();
        rec.start(cfg)
            .await
            .unwrap_or_else(|e| panic!("start com {detected}: {e}"));
        feed(&rec, 64, Duration::from_millis(1000), false).await;
        let session = rec.take_session().expect("sessão ativa");
        let files = session
            .finish()
            .await
            .unwrap_or_else(|e| panic!("gravação com {detected} falhou: {e}"));
        let path = files.last().cloned().expect("ao menos um arquivo");
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert!(size > 0, "arquivo vazio com {detected}: {}", path.display());
        path
    }

    #[tokio::test]
    async fn integration_records_mp4_with_probed_encoder() {
        if !ffmpeg_ready().await {
            eprintln!("ffmpeg ausente no PATH: teste de integração ignorado");
            return;
        }
        let probe = crate::multistream::probe_encoder(None).await;
        assert!(probe.ffmpeg_found);
        assert_ne!(probe.encoder, "nenhum", "nenhum encoder H.264 utilizável");
        eprintln!("encoder detectado: {}", probe.encoder);
        record_with_detected(probe.encoder).await;
    }

    #[tokio::test]
    async fn integration_records_mp4_with_software_fallback() {
        if !ffmpeg_ready().await {
            eprintln!("ffmpeg ausente no PATH: teste de integração ignorado");
            return;
        }
        // O mesmo software que o probe escolheria sem GPU.
        let mut chosen = None;
        for enc in crate::multistream::SOFTWARE_H264_FALLBACKS {
            let args = [
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                enc,
                "-f",
                "null",
                "-",
            ];
            if matches!(
                crate::multistream::run_ffmpeg_probe("ffmpeg", &args, Duration::from_secs(8)).await,
                Ok(true)
            ) {
                chosen = Some(enc.to_string());
                break;
            }
        }
        let enc = chosen.expect("nenhum encoder H.264 de software no ffmpeg");
        eprintln!("software escolhido: {enc}");
        record_with_detected(enc).await;
    }

    #[tokio::test]
    async fn integration_records_mkv_with_ffmpeg() {
        if let Some(path) = record_roundtrip(RecordingFormat::Mkv).await {
            assert!(path.exists());
        }
    }

    #[tokio::test]
    async fn av_stays_in_sync_when_video_frames_are_lost() {
        if !ffmpeg_ready().await || !ffprobe_ready() {
            eprintln!("ffmpeg/ffprobe ausentes: teste de sincronia ignorado");
            return;
        }
        let dir = case_dir("sync");
        let mut rec = NativeRecorder::new();
        rec.start(test_config(dir.clone(), RecordingFormat::Mp4, 64, 0, 0))
            .await
            .expect("start");
        // ~25% dos quadros não chegam. Sem carimbo de relógio o vídeo ficaria ~0,75 s mais curto.
        let pcm = vec![0.0f32; 48_000 * 30 / 1000 * 2];
        let begin = Instant::now();
        let mut tick = 0u64;
        while begin.elapsed() < Duration::from_secs(3) {
            rec.push_track_pcm(1, &pcm);
            if tick % 4 != 3 {
                rec.push_frame(&vec![0x80u8; 64 * 64 * 4]);
            }
            tick += 1;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let files = rec
            .take_session()
            .expect("sessão ativa")
            .finish()
            .await
            .expect("finish");
        let path = files.last().cloned().expect("arquivo");
        let video = file_duration(&path);
        let (a_start, a_end) = stream_span(&path, "a:0").expect("áudio presente");
        let audio = a_end - a_start;
        assert!(
            (video - audio).abs() < 0.150,
            "vídeo {video:.3}s e áudio {audio:.3}s divergem demais"
        );
        assert!(video > 2.5, "vídeo deveria cobrir ~3 s, teve {video:.3}s");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn time_split_produces_several_files() {
        if !ffmpeg_ready().await || !ffprobe_ready() {
            eprintln!("ffmpeg/ffprobe ausentes: teste de divisão ignorado");
            return;
        }
        let dir = case_dir("split-time");
        let mut rec = NativeRecorder::new();
        rec.start(test_config(dir.clone(), RecordingFormat::Mp4, 64, 1, 0))
            .await
            .expect("start");
        feed(&rec, 64, Duration::from_millis(2500), false).await;
        let files = rec
            .take_session()
            .expect("sessão ativa")
            .finish()
            .await
            .expect("finish");
        assert!(files.len() >= 2, "esperava ≥2 arquivos, veio {files:?}");
        for f in &files {
            assert!(f.exists(), "segmento sumiu: {}", f.display());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn size_split_rotates_when_file_grows_past_limit() {
        if !ffmpeg_ready().await {
            eprintln!("ffmpeg ausente: teste de divisão por tamanho ignorado");
            return;
        }
        let dir = case_dir("split-size");
        let mut rec = NativeRecorder::new();
        // 320x320: em 64x64 o OpenH264 não comporta a taxa padrão (ver test_encoder_settings).
        let mut cfg = test_config(dir.clone(), RecordingFormat::Mp4, 320, 0, 40_000);
        cfg.encoder = EncoderSettings::default();
        rec.start(cfg).await.expect("start");
        feed(&rec, 320, Duration::from_millis(3000), true).await;
        let files = rec
            .take_session()
            .expect("sessão ativa")
            .finish()
            .await
            .expect("finish");
        assert!(files.len() >= 2, "esperava ≥2 arquivos, veio {files:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pause_closes_the_file_and_resume_opens_another() {
        if !ffmpeg_ready().await || !ffprobe_ready() {
            eprintln!("ffmpeg/ffprobe ausentes: teste de pausa ignorado");
            return;
        }
        let dir = case_dir("pause");
        let mut rec = NativeRecorder::new();
        rec.start(test_config(dir.clone(), RecordingFormat::Mp4, 64, 0, 0))
            .await
            .expect("start");
        feed(&rec, 64, Duration::from_millis(1000), false).await;
        rec.pause().await.expect("pausa");
        assert!(rec.status().paused);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        rec.resume().await.expect("retomada");
        assert!(!rec.status().paused);
        feed(&rec, 64, Duration::from_millis(1000), false).await;
        let files = rec
            .take_session()
            .expect("sessão ativa")
            .finish()
            .await
            .expect("finish");
        assert_eq!(files.len(), 2, "pausa deve gerar um arquivo por trecho");
        // O intervalo pausado (1,2 s) não entra em nenhum dos arquivos.
        let total: f64 = files.iter().map(|f| file_duration(f)).sum();
        assert!(
            total < 2.6,
            "trechos somam {total:.2}s; a pausa vazou para o arquivo"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorded_tracks_follow_mask_and_webm_keeps_one() {
        assert_eq!(
            recorded_audio_tracks(RecordingFormat::Mkv, 0b0000_0101),
            vec![1, 3]
        );
        assert_eq!(
            recorded_audio_tracks(RecordingFormat::Mp4, 0b0010_0000),
            vec![6]
        );
        assert_eq!(recorded_audio_tracks(RecordingFormat::Mkv, 0), vec![1]);
        assert_eq!(
            recorded_audio_tracks(RecordingFormat::Webm, 0b0000_0111),
            vec![1]
        );
    }

    #[test]
    fn multi_track_maps_each_audio_input_with_title() {
        let audio = [
            RecorderAudio {
                track: 1,
                source: Some("tcp://127.0.0.1:1"),
            },
            RecorderAudio {
                track: 3,
                source: None,
            },
        ];
        let args = build_recorder_args(
            RecordingFormat::Mkv,
            &EncoderSettings::default(),
            "libx264",
            640,
            480,
            &VideoSettings::default(),
            &audio,
            Path::new("/tmp/multi.mkv"),
            0,
            &AudioOutputSettings::default(),
            true,
        );
        assert!(has_pair(&args, "-map", "0:v:0"));
        assert!(has_pair(&args, "-map", "1:a:0"));
        assert!(has_pair(&args, "-map", "2:a:0"));
        assert!(has_pair(&args, "-metadata:s:a:0", "title=Faixa 1"));
        assert!(has_pair(&args, "-metadata:s:a:1", "title=Faixa 3"));
        // Vídeo e a faixa PCM têm relógio de parede; o silêncio (anullsrc) gera o próprio tempo.
        assert_eq!(
            args.iter()
                .filter(|a| a.as_str() == "-use_wallclock_as_timestamps")
                .count(),
            2
        );
        // Uma faixa em silêncio: o fim segue o vídeo.
        assert!(args.contains(&"-shortest".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/multi.mkv"));
    }

    #[test]
    fn single_track_has_no_titles() {
        let audio = [RecorderAudio {
            track: 1,
            source: Some("tcp://127.0.0.1:1"),
        }];
        let args = build_recorder_args(
            RecordingFormat::Mp4,
            &EncoderSettings::default(),
            "libx264",
            640,
            480,
            &VideoSettings::default(),
            &audio,
            Path::new("/tmp/one.mp4"),
            0,
            &AudioOutputSettings::default(),
            true,
        );
        assert!(!args.iter().any(|a| a.starts_with("-metadata:s:a")));
        assert!(has_pair(&args, "-af", AUDIO_RESAMPLE_FILTER));
    }

    /// Alimenta as faixas indicadas com PCM de 30 ms a cada 30 ms, por `duration`.
    async fn feed_tracks(rec: &NativeRecorder, size: u32, duration: Duration, tracks: &[u8]) {
        let pcm = vec![0.0f32; 48_000 * 30 / 1000 * 2];
        let begin = Instant::now();
        let mut n = 0u64;
        while begin.elapsed() < duration {
            for &track in tracks {
                rec.push_track_pcm(track, &pcm);
            }
            rec.push_frame(&noise_frame(size, n));
            n += 1;
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    fn ffprobe_lines(path: &Path, args: &[&str]) -> Vec<String> {
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error"])
            .args(args)
            .arg(path)
            .output()
            .expect("ffprobe deve rodar");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    #[tokio::test]
    async fn integration_records_two_audio_tracks_to_mkv() {
        if !ffmpeg_ready().await || !ffprobe_ready() {
            eprintln!("ffmpeg/ffprobe ausentes: teste de duas faixas ignorado");
            return;
        }
        let dir = case_dir("two-tracks");
        let mut rec = NativeRecorder::new();
        let mut cfg = test_config(dir.clone(), RecordingFormat::Mkv, 64, 0, 0);
        cfg.audio_tracks = 0b0000_0101; // faixas 1 e 3
        rec.start(cfg)
            .await
            .expect("start deve funcionar com ffmpeg");
        feed_tracks(&rec, 64, Duration::from_millis(1000), &[1, 3]).await;
        let files = rec
            .take_session()
            .expect("sessão ativa")
            .finish()
            .await
            .expect("finish deve concluir");
        let path = files.last().cloned().expect("ao menos um arquivo");

        let audio_streams = ffprobe_lines(
            &path,
            &[
                "-select_streams",
                "a",
                "-show_entries",
                "stream=index",
                "-of",
                "csv=p=0",
            ],
        );
        assert_eq!(
            audio_streams.len(),
            2,
            "esperava 2 faixas: {audio_streams:?}"
        );
        let titles = ffprobe_lines(
            &path,
            &[
                "-select_streams",
                "a",
                "-show_entries",
                "stream_tags=title",
                "-of",
                "csv=p=0",
            ],
        );
        assert_eq!(titles, vec!["Faixa 1".to_string(), "Faixa 3".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod audio_output_recorder_tests {
    use super::*;
    use crate::protocol::{ChannelLayout, MeterDecay, PeakMeter};

    fn out(rate: u32, layout: ChannelLayout) -> AudioOutputSettings {
        AudioOutputSettings {
            sample_rate: rate,
            channel_layout: layout,
            meter_decay: MeterDecay::Fast,
            peak_meter: PeakMeter::Sample,
        }
    }

    /// Valor de `flag` nas opções de saída. A última ocorrência vence: as entradas PCM também
    /// têm `-ar`/`-ac` (48 kHz estéreo), mas vêm antes e não são o que este teste confere.
    fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .rposition(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    fn build(format: RecordingFormat, tracks: usize, audio: &AudioOutputSettings) -> Vec<String> {
        let entries: Vec<RecorderAudio<'_>> = (1..=tracks)
            .map(|t| RecorderAudio {
                track: t as u8,
                source: Some("tcp://127.0.0.1:9"),
            })
            .collect();
        build_recorder_args(
            format,
            &EncoderSettings::default(),
            "libx264",
            1920,
            1080,
            &VideoSettings::default(),
            &entries,
            Path::new("/tmp/out.bin"),
            0,
            audio,
            true,
        )
    }

    const PAN_5_1: &str = "pan=5.1|c0=c0|c1=c1|c2=0*c0|c3=0*c0|c4=0*c0|c5=0*c0";

    #[test]
    fn webm_5_1_at_44k_is_opus_48k_six_channels_with_mapping_family() {
        let args = build(
            RecordingFormat::Webm,
            1,
            &out(44_100, ChannelLayout::FivePointOne),
        );
        assert_eq!(value(&args, "-c:a"), Some("libopus"));
        assert_eq!(value(&args, "-ar"), Some("48000"));
        assert_eq!(value(&args, "-ac"), Some("6"));
        assert_eq!(value(&args, "-mapping_family"), Some("1"));
        assert_eq!(
            value(&args, "-af"),
            Some(format!("{AUDIO_RESAMPLE_FILTER},{PAN_5_1}").as_str())
        );
    }

    #[test]
    fn mkv_5_1_at_44k_is_aac_44k_with_scaled_bitrate() {
        let args = build(
            RecordingFormat::Mkv,
            1,
            &out(44_100, ChannelLayout::FivePointOne),
        );
        assert_eq!(value(&args, "-c:a"), Some("aac"));
        assert_eq!(value(&args, "-ar"), Some("44100"));
        assert_eq!(value(&args, "-ac"), Some("6"));
        assert_eq!(value(&args, "-b:a"), Some("480k"));
        assert!(value(&args, "-mapping_family").is_none());
        assert_eq!(
            value(&args, "-af"),
            Some(format!("{AUDIO_RESAMPLE_FILTER},{PAN_5_1}").as_str())
        );
    }

    #[test]
    fn default_stereo_keeps_plain_resample_filter() {
        let args = build(RecordingFormat::Mp4, 1, &AudioOutputSettings::default());
        assert_eq!(value(&args, "-c:a"), Some("aac"));
        assert_eq!(value(&args, "-ar"), Some("48000"));
        assert_eq!(value(&args, "-ac"), Some("2"));
        assert_eq!(value(&args, "-b:a"), Some("160k"));
        assert_eq!(value(&args, "-af"), Some(AUDIO_RESAMPLE_FILTER));
    }

    #[test]
    fn mono_recording_downmixes_with_pan_mono() {
        let args = build(RecordingFormat::Mkv, 1, &out(48_000, ChannelLayout::Mono));
        assert_eq!(value(&args, "-ac"), Some("1"));
        assert_eq!(
            value(&args, "-af"),
            Some(format!("{AUDIO_RESAMPLE_FILTER},pan=mono|c0=0.5*c0+0.5*c1").as_str())
        );
    }

    #[test]
    fn every_track_shares_one_af_chain() {
        let args = build(
            RecordingFormat::Mkv,
            3,
            &out(48_000, ChannelLayout::SevenPointOne),
        );
        assert_eq!(args.iter().filter(|a| *a == "-af").count(), 1);
        // Três faixas, todas com layout de 7.1 (oito canais) e um único filtro.
        assert_eq!(value(&args, "-ac"), Some("8"));
        assert!(value(&args, "-af").unwrap().contains("pan=7.1|"));
        assert_eq!(args.iter().filter(|a| *a == "-map").count(), 4);
    }
}

//! Gravador nativo: envia os frames BGRA do compositor e o PCM mixado diretamente ao FFmpeg,
//! que grava o arquivo final no contêiner escolhido. Não há WebM intermediário nem remux.
//!
//! - MP4/MOV: fragmentado (`frag_keyframe+empty_moov+default_base_moof`), então uma queda do
//!   processo ainda deixa um arquivo reproduzível.
//! - MKV: Matroska direto.
//! - WebM: VP9 + Opus forçados (WebM não aceita H.264/AAC).
//!
//! O áudio chega ao FFmpeg pela mesma bridge TCP loopback usada na transmissão.

use crate::encoder::av_encoder_args;
use crate::multistream::{resolve_ffmpeg_bin, start_native_audio_bridge, MultistreamInputMode};
use crate::protocol::{EncoderSettings, RecordingFormat};
use crate::recorder::{recording_extension, unique_timestamp_stamp};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Frames de vídeo em espera antes de descartar (cada frame 1080p BGRA ocupa ~8 MiB).
const VIDEO_QUEUE_CAP: usize = 6;
/// Tempo máximo para o FFmpeg finalizar o arquivo após o fim da entrada.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const STDERR_TAIL_CAP: usize = 20;
/// Valor devolvido por `probe_encoder` quando nenhum encoder foi encontrado.
const NO_ENCODER: &str = "nenhum";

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
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Estado observável do gravador nativo.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NativeRecorderStatus {
    pub recording: bool,
    pub path: Option<PathBuf>,
    pub elapsed_sec: u64,
    pub dropped_frames: u64,
}

/// Monta os argumentos do FFmpeg que gravam direto no arquivo final.
///
/// Entrada 0: BGRA cru em `pipe:0`. Entrada 1: PCM f32le 48 kHz estéreo em `audio_input`
/// (ou `anullsrc` quando a bridge não abriu, com `-shortest` para encerrar junto do vídeo).
#[allow(clippy::too_many_arguments)]
pub fn build_recorder_args(
    format: RecordingFormat,
    encoder: &EncoderSettings,
    detected_encoder: &str,
    width: u32,
    height: u32,
    fps: u32,
    audio_input: Option<&str>,
    output: &Path,
) -> Vec<String> {
    let fps = fps.clamp(1, 240);
    let detected = if detected_encoder == NO_ENCODER {
        ""
    } else {
        detected_encoder
    };
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-y"]
        .iter()
        .map(|s| s.to_string())
        .collect();

    if format != RecordingFormat::Webm && detected == "h264_vaapi" {
        args.extend(
            ["-vaapi_device", "/dev/dri/renderD128"]
                .iter()
                .map(|s| s.to_string()),
        );
    }

    // Entrada 0: vídeo BGRA cru do compositor
    args.extend(
        [
            "-thread_queue_size",
            "64",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            "pipe:0",
        ]
        .iter()
        .map(|s| s.to_string()),
    );

    // Entrada 1: áudio PCM da bridge, ou silêncio se ela não estiver disponível
    let needs_shortest = match audio_input.map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => {
            args.extend(
                [
                    "-thread_queue_size",
                    "64",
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
            false
        }
        None => {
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
            true
        }
    };

    args.extend(
        ["-map", "0:v:0", "-map", "1:a:0"]
            .iter()
            .map(|s| s.to_string()),
    );

    let bitrate = encoder.bitrate_kbps.max(500);
    match format {
        RecordingFormat::Webm => {
            let gop = (fps * encoder.keyint_sec.max(1)).to_string();
            args.extend(
                [
                    "-c:v",
                    "libvpx-vp9",
                    "-b:v",
                    &format!("{bitrate}k"),
                    "-pix_fmt",
                    "yuv420p",
                    "-r",
                    &fps.to_string(),
                    "-g",
                    &gop,
                    "-c:a",
                    "libopus",
                    "-b:a",
                    &format!("{}k", encoder.audio_bitrate_kbps.max(32)),
                    "-ar",
                    "48000",
                    "-ac",
                    "2",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        RecordingFormat::Mp4 | RecordingFormat::Mov => {
            args.extend(av_encoder_args(encoder, detected, fps, bitrate));
            args.extend(
                ["-movflags", "+frag_keyframe+empty_moov+default_base_moof"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        RecordingFormat::Mkv => {
            args.extend(av_encoder_args(encoder, detected, fps, bitrate));
        }
    }

    if needs_shortest {
        args.push("-shortest".to_string());
    }
    args.push(output.to_string_lossy().into_owned());
    args
}

/// Gravador nativo. Guarda no máximo uma sessão de FFmpeg ativa.
#[derive(Default)]
pub struct NativeRecorder {
    session: Option<RecordingSession>,
}

impl NativeRecorder {
    pub fn new() -> Self {
        Self { session: None }
    }

    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    /// Dimensões do canvas da sessão ativa (`None` quando parado).
    pub fn frame_size(&self) -> Option<(u32, u32)> {
        self.session.as_ref().map(|s| (s.width, s.height))
    }

    pub fn status(&self) -> NativeRecorderStatus {
        match self.session.as_ref() {
            Some(s) => NativeRecorderStatus {
                recording: true,
                path: Some(s.path.clone()),
                elapsed_sec: s.started.elapsed().as_secs(),
                dropped_frames: s.dropped_frames.load(Ordering::Relaxed),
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
        let path = cfg.output_dir.join(format!(
            "PrismCast_{}.{}",
            unique_timestamp_stamp(),
            recording_extension(cfg.format)
        ));

        let bin = resolve_ffmpeg_bin(cfg.ffmpeg_path.as_deref());
        let (audio_addr, audio_tx, audio_task) =
            start_native_audio_bridge(MultistreamInputMode::NativeRaw).await;
        let args = build_recorder_args(
            cfg.format,
            &cfg.encoder,
            &cfg.detected_encoder,
            cfg.width,
            cfg.height,
            cfg.fps,
            audio_addr.as_deref(),
            &path,
        );

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Some(task) = audio_task {
                    task.abort();
                }
                return Err(if e.kind() == std::io::ErrorKind::NotFound {
                    "FFmpeg não encontrado".to_string()
                } else {
                    format!("Falha ao iniciar o FFmpeg: {e}")
                });
            }
        };
        let (Some(stdin), Some(stderr)) = (child.stdin.take(), child.stderr.take()) else {
            let _ = child.start_kill();
            return Err("Falha ao abrir a entrada do FFmpeg".to_string());
        };

        let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(VIDEO_QUEUE_CAP);
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        self.session = Some(RecordingSession {
            path,
            started: Instant::now(),
            width: cfg.width,
            height: cfg.height,
            frame_tx: Some(frame_tx),
            audio_tx,
            dropped_frames: AtomicU64::new(0),
            dropped_audio: AtomicU64::new(0),
            child,
            writer_task: spawn_frame_writer(stdin, frame_rx),
            audio_task,
            stderr_task: spawn_stderr_reader(stderr, tail.clone()),
            stderr_tail: tail,
        });
        Ok(self.status())
    }

    /// Enfileira um frame BGRA (`width * height * 4` bytes). Nunca bloqueia: descarta e conta
    /// quando a fila está cheia ou o tamanho não bate com o canvas da gravação.
    pub fn push_frame(&self, bgra: &[u8]) {
        if let Some(session) = self.session.as_ref() {
            session.push_frame(bgra);
        }
    }

    /// Enfileira PCM f32 intercalado 48 kHz estéreo.
    pub fn push_pcm(&self, pcm_f32: &[f32]) {
        if let Some(session) = self.session.as_ref() {
            session.push_pcm(pcm_f32);
        }
    }

    /// Retira a sessão ativa sem esperar o FFmpeg. Quem chama deve soltar o lock do motor
    /// antes de chamar [`RecordingSession::finish`], que pode levar até 15 s.
    pub fn take_session(&mut self) -> Option<RecordingSession> {
        self.session.take()
    }
}

/// Sessão de gravação em curso: processo FFmpeg e as tarefas que alimentam seus pipes.
pub struct RecordingSession {
    path: PathBuf,
    started: Instant,
    width: u32,
    height: u32,
    frame_tx: Option<mpsc::Sender<Vec<u8>>>,
    audio_tx: Option<mpsc::Sender<Vec<u8>>>,
    dropped_frames: AtomicU64,
    dropped_audio: AtomicU64,
    child: Child,
    writer_task: JoinHandle<()>,
    audio_task: Option<JoinHandle<()>>,
    stderr_task: JoinHandle<()>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl RecordingSession {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn elapsed_sec(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    fn push_frame(&self, bgra: &[u8]) {
        let Some(tx) = self.frame_tx.as_ref() else {
            return;
        };
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        if bgra.len() != expected {
            self.dropped_frames.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if tx.try_send(bgra.to_vec()).is_err() {
            self.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn push_pcm(&self, pcm_f32: &[f32]) {
        let (Some(tx), false) = (self.audio_tx.as_ref(), pcm_f32.is_empty()) else {
            return;
        };
        let mut bytes = Vec::with_capacity(pcm_f32.len() * 4);
        for &sample in pcm_f32 {
            let clamped = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            bytes.extend_from_slice(&clamped.to_le_bytes());
        }
        if tx.try_send(bytes).is_err() {
            self.dropped_audio.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Fecha as entradas, espera o FFmpeg finalizar o arquivo (até 15 s, depois mata o processo)
    /// e devolve o caminho final, ou uma mensagem em português explicando a falha.
    pub async fn finish(mut self) -> Result<PathBuf, String> {
        // Soltar os senders encerra as tarefas de escrita: stdin do FFmpeg recebe EOF e a bridge
        // de áudio fecha o socket.
        self.frame_tx.take();
        self.audio_tx.take();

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

        if let Some(task) = self.audio_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), &mut self.stderr_task).await;

        let tail = self
            .stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();
        let size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let dropped_frames = self.dropped_frames.load(Ordering::Relaxed);
        let dropped_audio = self.dropped_audio.load(Ordering::Relaxed);
        if dropped_frames > 0 || dropped_audio > 0 {
            log::warn!(
                "[native_recorder] quadros descartados: {dropped_frames}, áudio descartado: {dropped_audio}"
            );
        }

        match exit {
            Some(st) if st.success() && size > 0 => Ok(self.path.clone()),
            Some(st) if st.success() => {
                Err("a gravação ficou vazia (nenhum quadro foi gravado)".to_string())
            }
            Some(_) => Err(if tail.is_empty() {
                "o FFmpeg encerrou com erro durante a gravação".to_string()
            } else {
                format!("o FFmpeg encerrou com erro durante a gravação: {tail}")
            }),
            None => {
                Err("o FFmpeg não encerrou a tempo; o arquivo pode estar incompleto".to_string())
            }
        }
    }
}

fn spawn_frame_writer(mut stdin: ChildStdin, mut rx: mpsc::Receiver<Vec<u8>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if stdin.write_all(&frame).await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    })
}

fn spawn_stderr_reader(stderr: ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) -> JoinHandle<()> {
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

    fn args_for(format: RecordingFormat, audio: Option<&str>) -> Vec<String> {
        build_recorder_args(
            format,
            &EncoderSettings::default(),
            "libx264",
            1920,
            1080,
            30,
            audio,
            Path::new("/tmp/out.bin"),
        )
    }

    fn has_pair(args: &[String], key: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == key && w[1] == value)
    }

    #[test]
    fn mp4_is_fragmented_h264_aac() {
        let args = args_for(RecordingFormat::Mp4, Some("tcp://127.0.0.1:9"));
        assert!(has_pair(
            &args,
            "-movflags",
            "+frag_keyframe+empty_moov+default_base_moof"
        ));
        assert!(has_pair(&args, "-c:v", "libx264"));
        assert!(args.contains(&"aac".to_string()));
        assert!(args.contains(&"pipe:0".to_string()));
        assert!(args.contains(&"tcp://127.0.0.1:9".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.bin"));
    }

    #[test]
    fn mov_is_fragmented_too() {
        let args = args_for(RecordingFormat::Mov, Some("tcp://127.0.0.1:9"));
        assert!(args.contains(&"+frag_keyframe+empty_moov+default_base_moof".to_string()));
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
    }

    #[test]
    fn video_input_matches_canvas() {
        let args = args_for(RecordingFormat::Mkv, None);
        assert!(has_pair(&args, "-video_size", "1920x1080"));
        assert!(has_pair(&args, "-pix_fmt", "bgra"));
        assert!(has_pair(&args, "-framerate", "30"));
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
            30,
            None,
            Path::new("/tmp/x.mp4"),
        );
        assert!(has_pair(&args, "-c:v", "libx264"));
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
            fps: 30,
        };
        let err = rec.start(cfg).await.unwrap_err();
        assert_eq!(err, "FFmpeg não encontrado");
        assert!(!rec.is_active());
    }

    /// Grava ~1 s de quadros 64x64 + silêncio. Pula quando não há `ffmpeg` no PATH.
    async fn record_roundtrip(format: RecordingFormat) -> Option<PathBuf> {
        let probe = Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if !matches!(probe, Ok(st) if st.success()) {
            eprintln!("ffmpeg ausente no PATH: teste de integração ignorado");
            return None;
        }
        let dir = std::env::temp_dir().join(format!(
            "prismcast-native-rec-{}",
            recording_extension(format)
        ));
        let _ = fs::remove_dir_all(&dir);
        let mut rec = NativeRecorder::new();
        let cfg = NativeRecorderConfig {
            output_dir: dir,
            format,
            encoder: EncoderSettings::default(),
            detected_encoder: String::new(),
            ffmpeg_path: None,
            width: 64,
            height: 64,
            fps: 30,
        };
        rec.start(cfg)
            .await
            .expect("start deve funcionar com ffmpeg");
        let frame = vec![0x80u8; 64 * 64 * 4];
        let silence = vec![0.0f32; 48_000 / 50 * 2];
        for _ in 0..30 {
            rec.push_frame(&frame);
            rec.push_pcm(&silence);
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
        let session = rec.take_session().expect("sessão ativa");
        let path = session.finish().await.expect("finish deve concluir");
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

    #[tokio::test]
    async fn integration_records_mkv_with_ffmpeg() {
        if let Some(path) = record_roundtrip(RecordingFormat::Mkv).await {
            assert!(path.exists());
        }
    }
}

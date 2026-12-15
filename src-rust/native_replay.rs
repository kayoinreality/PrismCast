//! Replay Buffer nativo: mantém os últimos N segundos do programa já codificados, com áudio.
//!
//! Um FFmpeg dedicado recebe os mesmos quadros BGRA e o mesmo PCM que a gravação nativa (mesma
//! montagem de argumentos: carimbo de relógio de parede, `-fps_mode cfr`, reamostragem do áudio),
//! codifica em H.264 + AAC e entrega ao muxer `segment`: arquivos MPEG-TS de ~2 s numa pasta
//! temporária, reaproveitados em rodízio (`-segment_wrap`). O FFmpeg mantém uma lista CSV dos
//! segmentos fechados com início e fim de cada um.
//!
//! "Salvar replay" lê essa lista, copia os segmentos mais recentes que somam N segundos (o
//! rodízio tem folga, então eles não são sobrescritos durante a cópia) e os junta com o demuxer
//! `concat` sem re-codificar, no contêiner escolhido para gravações. O segmento que ainda está
//! sendo escrito fica de fora: o replay termina até ~2 s antes do clique.

use crate::child_pipes;
use crate::multistream::{resolve_ffmpeg_bin, start_native_audio_bridge, MultistreamInputMode};
use crate::native_recorder::{
    build_recorder_args, pcm_f32_to_le_bytes, recorded_audio_tracks, spawn_frame_writer,
    spawn_stderr_reader, NativeRecorderConfig, RecorderAudio,
};
use crate::protocol::RecordingFormat;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Duração alvo de cada segmento. O corte cai no quadro-chave forçado a cada múltiplo disto.
pub const REPLAY_SEGMENT_SECS: u64 = 2;
/// Segmentos além do necessário para N segundos: o atual (em escrita) e a folga do rodízio.
const SEGMENT_MARGIN: u64 = 4;
const LIST_FILE: &str = "segments.csv";
const SEGMENT_PREFIX: &str = "seg_";
/// Quadros de vídeo em espera antes de descartar (como na gravação).
const VIDEO_QUEUE_CAP: usize = 6;
/// Tempo máximo do FFmpeg que junta os segmentos ao salvar.
const SAVE_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Quantos arquivos de segmento o rodízio usa para guardar `seconds` segundos.
pub fn replay_segment_count(seconds: u32) -> u64 {
    u64::from(seconds.max(1)).div_ceil(REPLAY_SEGMENT_SECS) + SEGMENT_MARGIN
}

/// Contêiner do replay salvo: o das gravações, menos WebM (o replay é H.264 + AAC, que o WebM
/// não aceita), que vira MP4.
pub fn replay_output_format(format: RecordingFormat) -> RecordingFormat {
    match format {
        RecordingFormat::Webm => RecordingFormat::Mp4,
        other => other,
    }
}

/// Faixa de áudio do replay: a primeira que a gravação usaria.
pub fn replay_audio_track(cfg: &NativeRecorderConfig) -> u8 {
    recorded_audio_tracks(cfg.format, cfg.audio_tracks)
        .first()
        .copied()
        .unwrap_or(1)
}

/// Argumentos do FFmpeg do Replay Buffer: os da gravação nativa em H.264 + AAC, com o muxer
/// `segment` gravando MPEG-TS em rodízio em `work_dir` e a lista CSV dos segmentos fechados.
pub fn build_replay_args(
    cfg: &NativeRecorderConfig,
    audio_source: Option<&str>,
    work_dir: &Path,
    seconds: u32,
) -> Vec<String> {
    let mut args = build_recorder_args(
        // Matroska usa o encoder H.264 + AAC; o contêiner é trocado por MPEG-TS logo abaixo.
        RecordingFormat::Mkv,
        &cfg.encoder,
        &cfg.detected_encoder,
        cfg.width,
        cfg.height,
        &cfg.video,
        &[RecorderAudio {
            track: replay_audio_track(cfg),
            source: audio_source,
        }],
        &work_dir.join(format!("{SEGMENT_PREFIX}%05d.ts")),
        REPLAY_SEGMENT_SECS,
        &cfg.audio_output,
    );
    if let Some(i) = args.iter().position(|a| a == "-segment_format") {
        if let Some(value) = args.get_mut(i + 1) {
            *value = "mpegts".to_string();
        }
    }
    let output = args.pop().unwrap_or_default();
    let wrap = replay_segment_count(seconds).to_string();
    args.extend([
        "-segment_wrap".to_string(),
        wrap.clone(),
        "-segment_list".to_string(),
        work_dir.join(LIST_FILE).to_string_lossy().into_owned(),
        "-segment_list_type".to_string(),
        "csv".to_string(),
        "-segment_list_size".to_string(),
        wrap,
    ]);
    args.push(output);
    args
}

/// Um segmento fechado, como o FFmpeg o descreve na lista CSV.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentEntry {
    pub file: String,
    pub start: f64,
    pub end: f64,
}

impl SegmentEntry {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

/// Lê a lista CSV do muxer `segment` (`arquivo,início,fim` por linha).
pub fn parse_segment_list(text: &str) -> Vec<SegmentEntry> {
    text.lines()
        .filter_map(|line| {
            // O nome vem primeiro e não tem vírgula (é `seg_NNNNN.ts`); os dois números, por último.
            let mut parts = line.trim().rsplitn(3, ',');
            let end = parts.next()?.trim().parse::<f64>().ok()?;
            let start = parts.next()?.trim().parse::<f64>().ok()?;
            let file = parts.next()?.trim().trim_matches('"').to_string();
            (!file.is_empty() && end.is_finite() && start.is_finite()).then_some(SegmentEntry {
                file,
                start,
                end,
            })
        })
        .collect()
}

/// Escolhe, do fim para o começo, os segmentos que somam pelo menos `seconds` (ou todos, se
/// ainda não houver tanto), em ordem cronológica. Nunca passa de `max_segments`.
pub fn select_segments(
    entries: &[SegmentEntry],
    seconds: u32,
    max_segments: usize,
) -> Vec<SegmentEntry> {
    let target = f64::from(seconds);
    let mut picked: Vec<SegmentEntry> = Vec::new();
    let mut total = 0.0;
    for entry in entries.iter().rev() {
        if total >= target || picked.len() >= max_segments {
            break;
        }
        // Um nome repetido é um arquivo já reaproveitado pelo rodízio: o conteúdo é outro.
        if picked.iter().any(|p| p.file == entry.file) {
            break;
        }
        total += entry.duration();
        picked.push(entry.clone());
    }
    picked.reverse();
    picked
}

/// Argumentos do FFmpeg que juntam os segmentos (lista `ffconcat`) sem re-codificar.
pub fn concat_args(list: &Path, output: &Path, format: RecordingFormat) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(list.to_string_lossy().into_owned());
    args.extend(["-map", "0", "-c", "copy"].iter().map(|s| s.to_string()));
    if matches!(
        replay_output_format(format),
        RecordingFormat::Mp4 | RecordingFormat::Mov
    ) {
        args.extend(["-movflags", "+faststart"].iter().map(|s| s.to_string()));
    }
    args.push(output.to_string_lossy().into_owned());
    args
}

/// O necessário para salvar o replay sem segurar o lock do Replay Buffer.
#[derive(Debug, Clone)]
pub struct ReplaySavePlan {
    pub ffmpeg_bin: String,
    pub work_dir: PathBuf,
    pub seconds: u32,
}

/// Junta os segmentos mais recentes do replay em `output`. Erros em português, para a interface.
pub async fn save_replay(
    plan: &ReplaySavePlan,
    output: &Path,
    format: RecordingFormat,
) -> Result<PathBuf, String> {
    let list_path = plan.work_dir.join(LIST_FILE);
    let max_segments = (replay_segment_count(plan.seconds) - SEGMENT_MARGIN + 1) as usize;
    // A lista é reescrita a cada segmento: uma leitura no meio da escrita volta vazia.
    let mut entries = Vec::new();
    for _ in 0..5 {
        entries = parse_segment_list(&fs::read_to_string(&list_path).unwrap_or_default());
        if !entries.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let picked = select_segments(&entries, plan.seconds, max_segments);
    if picked.is_empty() {
        return Err(
            "O Replay Buffer ainda não tem vídeo para salvar; nenhum arquivo foi criado."
                .to_string(),
        );
    }

    // Cópia primeiro: o rodízio pode reaproveitar um arquivo enquanto o FFmpeg junta.
    let staging = plan.work_dir.join(format!("save-{}", unique_suffix()));
    fs::create_dir_all(&staging).map_err(|e| format!("Falha ao preparar o replay: {e}"))?;
    let result = async {
        let mut list = String::from("ffconcat version 1.0\n");
        for (i, entry) in picked.iter().enumerate() {
            let name = format!("part_{i:05}.ts");
            fs::copy(plan.work_dir.join(&entry.file), staging.join(&name))
                .map_err(|e| format!("Falha ao copiar o replay: {e}"))?;
            list.push_str(&format!("file '{name}'\n"));
        }
        let list_file = staging.join("list.ffconcat");
        fs::write(&list_file, list).map_err(|e| format!("Falha ao preparar o replay: {e}"))?;
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Falha ao criar pasta: {e}"))?;
        }

        let mut cmd = Command::new(&plan.ffmpeg_bin);
        cmd.args(concat_args(&list_file, output, format))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let out = tokio::time::timeout(SAVE_TIMEOUT, cmd.output())
            .await
            .map_err(|_| "o FFmpeg demorou demais para salvar o replay".to_string())?
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    "FFmpeg não encontrado".to_string()
                } else {
                    format!("Falha ao iniciar o FFmpeg: {e}")
                }
            })?;
        let size = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        if !out.status.success() || size == 0 {
            let _ = fs::remove_file(output);
            let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if detail.is_empty() {
                "o FFmpeg não conseguiu salvar o replay".to_string()
            } else {
                format!("o FFmpeg não conseguiu salvar o replay: {detail}")
            });
        }
        Ok(output.to_path_buf())
    }
    .await;
    let _ = fs::remove_dir_all(&staging);
    result
}

fn unique_suffix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// FFmpeg do replay em execução e os canais que o alimentam.
struct Session {
    key: String,
    seconds: u32,
    width: u32,
    height: u32,
    track: u8,
    work_dir: PathBuf,
    ffmpeg_bin: String,
    started: Instant,
    frame_tx: mpsc::Sender<Vec<u8>>,
    audio_tx: Option<mpsc::Sender<Vec<u8>>>,
    child: Child,
    tasks: Vec<JoinHandle<()>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    dropped_frames: AtomicU64,
}

impl Session {
    async fn shutdown(mut self) {
        // Os segmentos são descartados: não há o que finalizar, então o processo é encerrado.
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        for task in self.tasks.drain(..) {
            task.abort();
        }
        let dropped = self.dropped_frames.load(Ordering::Relaxed);
        if dropped > 0 {
            log::info!("[native_replay] quadros descartados: {dropped}");
        }
        remove_work_dir(&self.work_dir);
    }
}

fn remove_work_dir(dir: &Path) {
    // No Windows o arquivo pode seguir preso por alguns ms depois do fim do processo.
    for _ in 0..5 {
        if fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Replay Buffer nativo. Guarda no máximo um FFmpeg ativo.
#[derive(Default)]
pub struct NativeReplay {
    session: Option<Session>,
    /// Configuração da última tentativa que falhou e quando, para não insistir a cada instante.
    failed: Option<(String, Instant)>,
}

impl NativeReplay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    /// Chave da configuração em uso (ver [`Self::start`]); `None` parado.
    pub fn key(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.key.as_str())
    }

    /// `true` quando a configuração `key` falhou há menos de `backoff`.
    pub fn recently_failed(&self, key: &str, backoff: Duration) -> bool {
        self.failed
            .as_ref()
            .is_some_and(|(k, at)| k == key && at.elapsed() < backoff)
    }

    /// Dimensões esperadas dos quadros (`None` parado).
    pub fn frame_size(&self) -> Option<(u32, u32)> {
        self.session.as_ref().map(|s| (s.width, s.height))
    }

    /// Máscara (bit 0 = faixa 1) da faixa de áudio usada; 0 parado.
    pub fn audio_track_mask(&self) -> u8 {
        self.session
            .as_ref()
            .map_or(0, |s| 1u8 << (s.track.clamp(1, 8) - 1))
    }

    /// Segundos já guardados (até o tamanho do buffer).
    pub fn buffered_seconds(&self) -> f32 {
        self.session.as_ref().map_or(0.0, |s| {
            s.started.elapsed().as_secs_f32().min(s.seconds as f32)
        })
    }

    /// Inicia o FFmpeg do replay com `cfg` guardando `seconds` segundos. `key` identifica a
    /// configuração: com a mesma chave e já ativo, nada muda; com outra, o processo é trocado.
    pub async fn start(
        &mut self,
        cfg: NativeRecorderConfig,
        seconds: u32,
        key: String,
    ) -> Result<(), String> {
        if self.key() == Some(key.as_str()) {
            return Ok(());
        }
        self.stop().await;
        match spawn_session(cfg, seconds, key.clone()).await {
            Ok(session) => {
                self.failed = None;
                self.session = Some(session);
                Ok(())
            }
            Err(e) => {
                log::warn!("[native_replay] Replay Buffer não iniciou: {e}");
                self.failed = Some((key, Instant::now()));
                Err(e)
            }
        }
    }

    /// Para o FFmpeg e apaga os segmentos.
    pub async fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown().await;
        }
    }

    /// O que [`save_replay`] precisa: `None` com o replay parado. Se o FFmpeg do replay tiver
    /// encerrado, a sessão é descartada (a reconciliação inicia outra) e volta o erro.
    pub fn save_plan(&mut self) -> Option<Result<ReplaySavePlan, String>> {
        let s = self.session.as_mut()?;
        if let Ok(Some(status)) = s.child.try_wait() {
            let tail = s
                .stderr_tail
                .lock()
                .map(|t| t.iter().cloned().collect::<Vec<_>>().join(" | "))
                .unwrap_or_default();
            log::warn!("[native_replay] FFmpeg do replay encerrou ({status}): {tail}");
            if let Some(dead) = self.session.take() {
                dead.tasks.iter().for_each(JoinHandle::abort);
                remove_work_dir(&dead.work_dir);
            }
            return Some(Err(if tail.is_empty() {
                "O FFmpeg do Replay Buffer parou; ele será reiniciado.".to_string()
            } else {
                format!("O FFmpeg do Replay Buffer parou; ele será reiniciado. {tail}")
            }));
        }
        Some(Ok(ReplaySavePlan {
            ffmpeg_bin: s.ffmpeg_bin.clone(),
            work_dir: s.work_dir.clone(),
            seconds: s.seconds,
        }))
    }

    /// Enfileira um quadro BGRA do programa. Nunca bloqueia: descarta quando a fila enche ou o
    /// tamanho não bate com o canvas.
    pub fn push_frame(&self, bgra: &[u8]) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        let expected = (s.width as usize)
            .saturating_mul(s.height as usize)
            .saturating_mul(4);
        if bgra.len() != expected || s.frame_tx.try_send(bgra.to_vec()).is_err() {
            s.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Enfileira PCM f32 intercalado 48 kHz estéreo da faixa `track`.
    pub fn push_track_pcm(&self, track: u8, pcm_f32: &[f32]) {
        let Some(s) = self.session.as_ref() else {
            return;
        };
        if s.track != track || pcm_f32.is_empty() {
            return;
        }
        if let Some(tx) = s.audio_tx.as_ref() {
            let _ = tx.try_send(pcm_f32_to_le_bytes(pcm_f32));
        }
    }
}

impl Drop for NativeReplay {
    fn drop(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.child.start_kill();
            s.tasks.iter().for_each(JoinHandle::abort);
            let dir = s.work_dir.clone();
            drop(s);
            remove_work_dir(&dir);
        }
    }
}

async fn spawn_session(
    cfg: NativeRecorderConfig,
    seconds: u32,
    key: String,
) -> Result<Session, String> {
    if cfg.width == 0 || cfg.height == 0 {
        return Err("Canvas indisponível para o Replay Buffer".to_string());
    }
    if !cfg.width.is_multiple_of(2) || !cfg.height.is_multiple_of(2) {
        return Err(format!(
            "Dimensões ímpares do canvas não podem ser codificadas ({}x{})",
            cfg.width, cfg.height
        ));
    }
    let work_dir = std::env::temp_dir().join(format!("prismcast-replay-{}", unique_suffix()));
    fs::create_dir_all(&work_dir).map_err(|e| format!("Falha ao criar pasta do replay: {e}"))?;

    let bin = resolve_ffmpeg_bin(cfg.ffmpeg_path.as_deref());
    let (audio_addr, audio_tx, audio_task) =
        start_native_audio_bridge(MultistreamInputMode::NativeRaw).await;
    let args = build_replay_args(&cfg, audio_addr.as_deref(), &work_dir, seconds);

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .current_dir(&work_dir)
        .stdout(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let want = child_pipes::Pipes {
        stdin: true,
        stdout: false,
        stderr: true,
    };
    let fail = |message: String, audio_task: Option<JoinHandle<()>>| {
        if let Some(t) = audio_task {
            t.abort();
        }
        remove_work_dir(&work_dir);
        message
    };
    let (mut child, pipes) = match child_pipes::spawn(&mut cmd, want).await {
        Ok(c) => c,
        Err(e) => {
            let message = if e.kind() == std::io::ErrorKind::NotFound {
                "FFmpeg não encontrado".to_string()
            } else {
                format!("Falha ao iniciar o FFmpeg: {e}")
            };
            return Err(fail(message, audio_task));
        }
    };
    let (Some(stdin), Some(stderr)) = (pipes.stdin, pipes.stderr) else {
        let _ = child.start_kill();
        return Err(fail(
            "Falha ao abrir a entrada do FFmpeg".to_string(),
            audio_task,
        ));
    };

    let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(VIDEO_QUEUE_CAP);
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let mut tasks = vec![
        spawn_frame_writer(stdin, frame_rx),
        spawn_stderr_reader(stderr, tail.clone()),
    ];
    tasks.extend(audio_task);
    let track = replay_audio_track(&cfg);
    log::info!(
        "[native_replay] Replay Buffer ativo: {seconds} s, {}x{}, faixa {track}",
        cfg.width,
        cfg.height
    );
    Ok(Session {
        key,
        seconds,
        width: cfg.width,
        height: cfg.height,
        track,
        work_dir,
        ffmpeg_bin: bin,
        started: Instant::now(),
        frame_tx,
        audio_tx,
        child,
        tasks,
        stderr_tail: tail,
        dropped_frames: AtomicU64::new(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AudioOutputSettings, EncoderSettings, VideoSettings};

    fn cfg(format: RecordingFormat) -> NativeRecorderConfig {
        NativeRecorderConfig {
            output_dir: PathBuf::from("/tmp"),
            format,
            encoder: EncoderSettings::default(),
            detected_encoder: "h264_qsv".to_string(),
            ffmpeg_path: None,
            width: 1280,
            height: 720,
            video: VideoSettings::default(),
            filename_pattern: String::new(),
            split_secs: 0,
            split_bytes: 0,
            audio_tracks: 0b10,
            audio_output: AudioOutputSettings::default(),
        }
    }

    fn has_pair(args: &[String], key: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == key && w[1] == value)
    }

    #[test]
    fn replay_args_segment_mpegts_in_rotation_with_csv_list() {
        let dir = Path::new("/tmp/replay");
        let args = build_replay_args(
            &cfg(RecordingFormat::Webm),
            Some("tcp://127.0.0.1:9"),
            dir,
            30,
        );
        assert!(has_pair(&args, "-f", "segment"));
        assert!(has_pair(&args, "-segment_format", "mpegts"));
        assert!(has_pair(&args, "-segment_time", "2"));
        assert!(has_pair(&args, "-segment_wrap", "19"));
        assert!(has_pair(&args, "-segment_list_type", "csv"));
        assert!(has_pair(&args, "-segment_list_size", "19"));
        // Mesmo em WebM, o replay usa o H.264 detectado e AAC (o MPEG-TS não leva VP9/Opus aqui).
        assert!(has_pair(&args, "-c:v", "h264_qsv"));
        assert!(args.contains(&"aac".to_string()));
        assert!(has_pair(&args, "-fps_mode", "cfr"));
        assert!(args.contains(&"tcp://127.0.0.1:9".to_string()));
        assert!(args.last().is_some_and(|o| o.ends_with("seg_%05d.ts")));
    }

    #[test]
    fn segment_count_covers_window_plus_margin() {
        assert_eq!(replay_segment_count(30), 15 + SEGMENT_MARGIN);
        assert_eq!(replay_segment_count(11), 6 + SEGMENT_MARGIN);
    }

    #[test]
    fn audio_track_is_first_recorded_track() {
        assert_eq!(replay_audio_track(&cfg(RecordingFormat::Mp4)), 2);
    }

    #[test]
    fn webm_replay_is_saved_as_mp4() {
        assert_eq!(
            replay_output_format(RecordingFormat::Webm),
            RecordingFormat::Mp4
        );
        assert_eq!(
            replay_output_format(RecordingFormat::Mkv),
            RecordingFormat::Mkv
        );
    }

    #[test]
    fn parses_csv_list_and_picks_latest_segments() {
        let text = "seg_00003.ts,6.000000,8.000000\nseg_00004.ts,8.000000,10.000000\r\n\
                    seg_00005.ts,10.000000,12.033333\nlixo\n";
        let entries = parse_segment_list(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].file, "seg_00005.ts");
        let picked = select_segments(&entries, 3, 10);
        assert_eq!(
            picked.iter().map(|e| e.file.as_str()).collect::<Vec<_>>(),
            ["seg_00004.ts", "seg_00005.ts"]
        );
        // Ainda sem o bastante: leva tudo o que há.
        assert_eq!(select_segments(&entries, 60, 10).len(), 3);
        assert_eq!(select_segments(&entries, 60, 2).len(), 2);
    }

    #[test]
    fn selection_stops_at_reused_file_name() {
        let entries = parse_segment_list("seg_00001.ts,0,2\nseg_00000.ts,2,4\nseg_00001.ts,4,6\n");
        assert_eq!(select_segments(&entries, 10, 10).len(), 2);
    }

    #[test]
    fn concat_copies_streams_and_faststarts_mp4() {
        let args = concat_args(
            Path::new("l.ffconcat"),
            Path::new("o.mp4"),
            RecordingFormat::Webm,
        );
        assert!(has_pair(&args, "-f", "concat"));
        assert!(has_pair(&args, "-c", "copy"));
        assert!(has_pair(&args, "-movflags", "+faststart"));
        let mkv = concat_args(
            Path::new("l.ffconcat"),
            Path::new("o.mkv"),
            RecordingFormat::Mkv,
        );
        assert!(!mkv.iter().any(|a| a == "-movflags"));
    }
}

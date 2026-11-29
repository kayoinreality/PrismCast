//! Fontes de mídia: arquivo de vídeo/áudio (FFmpeg), slideshow de imagens e texto vindo de arquivo.
//!
//! - `MediaSource`: para cada arquivo da lista, um processo `ffmpeg` entrega o vídeo como BGRA bruto
//!   (stdout) e outro entrega o áudio como f32le 48 kHz estéreo. Os quadros entram no `CaptureManager`
//!   sob a chave `media:<id>`; o áudio vai para o canal de áudio vinculado à fonte.
//! - `ImageSlideshow`: sequência de imagens de uma pasta (ou lista explícita), com cross-fade de 300 ms
//!   feito na CPU e entregue sob a chave `slideshow:<id>`.
//! - `TextSource` com `extra["textFile"]`: relê o arquivo quando o mtime muda (poll a cada 500 ms).
//!
//! Opções lidas de `SourceSettings`: `restart_on_show` (campo existente), `extra["loop"]`,
//! `extra["playlist"]` (array de caminhos), `extra["closeWhenInactive"]`, `extra["slideDurationMs"]`,
//! `extra["random"]`, `extra["textFile"]`. Para o slideshow, a pasta vem de `path`.
//!
//! O compositor não precisa de mudanças além de `capture_key_for_item`: os quadros são quadros
//! BGRA comuns no `CaptureManager`.

use crate::audio_mixer::AudioMixerEngine;
use crate::capture::CaptureManager;
use crate::protocol::{SourceSettings, SourceType};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Resolução padrão dos quadros de mídia e slideshow quando a fonte não define `width`/`height`.
pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 720;

/// Taxa do áudio decodificado (igual à do mixer).
const AUDIO_RATE_HZ: u32 = 48_000;
/// Tamanho de leitura do PCM (10 ms estéreo f32 a 48 kHz).
const AUDIO_CHUNK_BYTES: usize = 3840;
/// Duração do cross-fade entre slides.
pub const SLIDE_FADE_MS: u64 = 300;
/// Tempo padrão por slide.
pub const SLIDE_DEFAULT_MS: u64 = 5000;
/// Intervalo mínimo entre verificações de mtime do arquivo de texto.
pub const TEXT_POLL_MS: u64 = 500;
/// Limite de leitura do arquivo de texto (evita carregar logs gigantes por engano).
const MAX_TEXT_FILE_BYTES: u64 = 256 * 1024;
/// Após quanto tempo sem aparecer na cena um player sem "fechar quando inativo" é descartado.
const ABSENT_PLAYBACK_TTL_MS: u64 = 60_000;
const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Chaves documentadas de `SourceSettings::extra`.
pub const EXTRA_LOOP: &str = "loop";
pub const EXTRA_PLAYLIST: &str = "playlist";
pub const EXTRA_CLOSE_WHEN_INACTIVE: &str = "closeWhenInactive";
pub const EXTRA_SLIDE_DURATION_MS: &str = "slideDurationMs";
pub const EXTRA_RANDOM: &str = "random";
pub const EXTRA_TEXT_FILE: &str = "textFile";

/// Chave do `CaptureManager` dos quadros de uma fonte de arquivo de mídia.
pub fn media_capture_key(item_id: &str) -> String {
    format!("media:{item_id}")
}

/// Chave do `CaptureManager` dos quadros de um slideshow.
pub fn slideshow_capture_key(item_id: &str) -> String {
    format!("slideshow:{item_id}")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn extra_bool(s: &SourceSettings, key: &str, default: bool) -> bool {
    s.extra
        .get(key)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(default)
}

fn extra_u64(s: &SourceSettings, key: &str, default: u64) -> u64 {
    s.extra
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(default)
}

fn extra_path_list(s: &SourceSettings, key: &str) -> Vec<PathBuf> {
    s.extra
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

fn settings_path(s: &SourceSettings) -> Option<PathBuf> {
    s.path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

fn frame_size(s: &SourceSettings) -> (u32, u32) {
    (
        s.width.unwrap_or(DEFAULT_WIDTH).clamp(16, 3840),
        s.height.unwrap_or(DEFAULT_HEIGHT).clamp(16, 2160),
    )
}

// ------------------------------------------------------------------ Argumentos do FFmpeg

/// Argumentos do processo de vídeo: BGRA bruto em `pipe:1`, escalado e centralizado no quadro.
pub fn build_video_args(path: &Path, loop_forever: bool, width: u32, height: u32) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-re"]
        .map(String::from)
        .to_vec();
    if loop_forever {
        args.extend(["-stream_loop", "-1"].map(String::from));
    }
    args.extend(["-i".to_string(), path.to_string_lossy().into_owned()]);
    args.extend(["-map".to_string(), "0:v:0".to_string()]);
    args.extend(["-f", "rawvideo", "-pix_fmt", "bgra"].map(String::from));
    args.extend([
        "-vf".to_string(),
        format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease,\
             pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black"
        ),
    ]);
    args.push("pipe:1".to_string());
    args
}

/// Argumentos do processo de áudio: f32le 48 kHz estéreo em `pipe:1`.
pub fn build_audio_args(path: &Path, loop_forever: bool) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-re"]
        .map(String::from)
        .to_vec();
    if loop_forever {
        args.extend(["-stream_loop", "-1"].map(String::from));
    }
    args.extend(["-i".to_string(), path.to_string_lossy().into_owned()]);
    args.extend(["-map", "0:a:0", "-vn", "-f", "f32le"].map(String::from));
    args.extend([
        "-ar".to_string(),
        AUDIO_RATE_HZ.to_string(),
        "-ac".to_string(),
        "2".to_string(),
    ]);
    args.push("pipe:1".to_string());
    args
}

fn ffmpeg_command(bin: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

// ------------------------------------------------------------------ Arquivo de mídia

/// Opções de uma fonte `MediaSource` lidas das configurações.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaOptions {
    /// Lista em ordem de reprodução (a playlist, ou o `path` único).
    pub files: Vec<PathBuf>,
    pub loop_media: bool,
    pub restart_on_show: bool,
    pub close_when_inactive: bool,
    pub width: u32,
    pub height: u32,
}

impl MediaOptions {
    /// `None` quando a fonte não tem nenhum arquivo configurado.
    pub fn from_settings(s: &SourceSettings) -> Option<Self> {
        let mut files = extra_path_list(s, EXTRA_PLAYLIST);
        if files.is_empty() {
            files.extend(settings_path(s));
        }
        if files.is_empty() {
            return None;
        }
        let (width, height) = frame_size(s);
        Some(Self {
            files,
            loop_media: extra_bool(s, EXTRA_LOOP, true),
            restart_on_show: s.restart_on_show.unwrap_or(false),
            close_when_inactive: extra_bool(s, EXTRA_CLOSE_WHEN_INACTIVE, false),
            width,
            height,
        })
    }
}

/// Cursor da playlist: entrega os arquivos em ordem e, com `loop_list`, recomeça ao chegar ao fim.
#[derive(Debug, Clone)]
pub struct PlaylistCursor {
    files: Vec<PathBuf>,
    next: usize,
    loop_list: bool,
}

impl PlaylistCursor {
    pub fn new(files: Vec<PathBuf>, loop_list: bool) -> Self {
        Self {
            files,
            next: 0,
            loop_list,
        }
    }

    pub fn next_file(&mut self) -> Option<PathBuf> {
        if self.files.is_empty() {
            return None;
        }
        if self.next >= self.files.len() {
            if !self.loop_list {
                return None;
            }
            self.next = 0;
        }
        let file = self.files[self.next].clone();
        self.next += 1;
        Some(file)
    }
}

/// Configuração de um player de arquivo (um por fonte `MediaSource`).
#[derive(Debug, Clone)]
pub struct PlaybackConfig {
    pub key: String,
    pub files: Vec<PathBuf>,
    pub loop_media: bool,
    pub width: u32,
    pub height: u32,
    pub ffmpeg: String,
}

/// Estado compartilhado entre o player e a thread de decodificação.
struct PlaybackShared {
    stop: AtomicBool,
    visible: AtomicBool,
    /// Incrementado por `restart()`: a decodificação recomeça do primeiro arquivo.
    restart_gen: AtomicU64,
}

enum Outcome {
    Finished,
    Restart,
    Stop,
}

/// Player de um arquivo de mídia. Ao ser descartado, a decodificação é encerrada.
pub struct MediaPlayback {
    shared: Arc<PlaybackShared>,
    signature: String,
    close_when_inactive: bool,
    last_seen_ms: u64,
}

impl MediaPlayback {
    pub fn start(
        cfg: PlaybackConfig,
        capture: Arc<Mutex<CaptureManager>>,
        audio: Option<(Arc<Mutex<AudioMixerEngine>>, String)>,
        visible: bool,
        close_when_inactive: bool,
        now_ms: u64,
    ) -> Self {
        let signature = format!(
            "{:?}|{}x{}|{}|{}",
            cfg.files,
            cfg.width,
            cfg.height,
            cfg.loop_media,
            audio.as_ref().map(|(_, id)| id.as_str()).unwrap_or("-")
        );
        let shared = Arc::new(PlaybackShared {
            stop: AtomicBool::new(false),
            visible: AtomicBool::new(visible),
            restart_gen: AtomicU64::new(0),
        });
        let sh = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("prismcast-media".to_string())
            .spawn(move || run_driver(cfg, sh, capture, audio));
        if let Err(e) = spawned {
            log::warn!("media_source: falha ao criar thread de mídia: {e}");
        }
        Self {
            shared,
            signature,
            close_when_inactive,
            last_seen_ms: now_ms,
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.shared.visible.store(visible, Ordering::SeqCst);
    }

    pub fn is_visible(&self) -> bool {
        self.shared.visible.load(Ordering::SeqCst)
    }

    /// Recomeça a reprodução do início da playlist.
    pub fn restart(&self) {
        self.shared.restart_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for MediaPlayback {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_driver(
    cfg: PlaybackConfig,
    sh: Arc<PlaybackShared>,
    capture: Arc<Mutex<CaptureManager>>,
    audio: Option<(Arc<Mutex<AudioMixerEngine>>, String)>,
) {
    let mut seen_gen = sh.restart_gen.load(Ordering::SeqCst);
    // Um único arquivo com loop repete via `-stream_loop -1`, sem reiniciar o processo.
    let single_loop = cfg.loop_media && cfg.files.len() == 1;

    'outer: loop {
        if sh.stop.load(Ordering::SeqCst) {
            break;
        }
        let mut cursor = PlaylistCursor::new(cfg.files.clone(), cfg.loop_media && !single_loop);
        while let Some(file) = cursor.next_file() {
            let outcome = play_file(
                &cfg,
                &sh,
                &capture,
                audio.as_ref(),
                &file,
                single_loop,
                &mut seen_gen,
            );
            match outcome {
                Outcome::Finished => {}
                Outcome::Restart => continue 'outer,
                Outcome::Stop => break 'outer,
            }
        }
        // Fim da playlist sem loop: mantém o último quadro até reiniciar ou parar.
        loop {
            if sh.stop.load(Ordering::SeqCst) {
                break 'outer;
            }
            let gen = sh.restart_gen.load(Ordering::SeqCst);
            if gen != seen_gen {
                seen_gen = gen;
                continue 'outer;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn play_file(
    cfg: &PlaybackConfig,
    sh: &Arc<PlaybackShared>,
    capture: &Arc<Mutex<CaptureManager>>,
    audio: Option<&(Arc<Mutex<AudioMixerEngine>>, String)>,
    file: &Path,
    loop_forever: bool,
    seen_gen: &mut u64,
) -> Outcome {
    let vargs = build_video_args(file, loop_forever, cfg.width, cfg.height);
    let mut vchild = match ffmpeg_command(&cfg.ffmpeg, &vargs)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            log::warn!(
                "media_source: falha ao iniciar ffmpeg para '{}': {e}",
                file.display()
            );
            return Outcome::Finished;
        }
    };
    let Some(mut vout) = vchild.stdout.take() else {
        kill_child(&mut vchild);
        return Outcome::Finished;
    };

    let file_stop = Arc::new(AtomicBool::new(false));
    let audio_handle = audio.and_then(|(mixer, channel_id)| {
        spawn_audio(
            &cfg.ffmpeg,
            file,
            loop_forever,
            mixer.clone(),
            channel_id.clone(),
            sh.clone(),
            file_stop.clone(),
        )
    });

    let frame_len = (cfg.width as usize) * (cfg.height as usize) * 4;
    let mut frames: u64 = 0;
    let mut outcome = loop {
        if sh.stop.load(Ordering::SeqCst) {
            break Outcome::Stop;
        }
        let gen = sh.restart_gen.load(Ordering::SeqCst);
        if gen != *seen_gen {
            *seen_gen = gen;
            break Outcome::Restart;
        }
        let mut frame = vec![0u8; frame_len];
        if vout.read_exact(&mut frame).is_err() {
            break Outcome::Finished;
        }
        frames += 1;
        // Fora da cena os quadros são lidos (para acompanhar o tempo real) mas não publicados.
        if sh.visible.load(Ordering::SeqCst) {
            if let Ok(mut cm) = capture.lock() {
                let _ = cm.push_full_frame(&cfg.key, cfg.width, cfg.height, frame, now_ms());
            }
        }
    };
    kill_child(&mut vchild);

    // Arquivo só de áudio (nenhum quadro de vídeo): o áudio dita a duração do arquivo.
    if matches!(outcome, Outcome::Finished) && frames == 0 {
        if let Some(handle) = audio_handle.as_ref() {
            loop {
                if handle.is_finished() || sh.stop.load(Ordering::SeqCst) {
                    break;
                }
                let gen = sh.restart_gen.load(Ordering::SeqCst);
                if gen != *seen_gen {
                    *seen_gen = gen;
                    outcome = Outcome::Restart;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    if sh.stop.load(Ordering::SeqCst) {
        outcome = Outcome::Stop;
    }
    file_stop.store(true, Ordering::SeqCst);
    outcome
}

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_audio(
    ffmpeg: &str,
    file: &Path,
    loop_forever: bool,
    mixer: Arc<Mutex<AudioMixerEngine>>,
    channel_id: String,
    sh: Arc<PlaybackShared>,
    file_stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let args = build_audio_args(file, loop_forever);
    let mut child = ffmpeg_command(ffmpeg, &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let Some(mut out) = child.stdout.take() else {
        kill_child(&mut child);
        return None;
    };
    std::thread::Builder::new()
        .name("prismcast-media-audio".to_string())
        .spawn(move || {
            let mut buf = vec![0u8; AUDIO_CHUNK_BYTES];
            loop {
                if file_stop.load(Ordering::SeqCst) {
                    break;
                }
                match out.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if sh.visible.load(Ordering::SeqCst) {
                            let mut m = mixer.lock().unwrap_or_else(|e| e.into_inner());
                            m.push_external_pcm_bytes(&channel_id, &buf[..n]);
                        }
                    }
                }
            }
            kill_child(&mut child);
        })
        .ok()
}

// ------------------------------------------------------------------ Slideshow

/// Plano de um slideshow: lista de imagens, tempo por slide e regras de ordem/loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideshowPlan {
    pub files: Vec<PathBuf>,
    pub duration_ms: u64,
    pub random: bool,
    pub loop_slides: bool,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
}

/// O que deve aparecer no instante: slide `index`, com `prev` sendo misturado até `blend` (1.0 = só `index`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideFrame {
    pub index: usize,
    pub prev: Option<usize>,
    pub blend: f32,
}

/// Ordem dos índices de um ciclo. Sem `random` é a ordem por nome; com `random` é uma permutação
/// determinística (mesmo `seed` e `cycle` dão a mesma ordem).
pub fn order_for_cycle(n: usize, cycle: u64, random: bool, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    if random {
        let mixed = seed ^ cycle.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rng = StdRng::seed_from_u64(mixed);
        order.shuffle(&mut rng);
    }
    order
}

impl SlideshowPlan {
    /// `None` quando não há imagens. Lê a pasta (`path`) ou a lista explícita (`extra["playlist"]`).
    pub fn from_settings(s: &SourceSettings, seed: u64) -> Option<Self> {
        let explicit = extra_path_list(s, EXTRA_PLAYLIST);
        let files = if !explicit.is_empty() {
            explicit
        } else {
            list_images_in_folder(&settings_path(s)?)
        };
        if files.is_empty() {
            return None;
        }
        let (width, height) = frame_size(s);
        Some(Self {
            files,
            duration_ms: extra_u64(s, EXTRA_SLIDE_DURATION_MS, SLIDE_DEFAULT_MS)
                .clamp(500, 600_000),
            random: extra_bool(s, EXTRA_RANDOM, false),
            loop_slides: extra_bool(s, EXTRA_LOOP, true),
            seed,
            width,
            height,
        })
    }

    /// Slide e transição no instante `elapsed_ms` desde o início do slideshow.
    pub fn frame_at(&self, elapsed_ms: u64) -> Option<SlideFrame> {
        let n = self.files.len();
        if n == 0 {
            return None;
        }
        let d = self.duration_ms.max(1);
        let slot_global = elapsed_ms / d;
        let pos = elapsed_ms % d;
        let n64 = n as u64;
        let (slot, hold) = if self.loop_slides {
            (slot_global, false)
        } else if slot_global >= n64 {
            (n64 - 1, true)
        } else {
            (slot_global, false)
        };
        let cycle = slot / n64;
        let within = (slot % n64) as usize;
        let index = order_for_cycle(n, cycle, self.random, self.seed)[within];
        let prev = if slot == 0 {
            None
        } else if within > 0 {
            Some(order_for_cycle(n, cycle, self.random, self.seed)[within - 1])
        } else {
            let last_of_prev = order_for_cycle(n, cycle - 1, self.random, self.seed)[n - 1];
            Some(last_of_prev)
        };
        let fade = SLIDE_FADE_MS.min(d / 2);
        let blend = if hold || prev.is_none() || fade == 0 || pos >= fade {
            1.0
        } else {
            pos as f32 / fade as f32
        };
        Some(SlideFrame {
            index,
            prev: if blend >= 1.0 { None } else { prev },
            blend,
        })
    }
}

/// Imagens de uma pasta (extensões conhecidas), ordenadas por nome sem diferenciar maiúsculas.
pub fn list_images_in_folder(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()))
        })
        .collect();
    files.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_lowercase()
    });
    files
}

/// Decodifica uma imagem e a encaixa (sem cortar, com barras pretas) num quadro BGRA `width x height`.
pub fn load_slide_bgra(path: &Path, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let img = image::open(path)
        .map_err(|e| format!("Falha ao abrir imagem '{}': {e}", path.display()))?;
    let fitted = img
        .resize(width, height, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 255]));
    let x = i64::from(width.saturating_sub(fitted.width()) / 2);
    let y = i64::from(height.saturating_sub(fitted.height()) / 2);
    image::imageops::overlay(&mut canvas, &fitted, x, y);
    let mut raw = canvas.into_raw();
    for px in raw.as_chunks_mut::<4>().0.iter_mut() {
        px.swap(0, 2); // RGBA -> BGRA
    }
    Ok(raw)
}

/// Mistura linear de dois quadros BGRA: `t = 0.0` é `from`, `t = 1.0` é `to`.
pub fn blend_bgra(from: &[u8], to: &[u8], t: f32) -> Vec<u8> {
    let k = (t.clamp(0.0, 1.0) * 255.0).round() as u32;
    let ik = 255 - k;
    from.iter()
        .zip(to.iter())
        .map(|(a, b)| ((u32::from(*a) * ik + u32::from(*b) * k + 127) / 255) as u8)
        .collect()
}

/// Cache pequeno de slides decodificados (o atual, o anterior e o próximo em preparação).
#[derive(Default)]
struct SlideCache {
    entries: Vec<(usize, Arc<Vec<u8>>)>,
}

impl SlideCache {
    fn get(&mut self, plan: &SlideshowPlan, index: usize) -> Option<Arc<Vec<u8>>> {
        if let Some((_, bgra)) = self.entries.iter().find(|(i, _)| *i == index) {
            return Some(bgra.clone());
        }
        let path = plan.files.get(index)?;
        match load_slide_bgra(path, plan.width, plan.height) {
            Ok(raw) => {
                let bgra = Arc::new(raw);
                self.entries.push((index, bgra.clone()));
                if self.entries.len() > 3 {
                    self.entries.remove(0);
                }
                Some(bgra)
            }
            Err(e) => {
                log::warn!("media_source: {e}");
                None
            }
        }
    }
}

struct SlideshowState {
    signature: String,
    plan: Option<Arc<SlideshowPlan>>,
    started_ms: Option<u64>,
    last_step: Option<(usize, Option<usize>, u8)>,
    cache: SlideCache,
}

/// Assinatura só com os campos que mudam o plano (sem depender da ordem do `HashMap` de `extra`).
fn slideshow_signature(s: &SourceSettings) -> String {
    format!(
        "{:?}|{:?}|{}|{}|{}|{:?}|{:?}",
        settings_path(s),
        extra_path_list(s, EXTRA_PLAYLIST),
        extra_u64(s, EXTRA_SLIDE_DURATION_MS, SLIDE_DEFAULT_MS),
        extra_bool(s, EXTRA_RANDOM, false),
        extra_bool(s, EXTRA_LOOP, true),
        s.width,
        s.height,
    )
}

// ------------------------------------------------------------------ Texto a partir de arquivo

/// Lê um arquivo de texto e o relê quando o mtime muda. O poll é limitado a cada [`TEXT_POLL_MS`].
pub struct TextFileWatcher {
    path: PathBuf,
    last_poll_ms: Option<u64>,
    mtime: Option<SystemTime>,
    text: Option<String>,
}

impl TextFileWatcher {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_poll_ms: None,
            mtime: None,
            text: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Texto atual. Só toca no disco quando o intervalo de poll venceu.
    pub fn poll(&mut self, now_ms: u64) -> Option<&str> {
        let due = self
            .last_poll_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= TEXT_POLL_MS);
        if due {
            self.last_poll_ms = Some(now_ms);
            self.reload_if_changed();
        }
        self.text.as_deref()
    }

    fn reload_if_changed(&mut self) {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            self.mtime = None;
            self.text = None;
            return;
        };
        let mtime = meta.modified().ok();
        if self.text.is_some() && mtime.is_some() && mtime == self.mtime {
            return;
        }
        let Ok(file) = std::fs::File::open(&self.path) else {
            self.text = None;
            return;
        };
        let mut buf = Vec::new();
        if file
            .take(MAX_TEXT_FILE_BYTES)
            .read_to_end(&mut buf)
            .is_err()
        {
            self.text = None;
            return;
        }
        self.mtime = mtime;
        self.text = Some(String::from_utf8_lossy(&buf).trim_end().to_string());
    }
}

// ------------------------------------------------------------------ Orquestração (pump nativo)

/// Item de cena visto pelo pump: `visible` já considera a visibilidade nas cenas ativas.
pub struct MediaTarget<'a> {
    pub id: &'a str,
    pub source_type: SourceType,
    pub settings: &'a SourceSettings,
    pub visible: bool,
}

/// Dono de todos os players, slideshows e leitores de texto. Vive na thread do pump nativo.
pub struct MediaRuntime {
    ffmpeg: String,
    playbacks: HashMap<String, MediaPlayback>,
    slideshows: HashMap<String, SlideshowState>,
    texts: HashMap<String, TextFileWatcher>,
}

impl MediaRuntime {
    pub fn new(ffmpeg: String) -> Self {
        Self {
            ffmpeg,
            playbacks: HashMap::new(),
            slideshows: HashMap::new(),
            texts: HashMap::new(),
        }
    }

    /// Atualiza todas as fontes de mídia a partir do estado atual das cenas ativas.
    /// Devolve as chaves de `CaptureManager` que devem sobreviver ao `prune` deste tick.
    pub fn tick(
        &mut self,
        targets: &[MediaTarget<'_>],
        capture: &Arc<Mutex<CaptureManager>>,
        mixer: &Arc<Mutex<AudioMixerEngine>>,
        now_ms: u64,
    ) -> Vec<String> {
        // Um mesmo item pode aparecer em mais de uma cena ativa (programa e prévia): vale se visível em alguma.
        let mut merged: HashMap<&str, &MediaTarget<'_>> = HashMap::new();
        let mut visible_any: HashMap<&str, bool> = HashMap::new();
        for t in targets {
            let v = visible_any.entry(t.id).or_insert(false);
            *v |= t.visible;
            merged.entry(t.id).or_insert(t);
        }

        let mut keep_keys = Vec::new();
        for (id, t) in &merged {
            let visible = visible_any[id];
            match t.source_type {
                SourceType::MediaSource => {
                    self.tick_media(id, t.settings, visible, capture, mixer, now_ms);
                    if visible {
                        keep_keys.push(media_capture_key(id));
                    }
                }
                SourceType::ImageSlideshow => {
                    if self.tick_slideshow(id, t.settings, visible, capture, now_ms) {
                        keep_keys.push(slideshow_capture_key(id));
                    }
                }
                SourceType::TextSource => self.tick_text(id, t.settings, now_ms),
                _ => {}
            }
        }

        // Itens ausentes das cenas ativas: contam como ocultos.
        self.playbacks.retain(|id, pb| {
            if merged.contains_key(id.as_str()) {
                return true;
            }
            pb.set_visible(false);
            !(pb.close_when_inactive
                || now_ms.saturating_sub(pb.last_seen_ms) > ABSENT_PLAYBACK_TTL_MS)
        });
        self.slideshows
            .retain(|id, _| merged.contains_key(id.as_str()));
        self.texts.retain(|id, _| merged.contains_key(id.as_str()));
        keep_keys
    }

    fn tick_media(
        &mut self,
        id: &str,
        settings: &SourceSettings,
        visible: bool,
        capture: &Arc<Mutex<CaptureManager>>,
        mixer: &Arc<Mutex<AudioMixerEngine>>,
        now_ms: u64,
    ) {
        let Some(opts) = MediaOptions::from_settings(settings) else {
            self.playbacks.remove(id);
            return;
        };
        let audio = settings
            .audio_channel_id
            .as_ref()
            .map(|cid| (mixer.clone(), cid.clone()));
        let cfg = PlaybackConfig {
            key: media_capture_key(id),
            files: opts.files.clone(),
            loop_media: opts.loop_media,
            width: opts.width,
            height: opts.height,
            ffmpeg: self.ffmpeg.clone(),
        };
        let signature = format!(
            "{:?}|{}x{}|{}|{}",
            cfg.files,
            cfg.width,
            cfg.height,
            cfg.loop_media,
            audio.as_ref().map(|(_, c)| c.as_str()).unwrap_or("-")
        );

        if let Some(pb) = self.playbacks.get_mut(id) {
            if pb.signature == signature {
                pb.last_seen_ms = now_ms;
                pb.close_when_inactive = opts.close_when_inactive;
                let was_visible = pb.is_visible();
                pb.set_visible(visible);
                if visible && !was_visible && opts.restart_on_show {
                    pb.restart();
                }
                if !visible && opts.close_when_inactive {
                    self.playbacks.remove(id);
                }
                return;
            }
            // Arquivo, tamanho ou canal de áudio mudaram: recria o player.
            self.playbacks.remove(id);
        }
        if visible {
            let pb = MediaPlayback::start(
                cfg,
                capture.clone(),
                audio,
                true,
                opts.close_when_inactive,
                now_ms,
            );
            self.playbacks.insert(id.to_string(), pb);
        }
    }

    /// Devolve `true` quando publicou (ou manteve) um quadro para o item neste tick.
    fn tick_slideshow(
        &mut self,
        id: &str,
        settings: &SourceSettings,
        visible: bool,
        capture: &Arc<Mutex<CaptureManager>>,
        now_ms: u64,
    ) -> bool {
        let key = slideshow_capture_key(id);
        let signature = slideshow_signature(settings);
        let seed = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let state = self
            .slideshows
            .entry(id.to_string())
            .or_insert_with(|| SlideshowState {
                signature: String::new(),
                plan: None,
                started_ms: None,
                last_step: None,
                cache: SlideCache::default(),
            });
        if state.signature != signature {
            state.signature = signature;
            state.plan = SlideshowPlan::from_settings(settings, seed).map(Arc::new);
            state.started_ms = None;
            state.last_step = None;
            state.cache = SlideCache::default();
        }
        if !visible {
            // Oculto: o relógio para e o próximo "mostrar" recomeça do primeiro slide.
            state.started_ms = None;
            state.last_step = None;
            return false;
        }
        let Some(plan) = state.plan.clone() else {
            return false;
        };
        let started = *state.started_ms.get_or_insert(now_ms);
        let Some(frame) = plan.frame_at(now_ms.saturating_sub(started)) else {
            return false;
        };
        let step = (frame.index, frame.prev, (frame.blend * 16.0).round() as u8);
        if state.last_step == Some(step) {
            return true;
        }
        state.last_step = Some(step);

        let Some(cur) = state.cache.get(&plan, frame.index) else {
            return false;
        };
        let out = match frame.prev {
            Some(p) if frame.blend < 1.0 => match state.cache.get(&plan, p) {
                Some(prev) => blend_bgra(&prev, &cur, frame.blend),
                None => cur.to_vec(),
            },
            _ => cur.to_vec(),
        };
        if let Ok(mut cm) = capture.lock() {
            let _ = cm.push_full_frame(&key, plan.width, plan.height, out, now_ms);
        }
        true
    }

    fn tick_text(&mut self, id: &str, settings: &SourceSettings, now_ms: u64) {
        let path = settings
            .extra
            .get(EXTRA_TEXT_FILE)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let Some(path) = path else {
            self.texts.remove(id);
            return;
        };
        let watcher = self
            .texts
            .entry(id.to_string())
            .or_insert_with(|| TextFileWatcher::new(PathBuf::from(path)));
        if watcher.path() != Path::new(path) {
            *watcher = TextFileWatcher::new(PathBuf::from(path));
        }
        let _ = watcher.poll(now_ms);
    }

    /// Texto lido de `extra["textFile"]` da fonte de texto, quando houver.
    pub fn text_for_item(&self, item_id: &str) -> Option<&str> {
        self.texts.get(item_id).and_then(|w| w.text.as_deref())
    }

    /// Número de players de arquivo ativos (para diagnóstico e testes).
    pub fn active_playbacks(&self) -> usize {
        self.playbacks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SourceSettings;
    use serde_json::json;

    fn settings_with(path: Option<&str>, extra: serde_json::Value) -> SourceSettings {
        let mut s = SourceSettings {
            path: path.map(str::to_string),
            ..Default::default()
        };
        if let serde_json::Value::Object(map) = extra {
            s.extra = map.into_iter().collect();
        }
        s
    }

    fn temp_dir_unique(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-media-test-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ffmpeg_bin() -> Option<String> {
        let bin = crate::multistream::resolve_ffmpeg_bin(None);
        let ok = Command::new(&bin)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        ok.then_some(bin)
    }

    #[test]
    fn video_args_decode_bgra_scaled_to_frame_size() {
        let args = build_video_args(Path::new("/m/clip.mp4"), false, 1280, 720);
        assert!(!args.iter().any(|a| a == "-stream_loop"));
        let pos = args.iter().position(|a| a == "-pix_fmt").unwrap();
        assert_eq!(args[pos + 1], "bgra");
        assert_eq!(args.last().unwrap(), "pipe:1");
        let vf = &args[args.iter().position(|a| a == "-vf").unwrap() + 1];
        assert!(vf.starts_with("scale=1280:720"));
        assert!(args.iter().any(|a| a == "/m/clip.mp4"));
    }

    #[test]
    fn video_args_loop_forever_adds_stream_loop_before_input() {
        let args = build_video_args(Path::new("a.mp4"), true, 640, 360);
        let loop_pos = args.iter().position(|a| a == "-stream_loop").unwrap();
        let input_pos = args.iter().position(|a| a == "-i").unwrap();
        assert!(loop_pos < input_pos);
        assert_eq!(args[loop_pos + 1], "-1");
    }

    #[test]
    fn audio_args_emit_f32le_48k_stereo() {
        let args = build_audio_args(Path::new("a.mp4"), false);
        let f = args.iter().position(|a| a == "-f").unwrap();
        assert_eq!(args[f + 1], "f32le");
        let ar = args.iter().position(|a| a == "-ar").unwrap();
        assert_eq!(args[ar + 1], "48000");
        let ac = args.iter().position(|a| a == "-ac").unwrap();
        assert_eq!(args[ac + 1], "2");
        assert!(args.iter().any(|a| a == "-vn"));
    }

    #[test]
    fn media_options_prefer_playlist_then_path() {
        let s = settings_with(
            Some("/m/fallback.mp4"),
            json!({ "playlist": ["/m/a.mp4", "/m/b.mp4"], "closeWhenInactive": true }),
        );
        let opts = MediaOptions::from_settings(&s).unwrap();
        assert_eq!(
            opts.files,
            vec![PathBuf::from("/m/a.mp4"), PathBuf::from("/m/b.mp4")]
        );
        assert!(opts.loop_media);
        assert!(opts.close_when_inactive);
        assert_eq!((opts.width, opts.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));

        let single = settings_with(Some("/m/only.mp4"), json!({}));
        assert_eq!(
            MediaOptions::from_settings(&single).unwrap().files,
            vec![PathBuf::from("/m/only.mp4")]
        );
        assert!(MediaOptions::from_settings(&settings_with(None, json!({}))).is_none());
    }

    #[test]
    fn playlist_cursor_stops_or_loops() {
        let files = vec![PathBuf::from("a"), PathBuf::from("b")];
        let mut once = PlaylistCursor::new(files.clone(), false);
        assert_eq!(once.next_file(), Some(PathBuf::from("a")));
        assert_eq!(once.next_file(), Some(PathBuf::from("b")));
        assert_eq!(once.next_file(), None);

        let mut looping = PlaylistCursor::new(files, true);
        let seq: Vec<PathBuf> = (0..5).filter_map(|_| looping.next_file()).collect();
        assert_eq!(
            seq,
            vec![
                PathBuf::from("a"),
                PathBuf::from("b"),
                PathBuf::from("a"),
                PathBuf::from("b"),
                PathBuf::from("a"),
            ]
        );
        assert_eq!(PlaylistCursor::new(Vec::new(), true).next_file(), None);
    }

    #[test]
    fn capture_keys_are_per_item() {
        assert_eq!(media_capture_key("item-1"), "media:item-1");
        assert_eq!(slideshow_capture_key("item-1"), "slideshow:item-1");
    }

    fn plan(n: usize, duration_ms: u64, loop_slides: bool, random: bool) -> SlideshowPlan {
        SlideshowPlan {
            files: (0..n).map(|i| PathBuf::from(format!("s{i}.png"))).collect(),
            duration_ms,
            random,
            loop_slides,
            seed: 7,
            width: 16,
            height: 16,
        }
    }

    #[test]
    fn slideshow_orders_by_name_and_cycles() {
        let dir = temp_dir_unique("order");
        for name in ["b.png", "A.jpg", "c.txt", "a.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let files = list_images_in_folder(&dir);
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["A.jpg", "a.png", "b.png"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slideshow_timing_and_crossfade() {
        let p = plan(3, 1000, true, false);
        let f0 = p.frame_at(0).unwrap();
        assert_eq!((f0.index, f0.prev, f0.blend), (0, None, 1.0));

        let f1 = p.frame_at(1000).unwrap();
        assert_eq!(f1.index, 1);
        assert_eq!(f1.prev, Some(0));
        assert!(f1.blend.abs() < 1e-6);

        let mid = p.frame_at(1150).unwrap();
        assert_eq!(mid.index, 1);
        assert!((mid.blend - 0.5).abs() < 1e-6);

        let after_fade = p.frame_at(1300).unwrap();
        assert_eq!(
            (after_fade.index, after_fade.prev, after_fade.blend),
            (1, None, 1.0)
        );

        // Volta ao primeiro slide no ciclo seguinte, com transição a partir do último.
        let wrap = p.frame_at(3000).unwrap();
        assert_eq!(wrap.index, 0);
        assert_eq!(wrap.prev, Some(2));
    }

    #[test]
    fn slideshow_without_loop_holds_last_slide() {
        let p = plan(2, 500, false, false);
        let f = p.frame_at(10_000).unwrap();
        assert_eq!((f.index, f.prev, f.blend), (1, None, 1.0));
        assert!(plan(0, 500, true, false).frame_at(0).is_none());
    }

    #[test]
    fn slideshow_random_is_deterministic_permutation() {
        let a = order_for_cycle(6, 2, true, 99);
        let b = order_for_cycle(6, 2, true, 99);
        assert_eq!(a, b);
        let mut sorted = a.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(order_for_cycle(4, 0, false, 99), vec![0, 1, 2, 3]);
    }

    #[test]
    fn blend_bgra_interpolates() {
        let from = [0u8, 0, 0, 255];
        let to = [255u8, 255, 255, 255];
        assert_eq!(blend_bgra(&from, &to, 0.0), from.to_vec());
        assert_eq!(blend_bgra(&from, &to, 1.0), to.to_vec());
        let mid = blend_bgra(&from, &to, 0.5);
        assert!((i32::from(mid[0]) - 128).abs() <= 1);
    }

    #[test]
    fn load_slide_fits_image_into_frame() {
        let dir = temp_dir_unique("slide");
        let path = dir.join("wide.png");
        image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        let bgra = load_slide_bgra(&path, 32, 32).unwrap();
        assert_eq!(bgra.len(), 32 * 32 * 4);
        // Canto superior esquerdo fica na barra preta de letterbox.
        assert_eq!(&bgra[0..3], &[0, 0, 0]);
        // Centro é a cor da imagem em BGRA (30, 20, 10).
        let center = (16 * 32 + 16) * 4;
        assert_eq!(&bgra[center..center + 3], &[30, 20, 10]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_file_watcher_reloads_on_change_and_throttles() {
        let dir = temp_dir_unique("text");
        let path = dir.join("now-playing.txt");
        std::fs::write(&path, "Faixa 1\n").unwrap();
        let mut w = TextFileWatcher::new(path.clone());
        assert_eq!(w.poll(0), Some("Faixa 1"));

        std::fs::write(&path, "Faixa 2\n").unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        // Dentro do intervalo de poll: ainda mostra o texto antigo.
        assert_eq!(w.poll(100), Some("Faixa 1"));
        assert_eq!(w.poll(600), Some("Faixa 2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_source_reads_text_file_setting() {
        let dir = temp_dir_unique("text-setting");
        let path = dir.join("np.txt");
        std::fs::write(&path, "Agora tocando").unwrap();
        let mut rt = MediaRuntime::new("ffmpeg".to_string());
        let s = settings_with(None, json!({ "textFile": path.to_string_lossy() }));
        rt.tick_text("t1", &s, 0);
        assert_eq!(rt.text_for_item("t1"), Some("Agora tocando"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Integração com o FFmpeg real: decodifica um clipe de 1 s gerado e recebe quadros do tamanho certo.
    #[test]
    fn integration_media_decodes_frames_with_ffmpeg() {
        let Some(bin) = ffmpeg_bin() else {
            eprintln!("ffmpeg indisponível: teste de integração ignorado");
            return;
        };
        let dir = temp_dir_unique("integration");
        let clip = dir.join("clip.mp4");
        let status = Command::new(&bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=320x240:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&clip)
            .status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            eprintln!("não foi possível gerar o clipe de teste: teste ignorado");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let capture = Arc::new(Mutex::new(CaptureManager::new(30)));
        let key = media_capture_key("integration");
        let cfg = PlaybackConfig {
            key: key.clone(),
            files: vec![clip],
            loop_media: false,
            width: 320,
            height: 240,
            ffmpeg: bin,
        };
        let pb = MediaPlayback::start(cfg, capture.clone(), None, true, false, now_ms());

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seq = 0;
        while std::time::Instant::now() < deadline {
            if let Ok(cm) = capture.lock() {
                if let Some(fb) = cm.get_frame(&key) {
                    assert_eq!((fb.width, fb.height), (320, 240));
                    assert_eq!(fb.bgra.len(), 320 * 240 * 4);
                    seq = fb.seq;
                    if seq >= 20 {
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        pb.stop();
        assert!(seq >= 20, "esperava >= 20 quadros, recebi {seq}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! NDI® (Network Device Interface): saída do programa/prévia e fonte de rede (`NdiSource`).
//!
//! O PrismCast **não incorpora** o SDK do NDI (proprietário). O NDI Runtime é carregado em tempo
//! de execução com `libloading`, a partir de:
//! 1. `AppSettings.ndi.runtime_path`, quando definido;
//! 2. no Windows, `NDI_RUNTIME_DIR_V6` / `NDI_RUNTIME_DIR_V5` + `Processing.NDI.Lib.x64.dll`;
//! 3. no macOS, `/usr/local/lib/libndi.dylib` e `/Library/NDI SDK for Apple/lib/macOS/libndi.dylib`;
//! 4. no Linux, `libndi.so.6` / `libndi.so.5` pelo carregador e em `/usr/lib` / `/usr/local/lib`.
//!
//! Sem o runtime tudo degrada com elegância: [`runtime_status`] explica a instalação e nada
//! mais quebra. Todo o FFI fica no submódulo [`ffi`]; o restante do módulo é código seguro.
//!
//! Componentes:
//! - [`NdiOutputs`]: saídas do programa e da prévia em threads dedicadas, com fila limitada
//!   (descarta o quadro mais antigo e conta os descartes).
//! - [`NdiSourceManager`]: um receptor por item `NdiSource`, que publica quadros BGRA no
//!   `CaptureManager` e áudio no mixer.
//! - Descoberta de fontes ([`find_sources_blocking`]) para a interface e o motor.

use crate::audio_mixer::AudioMixerEngine;
use crate::audio_runtime::AudioRuntime;
use crate::capture::CaptureManager;
use crate::protocol::NdiSettings;
use bytes::Bytes;
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Página de download do NDI Runtime (botão "instalar" na interface).
pub const INSTALL_URL: &str = "https://ndi.video/tools/";
/// Mensagem exibida quando o runtime não está instalado.
pub const RUNTIME_NOT_FOUND: &str = "NDI Runtime não encontrado — instale em ndi.video/tools";
/// Taxa de amostragem do Program Bus (áudio NDI de outra taxa é ignorado).
pub const MIX_SAMPLE_RATE: u32 = 48_000;
/// Capacidade padrão da fila de cada saída (quadros e blocos de áudio).
pub const OUTPUT_QUEUE_CAPACITY: usize = 32;
/// Quantos quanta de 10 ms (480 quadros estéreo) são agrupados num bloco de áudio NDI (~100 ms).
const AUDIO_QUANTA_PER_BLOCK: usize = 10;
/// Quadros de áudio por quantum do Program Bus (480 quadros estéreo = 960 amostras f32).
const QUANTUM_INTERLEAVED: usize = 960;

/// Chave do `CaptureManager` dos quadros de um item `NdiSource`.
pub fn ndi_capture_key(item_id: &str) -> String {
    format!("ndi:{item_id}")
}

/// Estado do runtime, para a interface e o comando `ndi.status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeStatus {
    pub found: bool,
    pub version: Option<String>,
    pub path: Option<String>,
    pub error: Option<String>,
}

/// Caminhos candidatos para carregar o runtime, na ordem de preferência.
pub fn candidate_paths(custom: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(p) = custom.map(str::trim).filter(|p| !p.is_empty()) {
        out.push(PathBuf::from(p));
    }
    #[cfg(target_os = "windows")]
    {
        const DLL: &str = "Processing.NDI.Lib.x64.dll";
        for var in ["NDI_RUNTIME_DIR_V6", "NDI_RUNTIME_DIR_V5"] {
            if let Some(dir) = std::env::var_os(var).filter(|d| !d.is_empty()) {
                out.push(PathBuf::from(dir).join(DLL));
            }
        }
        out.push(PathBuf::from(DLL));
    }
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from("/usr/local/lib/libndi.dylib"));
        out.push(PathBuf::from(
            "/Library/NDI SDK for Apple/lib/macOS/libndi.dylib",
        ));
        out.push(PathBuf::from("libndi.dylib"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for name in ["libndi.so.6", "libndi.so.5"] {
            out.push(PathBuf::from(name));
            out.push(PathBuf::from("/usr/lib").join(name));
            out.push(PathBuf::from("/usr/local/lib").join(name));
        }
    }
    out
}

/// Runtime NDI carregado e inicializado (uma vez por caminho).
pub struct Runtime {
    api: Arc<ffi::Api>,
    pub version: String,
    pub path: PathBuf,
}

fn load_runtime(custom: Option<&str>) -> Result<Runtime, String> {
    let mut errors: Vec<String> = Vec::new();
    for path in candidate_paths(custom) {
        match ffi::Api::load(&path) {
            Ok((api, version)) => {
                return Ok(Runtime {
                    api: Arc::new(api),
                    version,
                    path,
                })
            }
            Err(e) => errors.push(format!("{}: {e}", path.display())),
        }
    }
    log::debug!("ndi: runtime não encontrado ({})", errors.join("; "));
    Err(RUNTIME_NOT_FOUND.to_string())
}

type CacheEntry = (Option<String>, Arc<Runtime>);
static RUNTIME_CACHE: Mutex<Option<CacheEntry>> = Mutex::new(None);

/// Runtime para o caminho personalizado dado (ou os locais padrão). Só sucessos são guardados em
/// cache: uma instalação feita depois é encontrada na próxima tentativa, sem reiniciar o app.
pub fn runtime(custom: Option<&str>) -> Result<Arc<Runtime>, String> {
    let key = custom
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    {
        let guard = RUNTIME_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, rt)) = guard.as_ref() {
            if *k == key {
                return Ok(rt.clone());
            }
        }
    }
    let rt = Arc::new(load_runtime(key.as_deref())?);
    *RUNTIME_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, rt.clone()));
    Ok(rt)
}

/// Estado do runtime sem lançar erro (para a interface e o motor).
pub fn runtime_status(custom: Option<&str>) -> RuntimeStatus {
    match runtime(custom) {
        Ok(rt) => RuntimeStatus {
            found: true,
            version: Some(rt.version.clone()),
            path: Some(rt.path.display().to_string()),
            error: None,
        },
        Err(e) => RuntimeStatus {
            found: false,
            version: None,
            path: None,
            error: Some(e),
        },
    }
}

/// Procura fontes NDI na rede por `wait_ms` milissegundos. Bloqueante: chamar com
/// `spawn_blocking` a partir do runtime assíncrono.
pub fn find_sources_blocking(custom: Option<&str>, wait_ms: u32) -> Result<Vec<String>, String> {
    let rt = runtime(custom)?;
    let finder = ffi::Finder::create(&rt.api)?;
    Ok(finder.wait_and_list(wait_ms))
}

/// Nome de saída seguro: sem caracteres de controle, aparado e com no máximo 64 caracteres.
/// Vazio após a limpeza vira `fallback`.
pub fn sanitize_ndi_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

/// Converte áudio interleaved (`L R L R …`) para planar (`LLLL… RRRR…`), o layout FLTP do NDI.
/// Canais além do segundo são preenchidos com silêncio; entrada incompleta é truncada.
pub fn planar_from_interleaved(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let samples = interleaved.len() / channels;
    let mut planar = vec![0.0f32; samples * channels];
    for ch in 0..channels {
        for s in 0..samples {
            planar[ch * samples + s] = interleaved[s * channels + ch];
        }
    }
    planar
}

/// Converte áudio planar (`LLLL… RRRR…`) para interleaved estéreo (`L R L R …`).
/// Mono é duplicado para os dois lados; canais extras são descartados.
pub fn stereo_from_planar(planar: &[f32], channels: usize, samples: usize) -> Vec<f32> {
    if channels == 0 || samples == 0 || planar.len() < channels * samples {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(samples * 2);
    for s in 0..samples {
        let left = planar[s];
        let right = if channels >= 2 {
            planar[samples + s]
        } else {
            left
        };
        out.push(left);
        out.push(right);
    }
    out
}

/// Fila limitada: ao encher, descarta o item mais antigo e conta o descarte.
pub struct DropQueue<T> {
    inner: Mutex<VecDeque<T>>,
    ready: Condvar,
    capacity: usize,
    dropped: AtomicU64,
    closed: AtomicBool,
}

impl<T> DropQueue<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            capacity: capacity.max(1),
            dropped: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        }
    }

    /// Enfileira sem bloquear. Devolve `false` quando descartou um item antigo.
    pub fn push(&self, item: T) -> bool {
        let mut q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = true;
        if q.len() >= self.capacity {
            q.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
            kept = false;
        }
        q.push_back(item);
        drop(q);
        self.ready.notify_one();
        kept
    }

    /// Espera o próximo item. Devolve `None` quando a fila foi fechada e esvaziou.
    pub fn pop_blocking(&self) -> Option<T> {
        let mut q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = q.pop_front() {
                return Some(item);
            }
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.ready.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

enum OutMsg {
    Video {
        width: u32,
        height: u32,
        fps_n: i32,
        fps_d: i32,
        bgra: Bytes,
    },
    Audio {
        samples: usize,
        planar: Vec<f32>,
    },
}

/// Uma saída NDI ativa: thread de envio, fila limitada e (opcional) thread de áudio do programa.
pub struct NdiOutput {
    name: String,
    queue: Arc<DropQueue<OutMsg>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    sent: Arc<AtomicU64>,
}

impl NdiOutput {
    /// Cria o remetente NDI (falha se o runtime recusar) e inicia as threads.
    /// `pcm` ativa a saída de áudio: blocos de ~100 ms do Program Bus.
    pub fn start(
        rt: &Arc<Runtime>,
        name: &str,
        video_label: &str,
        pcm: Option<broadcast::Receiver<Arc<Vec<f32>>>>,
    ) -> Result<Self, String> {
        let name = sanitize_ndi_name(name, "PrismCast");
        let cname = CString::new(name.clone()).map_err(|e| e.to_string())?;
        let mut sender = ffi::Sender::create(&rt.api, &cname)?;
        let queue: Arc<DropQueue<OutMsg>> = Arc::new(DropQueue::new(OUTPUT_QUEUE_CAPACITY));
        let stop = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicU64::new(0));

        let mut threads = Vec::new();
        let q_send = queue.clone();
        let sent_send = sent.clone();
        threads.push(
            std::thread::Builder::new()
                .name(format!("prismcast-ndi-{video_label}"))
                .spawn(move || {
                    while let Some(msg) = q_send.pop_blocking() {
                        match msg {
                            OutMsg::Video {
                                width,
                                height,
                                fps_n,
                                fps_d,
                                bgra,
                            } => {
                                sender.send_video_bgra(width, height, fps_n, fps_d, &bgra);
                            }
                            OutMsg::Audio { samples, planar } => {
                                sender.send_audio_planar_f32(
                                    MIX_SAMPLE_RATE as i32,
                                    2,
                                    samples,
                                    &planar,
                                );
                            }
                        }
                        sent_send.fetch_add(1, Ordering::Relaxed);
                    }
                    // `sender` é destruído aqui, após o último envio.
                    drop(sender);
                })
                .map_err(|e| e.to_string())?,
        );

        if let Some(mut rx) = pcm {
            let q_audio = queue.clone();
            let stop_audio = stop.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("prismcast-ndi-audio".to_string())
                    .spawn(move || {
                        let mut acc: Vec<f32> = Vec::with_capacity(QUANTUM_INTERLEAVED * 10);
                        let mut quanta = 0usize;
                        loop {
                            if stop_audio.load(Ordering::SeqCst) || q_audio.is_closed() {
                                break;
                            }
                            match rx.try_recv() {
                                Ok(quantum) => {
                                    acc.extend_from_slice(
                                        &quantum[..quantum.len().min(QUANTUM_INTERLEAVED)],
                                    );
                                    quanta += 1;
                                    if quanta >= AUDIO_QUANTA_PER_BLOCK {
                                        let samples = acc.len() / 2;
                                        q_audio.push(OutMsg::Audio {
                                            samples,
                                            planar: planar_from_interleaved(&acc, 2),
                                        });
                                        acc.clear();
                                        quanta = 0;
                                    }
                                }
                                Err(broadcast::error::TryRecvError::Empty) => {
                                    std::thread::sleep(Duration::from_millis(3));
                                }
                                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                                    acc.clear();
                                    quanta = 0;
                                }
                                Err(broadcast::error::TryRecvError::Closed) => break,
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?,
            );
        }

        Ok(Self {
            name,
            queue,
            stop,
            threads,
            sent,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Enfileira um quadro BGRA do canvas (não bloqueia o pump).
    pub fn push_video(&self, width: u32, height: u32, fps: f64, bgra: Bytes) {
        if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
            return;
        }
        let fps_n = (fps * 1000.0).round().max(1.0) as i32;
        self.queue.push(OutMsg::Video {
            width,
            height,
            fps_n,
            fps_d: 1000,
            bgra,
        });
    }

    pub fn dropped(&self) -> u64 {
        self.queue.dropped()
    }

    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }
}

impl Drop for NdiOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.queue.close();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Estado das saídas NDI para o motor e a interface.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputsStatus {
    pub program_running: bool,
    pub program_name: Option<String>,
    pub program_dropped: u64,
    pub program_sent: u64,
    pub preview_running: bool,
    pub preview_name: Option<String>,
    pub preview_dropped: u64,
    pub preview_sent: u64,
    pub last_error: Option<String>,
}

/// Saídas NDI do programa e da prévia, aplicadas a partir de `AppSettings.ndi`.
#[derive(Default)]
pub struct NdiOutputs {
    applied: Option<NdiSettings>,
    program: Option<NdiOutput>,
    preview: Option<NdiOutput>,
    last_error: Option<String>,
}

impl NdiOutputs {
    pub fn new() -> Self {
        Self::default()
    }

    /// `(programa ativo, prévia ativa)`: usado pelo pump para decidir se copia os quadros.
    pub fn flags(&self) -> (bool, bool) {
        (self.program.is_some(), self.preview.is_some())
    }

    /// Liga, desliga ou reinicia as saídas para bater com `cfg`. Mudança de nome, de caminho
    /// do runtime ou de ativação reinicia só a saída afetada.
    pub fn apply(&mut self, cfg: &NdiSettings, audio: &AudioRuntime) {
        let prev = self.applied.clone();
        let runtime_changed = prev.as_ref().map(|p| &p.runtime_path) != Some(&cfg.runtime_path);
        let program_changed = runtime_changed
            || prev
                .as_ref()
                .map(|p| (p.program_output_enabled, &p.program_output_name))
                != Some((cfg.program_output_enabled, &cfg.program_output_name));
        let preview_changed = runtime_changed
            || prev
                .as_ref()
                .map(|p| (p.preview_output_enabled, &p.preview_output_name))
                != Some((cfg.preview_output_enabled, &cfg.preview_output_name));
        self.applied = Some(cfg.clone());

        if program_changed {
            self.program = None;
        }
        if preview_changed {
            self.preview = None;
        }

        if cfg.program_output_enabled && self.program.is_none() {
            // Só tenta quando ainda não há saída; falha fica registrada, sem repetir a cada ajuste.
            if program_changed {
                match start_output(cfg, &cfg.program_output_name, "programa", true, audio) {
                    Ok(out) => self.program = Some(out),
                    Err(e) => self.last_error = Some(e),
                }
            }
        }
        if cfg.preview_output_enabled && self.preview.is_none() && preview_changed {
            match start_output(cfg, &cfg.preview_output_name, "previa", false, audio) {
                Ok(out) => self.preview = Some(out),
                Err(e) => self.last_error = Some(e),
            }
        }
        if !cfg.program_output_enabled && !cfg.preview_output_enabled {
            self.last_error = None;
        }
    }

    /// Envia o quadro do programa (se a saída estiver ativa).
    pub fn push_program(&self, width: u32, height: u32, fps: f64, bgra: Bytes) {
        if let Some(out) = &self.program {
            out.push_video(width, height, fps, bgra);
        }
    }

    /// Envia o quadro da prévia do estúdio (se a saída estiver ativa).
    pub fn push_preview(&self, width: u32, height: u32, fps: f64, bgra: Bytes) {
        if let Some(out) = &self.preview {
            out.push_video(width, height, fps, bgra);
        }
    }

    pub fn status(&self) -> OutputsStatus {
        OutputsStatus {
            program_running: self.program.is_some(),
            program_name: self.program.as_ref().map(|o| o.name().to_string()),
            program_dropped: self.program.as_ref().map_or(0, NdiOutput::dropped),
            program_sent: self.program.as_ref().map_or(0, NdiOutput::sent),
            preview_running: self.preview.is_some(),
            preview_name: self.preview.as_ref().map(|o| o.name().to_string()),
            preview_dropped: self.preview.as_ref().map_or(0, NdiOutput::dropped),
            preview_sent: self.preview.as_ref().map_or(0, NdiOutput::sent),
            last_error: self.last_error.clone(),
        }
    }

    /// Desliga tudo (fechamento do app).
    pub fn stop_all(&mut self) {
        self.program = None;
        self.preview = None;
        self.applied = None;
    }
}

fn start_output(
    cfg: &NdiSettings,
    name: &str,
    label: &str,
    with_audio: bool,
    audio: &AudioRuntime,
) -> Result<NdiOutput, String> {
    let rt = runtime(cfg.runtime_path.as_deref())?;
    let pcm = with_audio.then(|| audio.subscribe_program_pcm());
    NdiOutput::start(&rt, name, label, pcm).map_err(|e| format!("Saída NDI '{label}': {e}"))
}

/// Especificação de um item `NdiSource` lido pelo pump a cada quadro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NdiSourceSpec {
    pub item_id: String,
    pub source_name: String,
    pub low_bandwidth: bool,
    pub audio_channel_id: Option<String>,
    pub runtime_path: Option<String>,
}

/// Estado observável de um receptor (para depuração e futuras telas).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SourceState {
    #[default]
    Connecting,
    Receiving,
    NoSignal,
    Error(String),
}

struct SourceWorker {
    signature: String,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<SourceState>>,
    handle: Option<JoinHandle<()>>,
}

impl SourceWorker {
    fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Gerencia um receptor por item `NdiSource` ativo. Chamado pelo pump a cada quadro.
#[derive(Default)]
pub struct NdiSourceManager {
    workers: HashMap<String, SourceWorker>,
}

impl NdiSourceManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sincroniza os receptores com `specs`: inicia os novos, reinicia os que mudaram e
    /// encerra os que saíram da cena. Devolve as chaves de captura em uso.
    pub fn sync(
        &mut self,
        specs: &[NdiSourceSpec],
        capture: &Arc<Mutex<CaptureManager>>,
        mixer: &Arc<Mutex<AudioMixerEngine>>,
    ) -> Vec<String> {
        let mut keys = Vec::new();
        for spec in specs {
            let key = ndi_capture_key(&spec.item_id);
            keys.push(key.clone());
            let signature = format!(
                "{}|{}|{}|{}",
                spec.source_name,
                spec.low_bandwidth,
                spec.audio_channel_id.as_deref().unwrap_or("-"),
                spec.runtime_path.as_deref().unwrap_or("")
            );
            if self
                .workers
                .get(&spec.item_id)
                .is_some_and(|w| w.signature == signature)
            {
                continue;
            }
            if let Some(old) = self.workers.remove(&spec.item_id) {
                old.stop();
            }
            let stop = Arc::new(AtomicBool::new(false));
            let state = Arc::new(Mutex::new(SourceState::Connecting));
            let job = ReceiveJob {
                spec: spec.clone(),
                key,
                capture: capture.clone(),
                mixer: mixer.clone(),
                stop: stop.clone(),
                state: state.clone(),
            };
            let handle = std::thread::Builder::new()
                .name(format!("prismcast-ndi-src-{}", spec.item_id))
                .spawn(move || run_receive_job(job))
                .ok();
            self.workers.insert(
                spec.item_id.clone(),
                SourceWorker {
                    signature,
                    stop,
                    state,
                    handle,
                },
            );
        }
        let wanted: Vec<&str> = specs.iter().map(|s| s.item_id.as_str()).collect();
        let stale: Vec<String> = self
            .workers
            .keys()
            .filter(|id| !wanted.contains(&id.as_str()))
            .cloned()
            .collect();
        for id in stale {
            if let Some(w) = self.workers.remove(&id) {
                w.stop();
            }
        }
        keys
    }

    /// Estado do receptor de um item (`None` se o item não está ativo).
    pub fn state_of(&self, item_id: &str) -> Option<SourceState> {
        self.workers
            .get(item_id)
            .map(|w| w.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Encerra todos os receptores.
    pub fn stop_all(&mut self) {
        for (_, w) in self.workers.drain() {
            w.stop();
        }
    }
}

struct ReceiveJob {
    spec: NdiSourceSpec,
    key: String,
    capture: Arc<Mutex<CaptureManager>>,
    mixer: Arc<Mutex<AudioMixerEngine>>,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<SourceState>>,
}

fn set_state(state: &Arc<Mutex<SourceState>>, value: SourceState) {
    *state.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// Laço do receptor: reconecta quando o runtime ou a fonte somem e volta a tentar depois.
/// O próprio SDK reconecta quando a fonte reaparece; recriamos o receptor só se ele ficar
/// sem quadros por muito tempo.
fn run_receive_job(job: ReceiveJob) {
    const RETRY: Duration = Duration::from_secs(1);
    const STALE: Duration = Duration::from_secs(10);
    let Ok(cname) = CString::new(job.spec.source_name.clone()) else {
        set_state(&job.state, SourceState::Error("nome inválido".to_string()));
        return;
    };
    while !job.stop.load(Ordering::SeqCst) {
        let rt = match runtime(job.spec.runtime_path.as_deref()) {
            Ok(rt) => rt,
            Err(e) => {
                set_state(&job.state, SourceState::Error(e));
                sleep_unless_stopped(&job.stop, RETRY);
                continue;
            }
        };
        let mut recv = match ffi::Receiver::create(&rt.api, &cname, job.spec.low_bandwidth) {
            Ok(r) => r,
            Err(e) => {
                set_state(&job.state, SourceState::Error(e));
                sleep_unless_stopped(&job.stop, RETRY);
                continue;
            }
        };
        set_state(&job.state, SourceState::Connecting);
        let mut last_frame = Instant::now();
        while !job.stop.load(Ordering::SeqCst) {
            match recv.capture(50) {
                ffi::Received::Video {
                    width,
                    height,
                    bgra,
                } => {
                    last_frame = Instant::now();
                    set_state(&job.state, SourceState::Receiving);
                    if let Ok(mut cm) = job.capture.lock() {
                        let _ = cm.push_full_frame(&job.key, width, height, bgra, now_ms());
                    }
                }
                ffi::Received::Audio {
                    sample_rate,
                    channels,
                    samples,
                    planar,
                } => {
                    if let Some(ch) = job.spec.audio_channel_id.as_deref() {
                        if sample_rate == MIX_SAMPLE_RATE as i32 {
                            let stereo = stereo_from_planar(&planar, channels, samples);
                            let mut m = job.mixer.lock().unwrap_or_else(|e| e.into_inner());
                            m.push_external_pcm(ch, &stereo);
                        }
                    }
                }
                ffi::Received::Nothing => {
                    if last_frame.elapsed() > STALE {
                        set_state(&job.state, SourceState::NoSignal);
                        last_frame = Instant::now();
                        break;
                    }
                }
            }
        }
        drop(recv);
    }
}

fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(50);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(step);
        waited += step;
    }
}

/// FFI do NDI Runtime. Único lugar com `unsafe`; cada bloco tem a justificativa em `SAFETY`.
///
/// Layouts `#[repr(C)]` escritos a partir das definições públicas do SDK NDI 5/6
/// (`Processing.NDI.structs.h`, `Processing.NDI.Send.h`, `Processing.NDI.Recv.h` e
/// `Processing.NDI.Find.h`). Só os campos e funções usados aqui são declarados.
pub mod ffi {
    use libloading::Library;
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::path::Path;
    use std::ptr::NonNull;
    use std::sync::Arc;

    /// FourCC no formato little-endian do NDI (`a` no byte menor).
    pub const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
        a as u32 | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
    }
    pub const FOURCC_BGRA: u32 = fourcc(b'B', b'G', b'R', b'A');
    pub const FOURCC_BGRX: u32 = fourcc(b'B', b'G', b'R', b'X');
    pub const FOURCC_FLTP: u32 = fourcc(b'F', b'L', b'T', b'p');
    /// `NDIlib_frame_format_type_progressive`.
    pub const FRAME_FORMAT_PROGRESSIVE: c_int = 1;
    /// `NDIlib_recv_color_format_BGRX_BGRA`.
    pub const RECV_COLOR_BGRX_BGRA: c_int = 0;
    /// `NDIlib_recv_bandwidth_lowest` e `_highest`.
    pub const RECV_BANDWIDTH_LOWEST: c_int = 0;
    pub const RECV_BANDWIDTH_HIGHEST: c_int = 100;
    /// `NDIlib_send_timecode_synthesize`: o SDK gera o timecode.
    pub const TIMECODE_SYNTHESIZE: i64 = i64::MAX;
    /// `NDIlib_frame_type_*`.
    pub const FRAME_TYPE_VIDEO: c_int = 1;
    pub const FRAME_TYPE_AUDIO: c_int = 2;

    /// `NDIlib_source_t`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Source {
        pub p_ndi_name: *const c_char,
        pub p_url_address: *const c_char,
    }

    /// `NDIlib_send_create_t`.
    #[repr(C)]
    pub struct SendCreate {
        pub p_ndi_name: *const c_char,
        pub p_groups: *const c_char,
        pub clock_video: bool,
        pub clock_audio: bool,
    }

    /// `NDIlib_find_create_t`.
    #[repr(C)]
    pub struct FindCreate {
        pub show_local_sources: bool,
        pub p_groups: *const c_char,
        pub p_extra_ips: *const c_char,
    }

    /// `NDIlib_recv_create_v3_t`.
    #[repr(C)]
    pub struct RecvCreateV3 {
        pub source_to_connect_to: Source,
        pub color_format: c_int,
        pub bandwidth: c_int,
        pub allow_video_fields: bool,
        pub p_ndi_recv_name: *const c_char,
    }

    /// `NDIlib_video_frame_v2_t`.
    #[repr(C)]
    pub struct VideoFrameV2 {
        pub xres: c_int,
        pub yres: c_int,
        pub fourcc: u32,
        pub frame_rate_n: c_int,
        pub frame_rate_d: c_int,
        pub picture_aspect_ratio: f32,
        pub frame_format_type: c_int,
        pub timecode: i64,
        pub p_data: *mut u8,
        /// União com `data_size_in_bytes`: no vídeo é o passo entre linhas.
        pub line_stride_in_bytes: c_int,
        pub p_metadata: *const c_char,
        pub timestamp: i64,
    }

    /// `NDIlib_audio_frame_v3_t`.
    #[repr(C)]
    pub struct AudioFrameV3 {
        pub sample_rate: c_int,
        pub no_channels: c_int,
        pub no_samples: c_int,
        pub timecode: i64,
        pub fourcc: u32,
        pub p_data: *mut u8,
        /// União com `data_size_in_bytes`: no áudio planar é o passo entre canais, em bytes.
        pub channel_stride_in_bytes: c_int,
        pub p_metadata: *const c_char,
        pub timestamp: i64,
    }

    type FnInitialize = unsafe extern "C" fn() -> bool;
    type FnVersion = unsafe extern "C" fn() -> *const c_char;
    type FnSendCreate = unsafe extern "C" fn(*const SendCreate) -> *mut c_void;
    type FnSendDestroy = unsafe extern "C" fn(*mut c_void);
    type FnSendVideoV2 = unsafe extern "C" fn(*mut c_void, *const VideoFrameV2);
    type FnSendAudioV3 = unsafe extern "C" fn(*mut c_void, *const AudioFrameV3);
    type FnFindCreateV2 = unsafe extern "C" fn(*const FindCreate) -> *mut c_void;
    type FnFindDestroy = unsafe extern "C" fn(*mut c_void);
    type FnFindWait = unsafe extern "C" fn(*mut c_void, u32) -> bool;
    type FnFindGetSources = unsafe extern "C" fn(*mut c_void, *mut u32) -> *const Source;
    type FnRecvCreateV3 = unsafe extern "C" fn(*const RecvCreateV3) -> *mut c_void;
    type FnRecvDestroy = unsafe extern "C" fn(*mut c_void);
    type FnRecvCaptureV3 = unsafe extern "C" fn(
        *mut c_void,
        *mut VideoFrameV2,
        *mut AudioFrameV3,
        *mut c_void,
        u32,
    ) -> c_int;
    type FnRecvFreeVideoV2 = unsafe extern "C" fn(*mut c_void, *const VideoFrameV2);
    type FnRecvFreeAudioV3 = unsafe extern "C" fn(*mut c_void, *const AudioFrameV3);

    /// Como obter as funções `NDIlib_*` de uma biblioteca carregada.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LoadPlan {
        /// A biblioteca exporta `NDIlib_*` diretamente (caminho usual).
        Direct,
        /// Só `NDIlib_v6_load` existe: tabela de ponteiros da versão 6 do SDK.
        TableV6,
        /// Só `NDIlib_v5_load` existe: tabela de ponteiros da versão 5 do SDK.
        TableV5,
        /// Nenhum ponto de entrada conhecido.
        Missing,
    }

    /// Consulta de presença de símbolos. Abstrai `libloading` para testes com uma biblioteca falsa.
    pub trait SymbolLookup {
        fn has_symbol(&self, name: &str) -> bool;
    }

    /// Escolhe o caminho de carregamento: exportação direta tem prioridade, depois a tabela v6
    /// e, por último, a v5 (que é o layout anterior do mesmo mecanismo).
    pub fn plan_load(lookup: &dyn SymbolLookup) -> LoadPlan {
        if lookup.has_symbol("NDIlib_initialize") {
            LoadPlan::Direct
        } else if lookup.has_symbol("NDIlib_v6_load") {
            LoadPlan::TableV6
        } else if lookup.has_symbol("NDIlib_v5_load") {
            LoadPlan::TableV5
        } else {
            LoadPlan::Missing
        }
    }

    /// Adaptador de `Library` para [`SymbolLookup`]: só verifica a presença, sem chamar nada.
    struct LibLookup<'a>(&'a Library);

    impl SymbolLookup for LibLookup<'_> {
        fn has_symbol(&self, name: &str) -> bool {
            // SAFETY: obter um símbolo como `*const c_void` só confere a existência do nome;
            // o ponteiro devolvido não é usado.
            unsafe { self.0.get::<*const c_void>(name.as_bytes()) }.is_ok()
        }
    }

    /// Funções do runtime, com a biblioteca mantida viva enquanto existir o `Api`.
    pub struct Api {
        _lib: Library,
        initialize: FnInitialize,
        version: FnVersion,
        send_create: FnSendCreate,
        send_destroy: FnSendDestroy,
        send_video_v2: FnSendVideoV2,
        send_audio_v3: FnSendAudioV3,
        find_create_v2: FnFindCreateV2,
        find_destroy: FnFindDestroy,
        find_wait_for_sources: FnFindWait,
        find_get_current_sources: FnFindGetSources,
        recv_create_v3: FnRecvCreateV3,
        recv_destroy: FnRecvDestroy,
        recv_capture_v3: FnRecvCaptureV3,
        recv_free_video_v2: FnRecvFreeVideoV2,
        recv_free_audio_v3: FnRecvFreeAudioV3,
    }

    macro_rules! sym {
        ($lib:expr, $name:literal, $ty:ty) => {{
            // SAFETY: o nome é conferido pelo carregador; o tipo segue a assinatura pública do SDK
            // e o ponteiro copiado fica válido enquanto `$lib` (guardado em `Api`) viver.
            let s: libloading::Symbol<$ty> = unsafe { $lib.get($name) }
                .map_err(|e| format!("símbolo {} ausente: {e}", String::from_utf8_lossy($name)))?;
            *s
        }};
    }

    impl Api {
        /// Abre a biblioteca, carrega os símbolos e inicializa o NDI. Devolve a versão.
        pub fn load(path: &Path) -> Result<(Api, String), String> {
            // SAFETY: abrir uma biblioteca executa seus inicializadores; aceitamos o runtime
            // do próprio usuário nos caminhos padrão do NDI (ou no caminho configurado por ele).
            let lib = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
            match plan_load(&LibLookup(&lib)) {
                LoadPlan::Direct => {}
                // Carregamento por tabela ainda não implementado: o layout dos campos de
                // `NDIlib_v6`/`NDIlib_v5` (ordem e assinaturas do Processing.NDI.Lib.h) não pôde
                // ser conferido. Um campo deslocado chamaria a função errada, então não se chuta.
                LoadPlan::TableV6 => {
                    return Err("o runtime expõe só a tabela NDIlib_v6_load; carregamento por tabela ainda não suportado".to_string())
                }
                LoadPlan::TableV5 => {
                    return Err("o runtime expõe só a tabela NDIlib_v5_load; carregamento por tabela ainda não suportado".to_string())
                }
                LoadPlan::Missing => {
                    return Err("biblioteca sem funções NDIlib_* conhecidas".to_string())
                }
            }
            let api = Api {
                initialize: sym!(lib, b"NDIlib_initialize\0", FnInitialize),
                version: sym!(lib, b"NDIlib_version\0", FnVersion),
                send_create: sym!(lib, b"NDIlib_send_create\0", FnSendCreate),
                send_destroy: sym!(lib, b"NDIlib_send_destroy\0", FnSendDestroy),
                send_video_v2: sym!(lib, b"NDIlib_send_send_video_v2\0", FnSendVideoV2),
                send_audio_v3: sym!(lib, b"NDIlib_send_send_audio_v3\0", FnSendAudioV3),
                find_create_v2: sym!(lib, b"NDIlib_find_create_v2\0", FnFindCreateV2),
                find_destroy: sym!(lib, b"NDIlib_find_destroy\0", FnFindDestroy),
                find_wait_for_sources: sym!(lib, b"NDIlib_find_wait_for_sources\0", FnFindWait),
                find_get_current_sources: sym!(
                    lib,
                    b"NDIlib_find_get_current_sources\0",
                    FnFindGetSources
                ),
                recv_create_v3: sym!(lib, b"NDIlib_recv_create_v3\0", FnRecvCreateV3),
                recv_destroy: sym!(lib, b"NDIlib_recv_destroy\0", FnRecvDestroy),
                recv_capture_v3: sym!(lib, b"NDIlib_recv_capture_v3\0", FnRecvCaptureV3),
                recv_free_video_v2: sym!(lib, b"NDIlib_recv_free_video_v2\0", FnRecvFreeVideoV2),
                recv_free_audio_v3: sym!(lib, b"NDIlib_recv_free_audio_v3\0", FnRecvFreeAudioV3),
                _lib: lib,
            };
            // SAFETY: `NDIlib_initialize` não recebe argumentos e pode ser chamado mais de uma vez.
            let ok = unsafe { (api.initialize)() };
            if !ok {
                return Err("este processador não é suportado pelo NDI Runtime".to_string());
            }
            // SAFETY: `NDIlib_version` devolve ponteiro para string C estática do runtime, ou nulo.
            let version = unsafe {
                let p = (api.version)();
                if p.is_null() {
                    "desconhecida".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            Ok((api, version))
        }
    }

    /// Descoberta de fontes na rede. Fecha a instância ao ser destruído.
    pub struct Finder {
        api: Arc<Api>,
        raw: NonNull<c_void>,
    }

    impl Finder {
        pub fn create(api: &Arc<Api>) -> Result<Self, String> {
            let create = FindCreate {
                show_local_sources: true,
                p_groups: std::ptr::null(),
                p_extra_ips: std::ptr::null(),
            };
            // SAFETY: `create` vive até o retorno; o SDK copia o que precisa.
            let raw = unsafe { (api.find_create_v2)(&create) };
            NonNull::new(raw)
                .map(|raw| Finder {
                    api: api.clone(),
                    raw,
                })
                .ok_or_else(|| "não foi possível iniciar a busca NDI".to_string())
        }

        /// Espera `wait_ms` e lista os nomes das fontes encontradas.
        pub fn wait_and_list(&self, wait_ms: u32) -> Vec<String> {
            // SAFETY: `raw` é a instância viva criada em `create`; ponteiros de saída são locais.
            unsafe {
                (self.api.find_wait_for_sources)(self.raw.as_ptr(), wait_ms);
                let mut count: u32 = 0;
                let list = (self.api.find_get_current_sources)(self.raw.as_ptr(), &mut count);
                let mut names = Vec::new();
                if !list.is_null() {
                    for i in 0..count as usize {
                        // SAFETY: a lista tem `count` entradas válidas até a próxima chamada ao SDK.
                        let src = &*list.add(i);
                        if !src.p_ndi_name.is_null() {
                            names.push(
                                CStr::from_ptr(src.p_ndi_name)
                                    .to_string_lossy()
                                    .into_owned(),
                            );
                        }
                    }
                }
                names
            }
        }
    }

    impl Drop for Finder {
        fn drop(&mut self) {
            // SAFETY: a instância foi criada por `find_create_v2` e é destruída só aqui.
            unsafe { (self.api.find_destroy)(self.raw.as_ptr()) };
        }
    }

    /// Remetente NDI: envia vídeo BGRA e áudio planar FLTP.
    pub struct Sender {
        api: Arc<Api>,
        raw: NonNull<c_void>,
    }

    // SAFETY: a instância NDI é movida para uma única thread de envio e usada só por ela.
    unsafe impl Send for Sender {}

    impl Sender {
        pub fn create(api: &Arc<Api>, name: &CStr) -> Result<Self, String> {
            let create = SendCreate {
                p_ndi_name: name.as_ptr(),
                p_groups: std::ptr::null(),
                clock_video: true,
                clock_audio: false,
            };
            // SAFETY: `name` e `create` vivem até o retorno; o SDK copia o nome.
            let raw = unsafe { (api.send_create)(&create) };
            NonNull::new(raw)
                .map(|raw| Sender {
                    api: api.clone(),
                    raw,
                })
                .ok_or_else(|| "não foi possível criar a saída NDI".to_string())
        }

        /// Envia um quadro BGRA `width` x `height` com passo de `width * 4` bytes.
        /// Quadros com tamanho inconsistente são ignorados.
        pub fn send_video_bgra(
            &mut self,
            width: u32,
            height: u32,
            fps_n: i32,
            fps_d: i32,
            bgra: &[u8],
        ) {
            let stride = width as usize * 4;
            if bgra.len() < stride * height as usize || width == 0 || height == 0 {
                return;
            }
            let frame = VideoFrameV2 {
                xres: width as c_int,
                yres: height as c_int,
                fourcc: FOURCC_BGRA,
                frame_rate_n: fps_n,
                frame_rate_d: fps_d,
                picture_aspect_ratio: width as f32 / height as f32,
                frame_format_type: FRAME_FORMAT_PROGRESSIVE,
                timecode: TIMECODE_SYNTHESIZE,
                // SAFETY: o SDK só lê os pixels durante a chamada (não há escrita); o ponteiro
                // vem de `bgra`, que sobrevive até o retorno.
                p_data: bgra.as_ptr() as *mut u8,
                line_stride_in_bytes: stride as c_int,
                p_metadata: std::ptr::null(),
                timestamp: 0,
            };
            // SAFETY: `raw` é a instância viva de envio; `frame` segue o layout declarado acima.
            unsafe { (self.api.send_video_v2)(self.raw.as_ptr(), &frame) };
        }

        /// Envia um bloco de áudio planar FLTP (`samples` por canal, canais contíguos).
        pub fn send_audio_planar_f32(
            &mut self,
            sample_rate: i32,
            channels: usize,
            samples: usize,
            planar: &[f32],
        ) {
            if samples == 0 || channels == 0 || planar.len() < samples * channels {
                return;
            }
            let frame = AudioFrameV3 {
                sample_rate,
                no_channels: channels as c_int,
                no_samples: samples as c_int,
                timecode: TIMECODE_SYNTHESIZE,
                fourcc: FOURCC_FLTP,
                // SAFETY: como em `send_video_bgra`, o SDK só lê durante a chamada.
                p_data: planar.as_ptr() as *mut u8,
                channel_stride_in_bytes: (samples * 4) as c_int,
                p_metadata: std::ptr::null(),
                timestamp: 0,
            };
            // SAFETY: `raw` é a instância viva de envio; `frame` respeita o layout declarado.
            unsafe { (self.api.send_audio_v3)(self.raw.as_ptr(), &frame) };
        }
    }

    impl Drop for Sender {
        fn drop(&mut self) {
            // SAFETY: a instância foi criada por `send_create` e é destruída só aqui.
            unsafe { (self.api.send_destroy)(self.raw.as_ptr()) };
        }
    }

    /// Quadro recebido, já copiado para memória do Rust.
    pub enum Received {
        /// Nada chegou dentro do tempo limite (ou o tipo não é suportado).
        Nothing,
        /// BGRA compacto (`width * 4` por linha).
        Video {
            width: u32,
            height: u32,
            bgra: Vec<u8>,
        },
        /// Áudio planar convertido para `f32`.
        Audio {
            sample_rate: i32,
            channels: usize,
            samples: usize,
            planar: Vec<f32>,
        },
    }

    /// Receptor NDI de uma fonte nomeada. Fecha a instância ao ser destruído.
    pub struct Receiver {
        api: Arc<Api>,
        raw: NonNull<c_void>,
    }

    // SAFETY: o receptor é movido para a thread que o usa e nunca é compartilhado.
    unsafe impl Send for Receiver {}

    impl Receiver {
        pub fn create(api: &Arc<Api>, source: &CStr, low_bandwidth: bool) -> Result<Self, String> {
            let create = RecvCreateV3 {
                source_to_connect_to: Source {
                    p_ndi_name: source.as_ptr(),
                    p_url_address: std::ptr::null(),
                },
                color_format: RECV_COLOR_BGRX_BGRA,
                bandwidth: if low_bandwidth {
                    RECV_BANDWIDTH_LOWEST
                } else {
                    RECV_BANDWIDTH_HIGHEST
                },
                allow_video_fields: false,
                p_ndi_recv_name: std::ptr::null(),
            };
            // SAFETY: `source` e `create` vivem até o retorno; o SDK copia os textos.
            let raw = unsafe { (api.recv_create_v3)(&create) };
            NonNull::new(raw)
                .map(|raw| Receiver {
                    api: api.clone(),
                    raw,
                })
                .ok_or_else(|| "não foi possível conectar à fonte NDI".to_string())
        }

        /// Espera até `timeout_ms` por um quadro e copia o conteúdo para o Rust.
        pub fn capture(&mut self, timeout_ms: u32) -> Received {
            let mut video = VideoFrameV2 {
                xres: 0,
                yres: 0,
                fourcc: 0,
                frame_rate_n: 0,
                frame_rate_d: 0,
                picture_aspect_ratio: 0.0,
                frame_format_type: 0,
                timecode: 0,
                p_data: std::ptr::null_mut(),
                line_stride_in_bytes: 0,
                p_metadata: std::ptr::null(),
                timestamp: 0,
            };
            let mut audio = AudioFrameV3 {
                sample_rate: 0,
                no_channels: 0,
                no_samples: 0,
                timecode: 0,
                fourcc: 0,
                p_data: std::ptr::null_mut(),
                channel_stride_in_bytes: 0,
                p_metadata: std::ptr::null(),
                timestamp: 0,
            };
            // SAFETY: as estruturas de saída são locais e preenchidas pelo SDK; metadados não são
            // pedidos (ponteiro nulo é aceito). Cada quadro recebido é liberado abaixo.
            let kind = unsafe {
                (self.api.recv_capture_v3)(
                    self.raw.as_ptr(),
                    &mut video,
                    &mut audio,
                    std::ptr::null_mut(),
                    timeout_ms,
                )
            };
            match kind {
                FRAME_TYPE_VIDEO => {
                    let out = copy_video(&video);
                    // SAFETY: `video` veio de `recv_capture_v3` nesta mesma instância e ainda não foi liberado.
                    unsafe { (self.api.recv_free_video_v2)(self.raw.as_ptr(), &video) };
                    out
                }
                FRAME_TYPE_AUDIO => {
                    let out = copy_audio(&audio);
                    // SAFETY: `audio` veio de `recv_capture_v3` nesta instância e ainda não foi liberado.
                    unsafe { (self.api.recv_free_audio_v3)(self.raw.as_ptr(), &audio) };
                    out
                }
                _ => Received::Nothing,
            }
        }
    }

    impl Drop for Receiver {
        fn drop(&mut self) {
            // SAFETY: a instância foi criada por `recv_create_v3` e é destruída só aqui.
            unsafe { (self.api.recv_destroy)(self.raw.as_ptr()) };
        }
    }

    fn copy_video(v: &VideoFrameV2) -> Received {
        let width = v.xres.max(0) as usize;
        let height = v.yres.max(0) as usize;
        let stride = v.line_stride_in_bytes.max(0) as usize;
        if v.p_data.is_null()
            || width == 0
            || height == 0
            || stride < width * 4
            || !(v.fourcc == FOURCC_BGRA || v.fourcc == FOURCC_BGRX)
        {
            return Received::Nothing;
        }
        // SAFETY: o SDK garante `stride * height` bytes válidos em `p_data` até o free.
        let src = unsafe { std::slice::from_raw_parts(v.p_data as *const u8, stride * height) };
        let mut bgra = Vec::with_capacity(width * height * 4);
        for row in src.chunks_exact(stride).take(height) {
            bgra.extend_from_slice(&row[..width * 4]);
        }
        Received::Video {
            width: width as u32,
            height: height as u32,
            bgra,
        }
    }

    fn copy_audio(a: &AudioFrameV3) -> Received {
        let channels = a.no_channels.max(0) as usize;
        let samples = a.no_samples.max(0) as usize;
        let stride = a.channel_stride_in_bytes.max(0) as usize;
        if a.p_data.is_null()
            || channels == 0
            || samples == 0
            || stride < samples * 4
            || a.fourcc != FOURCC_FLTP
        {
            return Received::Nothing;
        }
        // SAFETY: o SDK garante `stride * channels` bytes válidos em `p_data` até o free.
        let src = unsafe { std::slice::from_raw_parts(a.p_data as *const u8, stride * channels) };
        let mut planar = Vec::with_capacity(channels * samples);
        for ch in 0..channels {
            let base = ch * stride;
            for s in 0..samples {
                let o = base + s * 4;
                planar.push(f32::from_le_bytes([
                    src[o],
                    src[o + 1],
                    src[o + 2],
                    src[o + 3],
                ]));
            }
        }
        Received::Audio {
            sample_rate: a.sample_rate,
            channels,
            samples,
            planar,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_ausente_retorna_erro_sem_panico() {
        // Sem runtime instalado a mensagem é a de instalação; com runtime, o status é válido.
        let st = runtime_status(Some("/caminho/que/nao/existe/libndi.so.6"));
        if st.found {
            assert!(st.version.is_some());
        } else {
            assert_eq!(st.error.as_deref(), Some(RUNTIME_NOT_FOUND));
        }
    }

    #[test]
    fn candidatos_incluem_caminho_personalizado_primeiro() {
        let paths = candidate_paths(Some("  /opt/ndi/libndi.so.6  "));
        assert_eq!(paths[0], PathBuf::from("/opt/ndi/libndi.so.6"));
        assert!(candidate_paths(Some("   "))
            .iter()
            .all(|p| p.as_os_str() != "   "));
    }

    /// Biblioteca falsa: lista de nomes de símbolos exportados.
    struct FakeLib(std::collections::HashSet<&'static str>);

    impl ffi::SymbolLookup for FakeLib {
        fn has_symbol(&self, name: &str) -> bool {
            self.0.contains(name)
        }
    }

    fn fake(names: &[&'static str]) -> FakeLib {
        FakeLib(names.iter().copied().collect())
    }

    #[test]
    fn selecao_prefere_exportacao_direta() {
        let lib = fake(&["NDIlib_initialize", "NDIlib_v6_load", "NDIlib_v5_load"]);
        assert_eq!(ffi::plan_load(&lib), ffi::LoadPlan::Direct);
        let only_direct = fake(&["NDIlib_initialize"]);
        assert_eq!(ffi::plan_load(&only_direct), ffi::LoadPlan::Direct);
    }

    #[test]
    fn selecao_usa_tabela_v6_antes_da_v5() {
        let v6 = fake(&["NDIlib_v6_load", "NDIlib_v5_load"]);
        assert_eq!(ffi::plan_load(&v6), ffi::LoadPlan::TableV6);
        let v5 = fake(&["NDIlib_v5_load"]);
        assert_eq!(ffi::plan_load(&v5), ffi::LoadPlan::TableV5);
    }

    #[test]
    fn selecao_sem_pontos_de_entrada_e_ausente() {
        assert_eq!(
            ffi::plan_load(&fake(&["outra_coisa"])),
            ffi::LoadPlan::Missing
        );
        assert_eq!(ffi::plan_load(&fake(&[])), ffi::LoadPlan::Missing);
    }

    #[test]
    fn fourcc_e_layouts_batem_com_o_sdk() {
        assert_eq!(ffi::FOURCC_BGRA, 0x4152_4742);
        assert_eq!(ffi::FOURCC_BGRX, 0x5852_4742);
        assert_eq!(ffi::FOURCC_FLTP, 0x7054_4C46);
        assert_eq!(ffi::fourcc(b'U', b'Y', b'V', b'Y'), 0x5956_5955);
        // Mesmo layout do SDK em 64 bits: ponteiros e i64 alinhados em 8 bytes.
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<ffi::VideoFrameV2>(), 72);
            assert_eq!(std::mem::offset_of!(ffi::VideoFrameV2, p_data), 40);
            assert_eq!(std::mem::size_of::<ffi::AudioFrameV3>(), 64);
            assert_eq!(std::mem::size_of::<ffi::Source>(), 16);
        }
    }

    #[test]
    fn interleaved_para_planar_e_volta() {
        let inter = [1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        let planar = planar_from_interleaved(&inter, 2);
        assert_eq!(planar, vec![1.0, 2.0, 3.0, -1.0, -2.0, -3.0]);
        assert_eq!(stereo_from_planar(&planar, 2, 3), inter.to_vec());
        // Mono duplica o canal.
        assert_eq!(
            stereo_from_planar(&[0.5, 0.25], 1, 2),
            vec![0.5, 0.5, 0.25, 0.25]
        );
        // Entrada incompleta não causa panico.
        assert!(stereo_from_planar(&[0.5], 2, 2).is_empty());
        assert!(planar_from_interleaved(&[], 0).is_empty());
    }

    #[test]
    fn fila_descarta_o_mais_antigo_e_conta() {
        let q = DropQueue::new(3);
        for i in 0..6 {
            q.push(i);
        }
        assert_eq!(q.len(), 3);
        assert_eq!(q.dropped(), 3);
        assert_eq!(q.pop_blocking(), Some(3));
        assert_eq!(q.pop_blocking(), Some(4));
        q.close();
        assert_eq!(q.pop_blocking(), Some(5));
        assert_eq!(q.pop_blocking(), None);
    }

    #[test]
    fn nomes_sao_saneados() {
        assert_eq!(
            sanitize_ndi_name("  PrismCast\u{7} Programa ", "x"),
            "PrismCast Programa"
        );
        assert_eq!(sanitize_ndi_name(" \n ", "PrismCast"), "PrismCast");
        assert_eq!(sanitize_ndi_name(&"a".repeat(100), "x").chars().count(), 64);
    }

    #[test]
    fn chave_de_captura_do_item() {
        assert_eq!(ndi_capture_key("abc"), "ndi:abc");
    }

    #[test]
    fn descoberta_sem_runtime_nao_panica() {
        // Sem runtime instalado devolve erro claro; com runtime, uma lista (possivelmente vazia).
        match find_sources_blocking(Some("/caminho/inexistente/libndi.so.6"), 10) {
            Ok(list) => assert!(list.iter().all(|n| !n.is_empty()) || list.is_empty()),
            Err(e) => assert!(!e.is_empty()),
        }
    }
}

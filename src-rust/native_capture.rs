//! Pipeline 100% nativo de captura de tela/janela + composição em tempo real.
//!
//! Substitui integralmente `navigator.mediaDevices.getDisplayMedia()` e `MediaRecorder`
//! do WebView/Tauri por captura direta no SO:
//! - Windows: DXGI Desktop Duplication + fallback GDI para monitores; `PrintWindow(PW_RENDERFULLCONTENT)`
//!   por `HWND` para janelas individuais (zero popup, zero barra `"tauri.localhost"`, zero roubo de foco).
//! - Imagens (`ImageSource`): decodificadas nativamente via `image` crate direto para `CaptureManager`.
//! - Composição: dispara `AppEngine.compositor.tick(...)` (`wgpu 24` com fallback CPU) e alimenta
//!   `VirtualCameraEngine`, `MultistreamEngine` (modo nativo) e snapshots RGBA leves para o palco `egui`.

use crate::capture::{self, CaptureManager, CaptureStatus, FrameBuffer};
use crate::compositor::{capture_key_for_item, CompositorBackend, SceneLibrary, SoftwareBackend};
use crate::media_feed::FramePool;
use crate::media_source::{MediaRuntime, MediaTarget};
use crate::protocol::{CanvasOrientation, Scene, SourceKind, SourceType, StudioCompositorSettings};
use crate::rpc::AppEngine;
use crate::text_source::{TextRuntime, TextTarget};
use bytes::Bytes;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Snapshot RGBA leve pronto para upload imediato como textura GPU no palco nativo.
#[derive(Debug, Clone)]
pub struct PreviewSnapshot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub seq: u64,
}

/// Orçamento de tempo por quadro do pump para as miniaturas de cenas.
pub const SCENE_THUMB_BUDGET: Duration = Duration::from_millis(2);
/// Fração máxima do tempo do pump gasta com miniaturas. Depois de gastar `C`, o renderizador
/// espera `C × (1/duty − 1)` antes de compor de novo: numa máquina lenta as miniaturas
/// atualizam menos, mas nunca roubam quadros da transmissão ou da gravação.
pub const SCENE_THUMB_DUTY: f32 = 0.05;

/// Pedido de miniatura de uma cena, refeito pela UI a cada quadro enquanto a janela existir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneThumbRequest {
    /// Chave do quadro publicado (`mv:<cena>` no Multiview, `pj:<projetor>` no projetor de cena).
    pub key: String,
    pub scene_id: String,
    pub width: u32,
    pub height: u32,
    /// Intervalo mínimo entre duas composições desta miniatura.
    pub interval: Duration,
}

/// Estado compartilhado de prévia entre o pump nativo e a UI `egui`.
#[derive(Default)]
pub struct NativePreviewHub {
    pub program_h: Mutex<Option<PreviewSnapshot>>,
    pub program_v: Mutex<Option<PreviewSnapshot>>,
    pub studio_preview: Mutex<Option<PreviewSnapshot>>,
    pub seq: AtomicU64,
    /// Miniaturas pedidas pela UI neste quadro (vazio quando nenhum Multiview ou projetor de cena está aberto).
    pub scene_requests: Mutex<Vec<SceneThumbRequest>>,
    /// Último quadro de cada miniatura, pela chave do pedido.
    pub scene_frames: Mutex<HashMap<String, PreviewSnapshot>>,
}

impl NativePreviewHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn publish_bgra(
        slot: &Mutex<Option<PreviewSnapshot>>,
        width: u32,
        height: u32,
        bgra: &[u8],
        seq: u64,
    ) {
        if width == 0 || height == 0 || bgra.len() != (width as usize) * (height as usize) * 4 {
            return;
        }
        let rgba = capture::bgra_to_rgba(bgra);
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(PreviewSnapshot {
                width,
                height,
                rgba,
                seq,
            });
        }
    }

    /// Publica um quadro BGRA de miniatura sob a chave do pedido.
    pub fn publish_scene_frame(&self, key: &str, width: u32, height: u32, bgra: &[u8], seq: u64) {
        if width == 0 || height == 0 || bgra.len() != (width as usize) * (height as usize) * 4 {
            return;
        }
        let rgba = capture::bgra_to_rgba(bgra);
        if let Ok(mut map) = self.scene_frames.lock() {
            map.insert(
                key.to_string(),
                PreviewSnapshot {
                    width,
                    height,
                    rgba,
                    seq,
                },
            );
        }
    }
}

/// Renderizador de miniaturas de cenas: compõe os pedidos vencidos com o caminho CPU do compositor,
/// em round-robin, e para quando o orçamento do quadro se esgota.
#[derive(Default)]
pub struct SceneThumbRenderer {
    cursor: usize,
    last_rendered: HashMap<String, Instant>,
    cost: HashMap<String, Duration>,
    buffers: HashMap<String, FrameBuffer>,
    /// Antes deste instante nada é composto (limite de ocupação, ver [`SCENE_THUMB_DUTY`]).
    next_allowed: Option<Instant>,
    /// Ocupação máxima (0 = padrão [`SCENE_THUMB_DUTY`]; 1 = sem pausa entre composições).
    duty: f32,
}

impl SceneThumbRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Troca a ocupação máxima (usado em testes para isolar o rodízio do limite de tempo).
    pub fn with_duty(mut self, duty: f32) -> Self {
        self.duty = duty.clamp(0.001, 1.0);
        self
    }

    fn effective_duty(&self) -> f32 {
        if self.duty > 0.0 {
            self.duty
        } else {
            SCENE_THUMB_DUTY
        }
    }

    /// Há algum pedido vencido neste instante?
    pub fn has_due(&self, requests: &[SceneThumbRequest], now: Instant) -> bool {
        self.next_allowed.is_none_or(|t| now >= t) && requests.iter().any(|r| self.is_due(r, now))
    }

    fn is_due(&self, r: &SceneThumbRequest, now: Instant) -> bool {
        self.last_rendered
            .get(&r.key)
            .is_none_or(|t| now.duration_since(*t) >= r.interval)
    }

    /// Quadro mais recente de uma miniatura (BGRA).
    pub fn frame(&self, key: &str) -> Option<&FrameBuffer> {
        self.buffers.get(key)
    }

    /// Renderiza os pedidos vencidos até gastar `budget` (sempre ao menos um, para não haver fome).
    /// Devolve as chaves renderizadas nesta chamada.
    pub fn tick(
        &mut self,
        requests: &[SceneThumbRequest],
        library: &SceneLibrary,
        captures: &CaptureManager,
        studio: &StudioCompositorSettings,
        now: Instant,
        budget: Duration,
    ) -> Vec<String> {
        let live = |k: &str| requests.iter().any(|r| r.key == k);
        self.buffers.retain(|k, _| live(k));
        self.last_rendered.retain(|k, _| live(k));
        self.cost.retain(|k, _| live(k));

        let n = requests.len();
        let mut done = Vec::new();
        if n == 0 {
            self.cursor = 0;
            return done;
        }
        if self.next_allowed.is_some_and(|t| now < t) {
            return done;
        }
        let started = Instant::now();
        let start = self.cursor % n;
        for step in 0..n {
            let idx = (start + step) % n;
            let req = &requests[idx];
            if !self.is_due(req, now) {
                continue;
            }
            let est = self.cost.get(&req.key).copied().unwrap_or_default();
            if !done.is_empty() && started.elapsed() + est > budget {
                // Os restantes ficam para o próximo quadro, a partir deste.
                self.cursor = idx;
                break;
            }
            let t0 = Instant::now();
            if self.render_one(req, library, captures, studio) {
                self.cost.insert(req.key.clone(), t0.elapsed());
                self.last_rendered.insert(req.key.clone(), now);
                done.push(req.key.clone());
            }
            self.cursor = (idx + 1) % n;
        }
        if !done.is_empty() {
            let spent = started.elapsed();
            self.next_allowed = Some(now + spent.mul_f32(1.0 / self.effective_duty() - 1.0));
        }
        done
    }

    fn render_one(
        &mut self,
        req: &SceneThumbRequest,
        library: &SceneLibrary,
        captures: &CaptureManager,
        studio: &StudioCompositorSettings,
    ) -> bool {
        let Some(scene) = library.get(&req.scene_id) else {
            return false;
        };
        let fb = self
            .buffers
            .entry(req.key.clone())
            .or_insert_with(|| FrameBuffer::new(req.width, req.height));
        if fb.width != req.width || fb.height != req.height {
            *fb = FrameBuffer::new(req.width, req.height);
        }
        // Cena na orientação horizontal, como o programa; não toca no quadro do compositor.
        SoftwareBackend.compose_scene(fb, scene, false, captures, studio, library);
        true
    }
}

/// Uma passada de miniaturas no pump: lê os pedidos da UI, compõe o que venceu e publica os quadros.
fn run_scene_thumbs(
    engine: &AppEngine,
    hub: &NativePreviewHub,
    renderer: &mut SceneThumbRenderer,
    seq: u64,
) {
    let requests = match hub.scene_requests.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    if requests.is_empty() {
        if let Ok(mut frames) = hub.scene_frames.lock() {
            frames.clear();
        }
        return;
    }
    let now = Instant::now();
    if !renderer.has_due(&requests, now) {
        return;
    }
    let t0 = Instant::now();
    let settings = engine.store.snapshot();
    let library: SceneLibrary = settings
        .scenes
        .scenes
        .iter()
        .map(|s| (s.id.clone(), s.clone()))
        .collect();
    let budget = SCENE_THUMB_BUDGET.saturating_sub(t0.elapsed());
    let rendered = match engine.capture.lock() {
        Ok(cm) => renderer.tick(&requests, &library, &cm, &settings.studio, now, budget),
        Err(_) => return,
    };
    for key in &rendered {
        if let Some(fb) = renderer.frame(key) {
            hub.publish_scene_frame(key, fb.width, fb.height, &fb.bgra, seq);
        }
    }
    if let Ok(mut frames) = hub.scene_frames.lock() {
        frames.retain(|k, _| requests.iter().any(|r| r.key == *k));
    }
}

/// Identificador parseado de uma fonte de captura (`screen:0:0` ou `window:12345:0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedCaptureTarget {
    Screen(usize),
    Window(isize),
}

/// Interpreta `capture_id` no padrão `screen:<idx>:0` ou `window:<hwnd>:0`.
pub fn parse_capture_target(
    source_type: SourceType,
    capture_id: Option<&str>,
) -> Option<ParsedCaptureTarget> {
    let raw = capture_id.map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = raw {
        let mut parts = id.split(':');
        let prefix = parts.next().unwrap_or_default();
        let val = parts.next().unwrap_or_default();
        if prefix.eq_ignore_ascii_case("screen") {
            let idx = val.parse::<usize>().unwrap_or(0);
            return Some(ParsedCaptureTarget::Screen(idx));
        }
        if prefix.eq_ignore_ascii_case("window") {
            if let Ok(hwnd) = val.parse::<isize>() {
                if hwnd != 0 {
                    return Some(ParsedCaptureTarget::Window(hwnd));
                }
            }
            return None;
        }
    }
    match source_type {
        SourceType::ScreenCapture => Some(ParsedCaptureTarget::Screen(0)),
        _ => None,
    }
}

/// Handle do pump de captura/composição nativo em background.
pub struct NativeStudioPump {
    stop: Arc<AtomicBool>,
    pub previews: Arc<NativePreviewHub>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl NativeStudioPump {
    pub fn start(engine: Arc<AppEngine>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let previews = NativePreviewHub::new();
        let stop_bg = stop.clone();
        let previews_bg = previews.clone();

        let handle = std::thread::Builder::new()
            .name("prismcast-native-pump".to_string())
            .spawn(move || {
                run_pump_loop(engine, previews_bg, stop_bg);
            })
            .ok();

        Self {
            stop,
            previews,
            handle,
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for NativeStudioPump {
    fn drop(&mut self) {
        self.stop();
    }
}

fn collect_active_scenes(engine: &AppEngine) -> (Vec<Scene>, f64, bool, bool) {
    let settings = engine.store.snapshot();
    // FPS fracionário (29,97…) vem de `video`; a bomba não passa de 60 quadros por segundo.
    let fps = settings.video.fps().clamp(15.0, 60.0);
    let dual = settings.studio.dual_output_enabled;
    let studio_mode = settings.scenes.studio_mode;

    let mut scenes = Vec::new();
    if let Some(prog) = settings
        .scenes
        .scenes
        .iter()
        .find(|s| s.id == settings.scenes.active_scene_id)
        .or_else(|| settings.scenes.scenes.first())
    {
        scenes.push(prog.clone());
    }
    if studio_mode {
        if let Some(prev) = settings
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == settings.scenes.preview_scene_id)
        {
            if !scenes.iter().any(|s| s.id == prev.id) {
                scenes.push(prev.clone());
            }
        }
    }
    (scenes, fps, dual, studio_mode)
}

fn run_pump_loop(engine: Arc<AppEngine>, previews: Arc<NativePreviewHub>, stop: Arc<AtomicBool>) {
    crate::priority::raise_current_thread(crate::priority::ThreadRole::Video);
    let mut loaded_images: HashMap<String, u64> = HashMap::new();
    let mut media = MediaRuntime::new(crate::multistream::resolve_ffmpeg_bin(None));
    let mut text = TextRuntime::new();
    let mut last_recovery_check = Instant::now();
    let mut frame_seq: u64 = 0;
    let mut video_fx = crate::video_filters::FilterEngine::new();
    let mut ndi_sources = crate::ndi::NdiSourceManager::new();
    let mut scene_thumbs = SceneThumbRenderer::new();
    let frame_pool = FramePool::new();
    let mut pacer = FramePacer::new(Instant::now());

    while !stop.load(Ordering::Relaxed) {
        let ts_ms = now_ms();
        let (scenes, fps, _dual, studio_mode) = collect_active_scenes(&engine);
        let frame_interval = Duration::from_secs_f64(1.0 / fps);

        // 1. Descobre todas as fontes necessárias nas cenas ativas/prévia
        let mut active_keys: HashSet<String> = HashSet::new();
        let mut capture_tasks: Vec<(String, SourceType, String, Option<String>, Option<String>)> =
            Vec::new();

        for scene in &scenes {
            for item in &scene.items {
                // Visibilidade efetiva: um grupo oculto também desliga a captura dos membros.
                if !crate::scene_groups::effective_visible(scene, item) {
                    continue;
                }
                match item.source_type {
                    SourceType::ScreenCapture | SourceType::WindowCapture => {
                        if let Some(key) = capture_key_for_item(item) {
                            if active_keys.insert(key.clone()) {
                                capture_tasks.push((
                                    key,
                                    item.source_type,
                                    item.name.clone(),
                                    item.settings.capture_id.clone(),
                                    item.settings.capture_name.clone(),
                                ));
                            }
                        }
                    }
                    SourceType::ImageSource => {
                        if let Some(path) = item
                            .settings
                            .path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                        {
                            if let Some(key) = capture_key_for_item(item) {
                                active_keys.insert(key.clone());
                                if let std::collections::hash_map::Entry::Vacant(slot) =
                                    loaded_images.entry(key)
                                {
                                    if let Ok(fb) = capture::decode_image_file_bgra(path, ts_ms) {
                                        if let Ok(mut cm) = engine.capture.lock() {
                                            let _ = cm.push_full_frame(
                                                slot.key(),
                                                fb.width,
                                                fb.height,
                                                fb.bgra,
                                                ts_ms,
                                            );
                                            slot.insert(ts_ms);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // 1b. Fontes de arquivo (MediaSource), slideshow e texto: publicam quadros e áudio próprios.
        let media_targets: Vec<MediaTarget<'_>> = scenes
            .iter()
            .flat_map(|sc| sc.items.iter().map(move |it| (sc, it)))
            .filter(|(_, it)| {
                matches!(
                    it.source_type,
                    SourceType::MediaSource | SourceType::ImageSlideshow | SourceType::TextSource
                )
            })
            .map(|(sc, it)| MediaTarget {
                id: &it.id,
                source_type: it.source_type,
                settings: &it.settings,
                visible: crate::scene_groups::effective_visible(sc, it),
            })
            .collect();
        active_keys.extend(media.tick(&media_targets, &engine.capture, &engine.audio_mixer, ts_ms));
        // Fontes de texto: renderizam só quando o estilo ou o texto do arquivo mudam.
        let text_targets: Vec<TextTarget<'_>> = scenes
            .iter()
            .flat_map(|sc| sc.items.iter().map(move |it| (sc, it)))
            .filter(|(_, it)| it.source_type == SourceType::TextSource)
            .map(|(sc, it)| TextTarget {
                id: &it.id,
                settings: &it.settings,
                visible: crate::scene_groups::effective_visible(sc, it),
                file_text: media.text_for_item(&it.id),
            })
            .collect();
        active_keys.extend(text.tick(&text_targets, &engine.capture, ts_ms));

        // Fontes NDI: um receptor por item visível (quadros BGRA e áudio do runtime NDI).
        let has_ndi_items = scenes.iter().any(|sc| {
            sc.items
                .iter()
                .any(|it| it.source_type == SourceType::NdiSource)
        });
        let ndi_path = if has_ndi_items {
            engine.store.snapshot().ndi.runtime_path.clone()
        } else {
            None
        };
        let ndi_targets: Vec<crate::ndi::NdiSourceSpec> = scenes
            .iter()
            .flat_map(|sc| sc.items.iter().map(move |it| (sc, it)))
            .filter(|(sc, it)| {
                it.source_type == SourceType::NdiSource
                    && crate::scene_groups::effective_visible(sc, it)
            })
            .filter_map(|(_, it)| {
                let name = it
                    .settings
                    .extra
                    .get("ndiName")?
                    .as_str()?
                    .trim()
                    .to_string();
                if name.is_empty() {
                    return None;
                }
                Some(crate::ndi::NdiSourceSpec {
                    item_id: it.id.clone(),
                    source_name: name,
                    low_bandwidth: it
                        .settings
                        .extra
                        .get("lowBandwidth")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    audio_channel_id: it.settings.audio_channel_id.clone(),
                    runtime_path: ndi_path.clone(),
                })
            })
            .collect();
        active_keys.extend(ndi_sources.sync(&ndi_targets, &engine.capture, &engine.audio_mixer));

        // Quadros filtrados (um por item com filtros ativos) também sobrevivem ao prune.
        for scene in &scenes {
            for item in &scene.items {
                if crate::scene_groups::effective_visible(scene, item)
                    && crate::video_filters::has_item_filters(item)
                {
                    active_keys.insert(crate::video_filters::filtered_key(&item.id));
                }
            }
        }
        // Fontes de plugin WASM: quadros próprios, renderizados a cada tick do pump.
        if let Some(host) = crate::plugins::host_if_started() {
            host.reap_tripped();
        }
        for scene in &scenes {
            for item in &scene.items {
                if item.source_type != SourceType::PluginSource
                    || !crate::scene_groups::effective_visible(scene, item)
                {
                    continue;
                }
                let key = crate::plugins::source_capture_key(&item.id);
                active_keys.insert(key.clone());
                let Some(plugin_id) = item.settings.extra.get("pluginId").and_then(|v| v.as_str())
                else {
                    continue;
                };
                let kind = item
                    .settings
                    .extra
                    .get("sourceKind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let w = item.settings.width.unwrap_or(1920).clamp(16, 7680);
                let h = item.settings.height.unwrap_or(1080).clamp(16, 4320);
                let mut buf = Vec::new();
                if let Ok(true) =
                    crate::plugins::host().render_source(plugin_id, kind, w, h, ts_ms, &mut buf)
                {
                    if let Ok(mut cm) = engine.capture.lock() {
                        let _ = cm.publish_frame_copy(&key, w, h, &buf, ts_ms);
                    }
                }
            }
        }

        // Remove buffers antigos de fontes que saíram da cena
        if let Ok(mut cm) = engine.capture.lock() {
            cm.prune(&active_keys);
            loaded_images.retain(|k, _| active_keys.contains(k));
        }

        // 2. Captura nativa direta de cada tela / janela (sem popup e sem roubo de foco!)
        for (key, source_type, label, cap_id, cap_name) in &capture_tasks {
            let kind = if *source_type == SourceType::ScreenCapture {
                SourceKind::Screen
            } else {
                SourceKind::Window
            };
            if let Ok(mut cm) = engine.capture.lock() {
                cm.ensure_source(
                    key.clone(),
                    kind,
                    label.clone(),
                    cap_id.clone(),
                    cap_name.clone(),
                );
            }

            let resolved_id = engine
                .capture
                .lock()
                .ok()
                .and_then(|cm| cm.get_entry(key).and_then(|e| e.capture_id.clone()))
                .or_else(|| cap_id.clone());

            match parse_capture_target(*source_type, resolved_id.as_deref()) {
                Some(ParsedCaptureTarget::Screen(monitor_idx)) => {
                    // Tenta DXGI Zero-Copy no monitor 0 quando disponível, com fallback GDI limpo
                    let mut captured = None;
                    if monitor_idx == 0 {
                        if let Ok(mut gpu_cap) = engine.gpu_capture.lock() {
                            if let Ok(Some(fb)) = gpu_cap.poll_primary_cpu_frame(0, ts_ms) {
                                captured = Some(fb);
                            }
                        }
                    }
                    if captured.is_none() {
                        captured = capture::capture_screen_frame_bgra(monitor_idx, ts_ms);
                    }
                    if let Some(fb) = captured {
                        if let Ok(mut cm) = engine.capture.lock() {
                            let _ = cm.push_full_frame(key, fb.width, fb.height, fb.bgra, ts_ms);
                        }
                    }
                }
                Some(ParsedCaptureTarget::Window(hwnd)) => {
                    if !capture::is_window_handle_alive(hwnd) {
                        if let Ok(mut cm) = engine.capture.lock() {
                            cm.set_status(key, CaptureStatus::Missing);
                        }
                    } else if let Some(fb) = capture::capture_window_frame_bgra(hwnd, ts_ms) {
                        if let Ok(mut cm) = engine.capture.lock() {
                            let _ = cm.push_full_frame(key, fb.width, fb.height, fb.bgra, ts_ms);
                        }
                    }
                }
                None => {
                    if let Ok(mut cm) = engine.capture.lock() {
                        cm.set_status(key, CaptureStatus::Missing);
                    }
                }
            }
        }

        // 2b. Filtros de vídeo: cadeia CPU por item sobre o quadro de origem, publicada sob a chave filtrada.
        video_fx.begin_tick();
        for scene in &scenes {
            for item in &scene.items {
                if !crate::scene_groups::effective_visible(scene, item)
                    || !crate::video_filters::has_item_filters(item)
                {
                    continue;
                }
                let Some(src_key) = capture_key_for_item(item) else {
                    continue;
                };
                let out_key = crate::video_filters::filtered_key(&item.id);
                // Filtros embutidos (CPU) sob o lock de captura; filtros de plugin fora dele.
                let produced = match engine.capture.lock() {
                    Ok(cm) => match cm.get_frame(&src_key) {
                        Some(src) => video_fx.process(&item.id, &item.video_filters, src, ts_ms),
                        None => None,
                    },
                    Err(_) => None,
                };
                if let Some((w, h)) = produced {
                    let mut bytes = video_fx.output(&item.id).map(<[u8]>::to_vec);
                    if let (Some(buf), Some(host)) =
                        (bytes.as_mut(), crate::plugins::host_if_started())
                    {
                        // Erro de plugin já desativa o filtro; o quadro segue sem ele.
                        let _ = host.apply_video(&item.plugin_filters, w, h, buf);
                    }
                    if let Some(buf) = bytes {
                        if let Ok(mut cm) = engine.capture.lock() {
                            let _ = cm.publish_frame_copy(&out_key, w, h, &buf, ts_ms);
                        }
                    }
                }
            }
        }
        video_fx.end_tick();

        // Auto-recuperação periódica (a cada 3s) caso uma janela/jogo tenha sido reaberto
        if last_recovery_check.elapsed() >= Duration::from_secs(3) {
            last_recovery_check = Instant::now();
            let has_missing = engine
                .capture
                .lock()
                .map(|cm| {
                    capture_tasks
                        .iter()
                        .any(|(k, ..)| cm.status(k) == Some(CaptureStatus::Missing))
                })
                .unwrap_or(false);
            if has_missing {
                let avail = capture::list_capture_sources();
                if let Ok(mut cm) = engine.capture.lock() {
                    let _ = cm.poll_missing_recoveries(&avail, ts_ms);
                }
            }
        }

        // 3. Executa o compositor Rust (`wgpu` GPU ou fallback software) e publica prévias
        frame_seq = frame_seq.saturating_add(1);
        // Um quadro por canvas, dividido entre todas as saídas que o usam.
        let mut program_out: Option<(u32, u32, Bytes)> = None;
        let mut vertical_out: Option<(u32, u32, Bytes)> = None;
        let mut preview_out: Option<(u32, u32, Bytes)> = None;
        let (ndi_prog_on, ndi_prev_on) = engine
            .ndi_outputs
            .try_lock()
            .map(|o| o.flags())
            .unwrap_or((false, false));

        let vcam_req = engine.virtual_cam.lock().ok().and_then(|vc| {
            if vc.is_active() {
                Some(vc.status().orientation)
            } else {
                None
            }
        });

        let (stream_h, stream_v) = engine.stream_tap.wants_frames();
        // Gravação nativa: só o programa horizontal é gravado.
        let record_req = engine.recorder_tap.wants_frames();
        let need_program = stream_h
            || record_req
            || ndi_prog_on
            || vcam_req == Some(CanvasOrientation::Horizontal);
        let need_vertical = stream_v || vcam_req == Some(CanvasOrientation::Vertical);
        let need_preview = ndi_prev_on && studio_mode;
        if !(need_program || need_vertical || need_preview) {
            // Nenhuma saída ativa: os buffers de quadro voltam para o sistema.
            frame_pool.trim();
        }

        if let (Ok(cm), Ok(mut comp)) = (engine.capture.lock(), engine.compositor.lock()) {
            comp.tick(&cm, ts_ms, None);

            NativePreviewHub::publish_bgra(
                &previews.program_h,
                comp.preview_small_h.width,
                comp.preview_small_h.height,
                &comp.preview_small_h.bgra,
                frame_seq,
            );

            if comp.is_vertical_active() {
                NativePreviewHub::publish_bgra(
                    &previews.program_v,
                    comp.preview_small_v.width,
                    comp.preview_small_v.height,
                    &comp.preview_small_v.bgra,
                    frame_seq,
                );
            }

            if studio_mode {
                NativePreviewHub::publish_bgra(
                    &previews.studio_preview,
                    comp.preview.width,
                    comp.preview.height,
                    &comp.preview.bgra,
                    frame_seq,
                );
            }

            let share =
                |fb: &capture::FrameBuffer| Some((fb.width, fb.height, frame_pool.copy(&fb.bgra)));
            if need_program {
                program_out = share(&comp.program);
            }
            if need_vertical {
                vertical_out = share(&comp.vertical);
            }
            if need_preview {
                preview_out = share(&comp.preview);
            }
        }

        previews.seq.store(frame_seq, Ordering::Release);

        // 3b. Miniaturas de cenas (Multiview e projetores de cena), round-robin com orçamento por quadro.
        run_scene_thumbs(&engine, &previews, &mut scene_thumbs, frame_seq);

        // 4. Alimenta Câmera Virtual e Multistream nativo sem segurar lock do compositor
        // Gravação e transmissão primeiro: são as saídas em que um quadro atrasado aparece.
        if let Some((_, _, bgra)) = &program_out {
            if record_req {
                engine.recorder_tap.push_frame(bgra.clone());
            }
            if stream_h {
                engine
                    .stream_tap
                    .push_frame(CanvasOrientation::Horizontal, bgra);
            }
        }
        if let (true, Some((_, _, bgra))) = (stream_v, &vertical_out) {
            engine
                .stream_tap
                .push_frame(CanvasOrientation::Vertical, bgra);
        }
        let vcam_out = match vcam_req {
            Some(CanvasOrientation::Horizontal) => program_out.as_ref(),
            Some(CanvasOrientation::Vertical) => vertical_out.as_ref(),
            None => None,
        };
        if let Some((w, h, bgra)) = vcam_out {
            if let Ok(mut vc) = engine.virtual_cam.lock() {
                let _ = vc.push_frame_bgra(*w, *h, bgra);
            }
        }
        if ndi_prog_on || preview_out.is_some() {
            if let Ok(o) = engine.ndi_outputs.try_lock() {
                if let (true, Some((w, h, bgra))) = (ndi_prog_on, program_out) {
                    o.push_program(w, h, fps, bgra);
                }
                if let Some((w, h, bgra)) = preview_out {
                    o.push_preview(w, h, fps, bgra);
                }
            }
        }

        if let Some(wait) = pacer.next_wait(Instant::now(), frame_interval) {
            std::thread::sleep(wait);
        }
    }
    ndi_sources.stop_all();
}

/// Ritmo do laço de composição, por prazo absoluto.
///
/// Dormir `intervalo - tempo gasto` soma, a cada quadro, o quanto o sistema demora a acordar a
/// thread: a 60 fps isso virava ~57 quadros por segundo e o FFmpeg repetia os que faltavam (engasgo
/// visível em movimento). Com um prazo fixo por quadro, o atraso de um é descontado do próximo.
struct FramePacer {
    deadline: Instant,
}

impl FramePacer {
    fn new(now: Instant) -> Self {
        Self { deadline: now }
    }

    /// Quanto dormir até o próximo quadro (`None` = já está na hora).
    fn next_wait(&mut self, now: Instant, interval: Duration) -> Option<Duration> {
        self.deadline += interval;
        // Mais de um quadro atrasado: recomeça daqui em vez de disparar quadros em rajada.
        if now > self.deadline + interval {
            self.deadline = now;
        }
        self.deadline
            .checked_duration_since(now)
            .filter(|d| !d.is_zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_capture_target_screen_and_window() {
        assert_eq!(
            parse_capture_target(SourceType::ScreenCapture, Some("screen:1:0")),
            Some(ParsedCaptureTarget::Screen(1))
        );
        assert_eq!(
            parse_capture_target(SourceType::ScreenCapture, None),
            Some(ParsedCaptureTarget::Screen(0))
        );
        assert_eq!(
            parse_capture_target(SourceType::WindowCapture, Some("window:424242:0")),
            Some(ParsedCaptureTarget::Window(424242))
        );
        assert_eq!(parse_capture_target(SourceType::WindowCapture, None), None);
    }

    #[test]
    fn test_preview_hub_publishes_rgba_from_bgra() {
        let hub = NativePreviewHub::new();
        // 2x1 pixels BGRA: (B=10, G=20, R=30, A=255), (B=40, G=50, R=60, A=255)
        let bgra = vec![10, 20, 30, 255, 40, 50, 60, 255];
        NativePreviewHub::publish_bgra(&hub.program_h, 2, 1, &bgra, 7);
        let snap = hub.program_h.lock().unwrap().clone().unwrap();
        assert_eq!(snap.seq, 7);
        assert_eq!(snap.rgba, vec![30, 20, 10, 255, 60, 50, 40, 255]);
    }
}

#[cfg(test)]
mod scene_thumb_tests {
    use super::*;
    use crate::protocol::{SceneItem, SourceSettings, SourceTransform};

    fn scene_with_capture(id: &str) -> Scene {
        let full = SourceTransform {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            ..Default::default()
        };
        let cap = SceneItem {
            id: format!("{id}-cap"),
            source_id: format!("{id}-cap"),
            name: "Tela".to_string(),
            source_type: SourceType::ScreenCapture,
            visible: true,
            show_on_horizontal: true,
            transform: full.clone(),
            settings: SourceSettings {
                capture_id: Some("screen:0:0".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let color = SceneItem {
            id: format!("{id}-color"),
            source_id: format!("{id}-color"),
            name: "Cor".to_string(),
            source_type: SourceType::ColorSource,
            visible: true,
            show_on_horizontal: true,
            transform: SourceTransform {
                x: 0.1,
                y: 0.1,
                width: 0.4,
                height: 0.3,
                z_index: 1,
                ..Default::default()
            },
            settings: SourceSettings {
                color: Some("#ff8040".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        Scene {
            id: id.to_string(),
            name: id.to_string(),
            items: vec![cap, color],
            ..Default::default()
        }
    }

    /// Dezesseis cenas, cada uma com captura de tela 1080p e uma cor; o orçamento divide o trabalho por quadro.
    /// Com a ocupação padrão, o tempo gasto em miniaturas fica perto de 5% do tempo de relógio,
    /// por mais cara que seja cada composição.
    #[test]
    fn scene_thumbs_respect_duty_cycle() {
        let (w, h) = (1920u32, 1080u32);
        let mut cm = CaptureManager::new(30);
        let key = CaptureManager::display_key(Some("screen:0:0"), None);
        cm.ensure_source(
            key.clone(),
            SourceKind::Screen,
            "Tela".to_string(),
            Some("screen:0:0".to_string()),
            None,
        );
        cm.push_full_frame(&key, w, h, vec![90u8; (w * h * 4) as usize], 1)
            .expect("quadro de captura");
        let mut library = SceneLibrary::new();
        let mut requests = Vec::new();
        for i in 0..8 {
            let scene = scene_with_capture(&format!("d{i}"));
            requests.push(SceneThumbRequest {
                key: format!("mv:{}", scene.id),
                scene_id: scene.id.clone(),
                width: 320,
                height: 180,
                interval: Duration::ZERO,
            });
            library.insert(scene.id.clone(), scene);
        }
        let studio = crate::protocol::StudioCompositorSettings::default();
        let mut r = SceneThumbRenderer::new();
        // Relógio simulado de 2 s em passos de 16 ms; o custo real de cada chamada é somado.
        let base = Instant::now();
        let mut spent = Duration::ZERO;
        let mut renders = 0usize;
        let wall = Duration::from_secs(2);
        let mut t = Duration::ZERO;
        while t < wall {
            let started = Instant::now();
            renders += r
                .tick(
                    &requests,
                    &library,
                    &cm,
                    &studio,
                    base + t,
                    SCENE_THUMB_BUDGET,
                )
                .len();
            let cost = started.elapsed();
            spent += cost;
            // O relógio avança pelo passo do pump ou pelo custo, o que for maior.
            t += cost.max(Duration::from_millis(16));
        }
        assert!(renders >= 1, "nenhuma miniatura composta");
        let share = spent.as_secs_f64() / t.as_secs_f64();
        assert!(
            share <= f64::from(SCENE_THUMB_DUTY) * 2.0,
            "miniaturas ocuparam {:.1}% do tempo",
            share * 100.0
        );
    }

    #[test]
    fn scene_thumbs_round_robin_within_budget_and_report_cost() {
        let (w, h) = (1920u32, 1080u32);
        let mut cm = CaptureManager::new(30);
        let key = CaptureManager::display_key(Some("screen:0:0"), None);
        cm.ensure_source(
            key.clone(),
            SourceKind::Screen,
            "Tela".to_string(),
            Some("screen:0:0".to_string()),
            None,
        );
        cm.push_full_frame(&key, w, h, vec![90u8; (w * h * 4) as usize], 1)
            .expect("quadro de captura");

        let mut library = SceneLibrary::new();
        let mut requests = Vec::new();
        for i in 0..16 {
            let scene = scene_with_capture(&format!("s{i}"));
            requests.push(SceneThumbRequest {
                key: format!("mv:{}", scene.id),
                scene_id: scene.id.clone(),
                width: 320,
                height: 180,
                interval: Duration::from_millis(250),
            });
            library.insert(scene.id.clone(), scene);
        }
        let studio = crate::protocol::StudioCompositorSettings::default();
        let base = Instant::now();

        // Orçamento zero: uma miniatura por quadro, e as 16 saem em rodízio sem repetição.
        // Ocupação 100% para isolar o rodízio (o limite de ocupação tem teste próprio).
        let mut r = SceneThumbRenderer::new().with_duty(1.0);
        let mut seen = HashSet::new();
        for tick in 0..16u64 {
            let now = base + Duration::from_millis(tick);
            let done = r.tick(&requests, &library, &cm, &studio, now, Duration::ZERO);
            assert_eq!(done.len(), 1, "quadro {tick}: {done:?}");
            seen.extend(done);
        }
        assert_eq!(seen.len(), 16);
        assert!(r
            .frame("mv:s0")
            .is_some_and(|f| f.width == 320 && f.height == 180));
        // Nada vencido antes do intervalo.
        let early = base + Duration::from_millis(20);
        assert!(r
            .tick(&requests, &library, &cm, &studio, early, SCENE_THUMB_BUDGET)
            .is_empty());

        // Medição com o orçamento real do pump (2 ms por quadro), a cada 16 ms, em regime.
        let mut worst = Duration::ZERO;
        let mut total = Duration::ZERO;
        let mut rendered_total = 0usize;
        let ticks = 60u64;
        for t in 0..ticks {
            let now = base + Duration::from_secs(1) + Duration::from_millis(16 * t);
            let started = Instant::now();
            rendered_total += r
                .tick(&requests, &library, &cm, &studio, now, SCENE_THUMB_BUDGET)
                .len();
            let spent = started.elapsed();
            worst = worst.max(spent);
            total += spent;
        }
        eprintln!(
            "miniaturas 16 cenas @1080p (build de teste): média {:?}/quadro, pior {:?}, {} composições em {} quadros",
            total / ticks as u32,
            worst,
            rendered_total,
            ticks
        );
        assert!(rendered_total > 0);
    }

    #[test]
    fn pacer_discounts_late_wakeups_and_does_not_burst_after_a_stall() {
        let interval = Duration::from_millis(16);
        let start = Instant::now();
        let mut pacer = FramePacer::new(start);
        let mut now = start;
        // Cada quadro gasta 5 ms e o sistema acorda a thread 1 ms atrasada.
        for _ in 0..100 {
            now += Duration::from_millis(5);
            if let Some(wait) = pacer.next_wait(now, interval) {
                now += wait + Duration::from_millis(1);
            }
        }
        let drift = now - start;
        assert!(
            drift <= interval * 100 + Duration::from_millis(1),
            "100 quadros levaram {drift:?}: o atraso acumulou"
        );

        // Travou 1 s: volta ao ritmo normal, sem disparar 60 quadros seguidos.
        now += Duration::from_secs(1);
        assert_eq!(pacer.next_wait(now, interval), None);
        assert_eq!(pacer.next_wait(now, interval), Some(interval));
    }
}

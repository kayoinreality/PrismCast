//! Importador de coleções de cena e perfis do OBS Studio ("Importar do OBS" em um clique).
//!
//! Lê apenas os arquivos que o OBS grava em disco, sem código do OBS:
//! - `basic/scenes/<Coleção>.json`: fontes, cenas (com grupos), filtros, áudio e transições;
//! - `basic/profiles/<Perfil>/basic.ini` (INI) mais `streamEncoder.json`, `recordEncoder.json`
//!   e `service.json` (destino RTMP e chave de transmissão).
//!
//! As funções de conversão são puras (recebem `serde_json::Value` e devolvem estruturas do
//! PrismCast). Só `build_plan` e `scan_root` tocam o disco. Tudo que não tem equivalente no
//! PrismCast vira um aviso em `warnings`; nada disso interrompe a importação.
//!
//! Convenções do OBS usadas aqui (documentadas pelo próprio formato do arquivo):
//! - posições e tamanhos ficam em pixels do canvas base; o PrismCast usa frações `0..1`;
//! - `items` de uma cena vão do topo para o fundo (índice 0 = frente);
//! - `align` é máscara de bits (esquerda 1, direita 2, topo 4, base 8; 0 = centro);
//! - `bounds_type`: 0 nenhum, 1 esticar, 2 caber, 3 cobrir, 4 largura, 5 altura, 6 só reduzir;
//! - `volume` é linear (1.0 = 0 dB); `sync` em nanossegundos; `balance` `0..1` (0.5 = centro).

use crate::protocol::{
    AudioChannel, AudioChannelKind, AudioFilters, AudioMonitorMode, BlendMode, ChannelLayout,
    ColorRange, ColorSpace, Destination, EncoderCodec, EncoderKind, EncoderPreset, EncoderProfile,
    EncoderSettings, PlatformId, RateControl, RecordingFormat, ScaleFilter, Scene, SceneGroup,
    SceneItem, SourceSettings, SourceTransform, SourceType, TransitionType, VideoFilter,
    VideoFilterKind, MIN_DB,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Sonda o tamanho real de uma imagem (largura, altura) sem decodificá-la inteira.
pub type ImageProbe<'a> = &'a dyn Fn(&str) -> Option<(u32, u32)>;

fn default_probe(path: &str) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok()
}

// ------------------------------------------------------------------ Localização e listagem

/// Pastas de configuração do OBS que existem nesta máquina.
pub fn find_obs_config_dirs() -> Vec<PathBuf> {
    find_obs_config_dirs_in(dirs::config_dir(), dirs::home_dir())
}

/// Versão testável de [`find_obs_config_dirs`]: recebe as bases em vez de lê-las do sistema.
/// Cobre Windows (`%APPDATA%`), Linux (`~/.config`), macOS e Flatpak.
pub fn find_obs_config_dirs_in(config: Option<PathBuf>, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(c) = config {
        candidates.push(c.join("obs-studio"));
    }
    if let Some(h) = home {
        candidates.push(h.join("Library/Application Support/obs-studio"));
        candidates.push(h.join(".var/app/com.obsproject.Studio/config/obs-studio"));
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for c in candidates {
        if c.is_dir() && !found.contains(&c) {
            found.push(c);
        }
    }
    found
}

/// Pasta `basic` de uma instalação. Aceita a pasta `obs-studio`, a própria `basic` ou
/// qualquer pasta que contenha `scenes/` ou `profiles/` (quando o usuário escolhe a pasta).
pub fn basic_dir(root: &Path) -> PathBuf {
    let nested = root.join("basic");
    if nested.join("scenes").is_dir() || nested.join("profiles").is_dir() {
        nested
    } else {
        root.to_path_buf()
    }
}

/// Uma instalação escaneada: nomes de coleções e de perfis disponíveis.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScanEntry {
    pub path: String,
    pub collections: Vec<String>,
    pub profiles: Vec<String>,
}

/// Lista as coleções (`scenes/*.json`) e os perfis (`profiles/*/basic.ini`) de uma pasta.
pub fn scan_root(root: &Path) -> ScanEntry {
    let basic = basic_dir(root);
    let mut collections: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(basic.join("scenes")) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("json"))
            {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    collections.push(stem.to_string());
                }
            }
        }
    }
    let mut profiles: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(basic.join("profiles")) {
        for e in entries.flatten() {
            let p = e.path();
            if p.join("basic.ini").is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    profiles.push(name.to_string());
                }
            }
        }
    }
    collections.sort();
    profiles.sort();
    ScanEntry {
        path: root.to_string_lossy().into_owned(),
        collections,
        profiles,
    }
}

/// Nome de arquivo/pasta vindo da UI: sem separadores nem `..`, para não sair da pasta do OBS.
fn safe_name(name: &str) -> Result<&str, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        Err(format!("Nome inválido: '{name}'."))
    } else {
        Ok(name)
    }
}

fn read_json_file(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("Não foi possível ler {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("JSON inválido em {}: {e}", path.display()))
}

fn read_json_opt(path: &Path) -> Option<Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

// ------------------------------------------------------------------ Helpers de leitura

fn st<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k)?.as_f64()
}

fn int(v: &Value, k: &str) -> Option<i64> {
    let x = v.get(k)?;
    x.as_i64().or_else(|| x.as_f64().map(|f| f as i64))
}

fn flag(v: &Value, k: &str) -> Option<bool> {
    v.get(k)?.as_bool()
}

fn items_of<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Cor do OBS (`0xAABBGGRR` como inteiro) para `#rrggbb`.
pub fn abgr_to_hex(value: i64) -> String {
    let u = value as u32;
    format!(
        "#{:02x}{:02x}{:02x}",
        u & 0xFF,
        (u >> 8) & 0xFF,
        (u >> 16) & 0xFF
    )
}

fn blend_of(s: &str) -> BlendMode {
    match s {
        "additive" => BlendMode::Additive,
        "subtract" => BlendMode::Subtract,
        "screen" => BlendMode::Screen,
        "multiply" => BlendMode::Multiply,
        "lighten" => BlendMode::Lighten,
        "darken" => BlendMode::Darken,
        _ => BlendMode::Normal,
    }
}

/// Tipo de fonte visual do PrismCast para um `id` do OBS. `None` = não é visual (ou não suportado).
pub fn source_type_of(id: &str) -> Option<SourceType> {
    Some(match id {
        "monitor_capture" | "xshm_input" | "pipewire-desktop-capture-source" | "screen_capture" => {
            SourceType::ScreenCapture
        }
        "window_capture" | "xcomposite_input" | "pipewire-window-capture-source" => {
            SourceType::WindowCapture
        }
        "dshow_input" | "v4l2_input" | "av_capture_input" => SourceType::CameraInput,
        "image_source" => SourceType::ImageSource,
        "color_source" | "color_source_v2" | "color_source_v3" => SourceType::ColorSource,
        "text_gdiplus" | "text_gdiplus_v2" | "text_gdiplus_v3" | "text_ft2_source"
        | "text_ft2_source_v2" => SourceType::TextSource,
        "browser_source" => SourceType::BrowserSource,
        "ffmpeg_source" => SourceType::MediaSource,
        "slideshow" | "slideshow_v2" => SourceType::ImageSlideshow,
        "scene" => SourceType::SceneSource,
        _ => return None,
    })
}

/// Canal de áudio do PrismCast para um `id` de fonte de áudio do OBS.
pub fn audio_kind_of(id: &str) -> Option<AudioChannelKind> {
    Some(match id {
        "wasapi_input_capture"
        | "pulse_input_capture"
        | "coreaudio_input_capture"
        | "alsa_input_capture" => AudioChannelKind::Mic,
        "wasapi_output_capture"
        | "pulse_output_capture"
        | "coreaudio_output_capture"
        | "jack_output_capture" => AudioChannelKind::Desktop,
        "wasapi_process_output_capture" | "application_audio_capture" => AudioChannelKind::App,
        _ => return None,
    })
}

fn transition_of(id: &str) -> Option<TransitionType> {
    Some(match id {
        "cut_transition" => TransitionType::Cut,
        "fade_transition" => TransitionType::Fade,
        "fade_to_color_transition" => TransitionType::FadeToBlack,
        "slide_transition" | "swipe_transition" | "move_transition" => TransitionType::Slide,
        "obs_stinger_transition" => TransitionType::Stinger,
        "wipe_transition" => TransitionType::LumaWipe,
        _ => return None,
    })
}

// ------------------------------------------------------------------ Coleção de cenas

/// Resultado da conversão de uma coleção de cenas.
#[derive(Debug, Clone, Default)]
pub struct CollectionImport {
    pub scenes: Vec<Scene>,
    /// Quantidade de grupos (`group`) encontrados, em todas as cenas.
    pub groups: usize,
    /// Itens de cena criados (inclui os de dentro de grupos).
    pub items: usize,
    /// Filtros de vídeo importados (soma por item).
    pub filters: usize,
    pub audio_channels: Vec<AudioChannel>,
    /// Transições distintas definidas no OBS, já mapeadas.
    pub transitions: Vec<TransitionType>,
    /// Transição atual do OBS, se mapeável.
    pub transition_type: Option<TransitionType>,
    pub transition_duration_ms: Option<u32>,
    /// Id da cena que estava no programa no OBS.
    pub current_scene_id: Option<String>,
    pub warnings: Vec<String>,
}

/// Converte uma coleção do OBS. `base` é o canvas base `(largura, altura)` do perfil (ou do
/// PrismCast, se nenhum perfil for importado), usado para normalizar posições. Imagens têm o
/// tamanho lido do cabeçalho do arquivo.
pub fn import_collection(json: &Value, base: (u32, u32)) -> CollectionImport {
    import_collection_with(json, base, &default_probe)
}

/// Igual a [`import_collection`], com a sonda de imagem injetável (testes).
pub fn import_collection_with(
    json: &Value,
    base: (u32, u32),
    probe: ImageProbe<'_>,
) -> CollectionImport {
    let mut imp = Importer::new(json, (base.0.max(1) as f64, base.1.max(1) as f64), probe);
    imp.index_sources();
    imp.build_audio();

    // Cenas: ids primeiro (cena dentro de cena referencia outra cena pelo nome).
    let scene_srcs: Vec<(usize, &Value)> = imp
        .sources
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| st(s, "id") == Some("scene"))
        .collect();
    for (idx, src) in &scene_srcs {
        let name = st(src, "name").unwrap_or("Cena").to_string();
        let id = format!("scene-{}", imp.keys[*idx]);
        imp.scene_ids.insert(name, id);
    }

    let mut scenes: Vec<Scene> = Vec::new();
    for (_, src) in scene_srcs {
        let name = st(src, "name").unwrap_or("Cena").to_string();
        let id = imp.scene_ids[&name].clone();
        let list = items_of(src.get("settings").unwrap_or(&Value::Null), "items");
        let mut items = Vec::new();
        let mut groups = Vec::new();
        imp.build_items(list, None, &mut items, &mut groups);
        scenes.push(Scene {
            id,
            name,
            items,
            created_at: 0,
            transition_override: None,
            groups,
        });
    }
    // Ordem das cenas: `scene_order` do OBS; o que não estiver lá vai para o fim.
    let order: Vec<&str> = items_of(json, "scene_order")
        .iter()
        .filter_map(|o| st(o, "name"))
        .collect();
    scenes.sort_by_key(|s| {
        order
            .iter()
            .position(|n| *n == s.name)
            .unwrap_or(usize::MAX)
    });

    // Transições.
    let mut transitions: Vec<TransitionType> = Vec::new();
    let mut current_transition: Option<TransitionType> = None;
    let current_name = st(json, "current_transition");
    for t in items_of(json, "transitions") {
        let tid = st(t, "id").unwrap_or("");
        match transition_of(tid) {
            Some(tt) => {
                if !transitions.contains(&tt) {
                    transitions.push(tt);
                }
                if current_name.is_some() && st(t, "name") == current_name {
                    current_transition = Some(tt);
                }
            }
            None => imp.warn(format!(
                "transição '{}' ({tid}) não suportada; o PrismCast usa a transição padrão.",
                st(t, "name").unwrap_or("?")
            )),
        }
    }
    if current_name.is_some() && current_transition.is_none() {
        imp.warn("a transição atual do OBS não foi encontrada na coleção.".to_string());
    }

    let current_scene_id = st(json, "current_program_scene")
        .or_else(|| st(json, "current_scene"))
        .and_then(|n| imp.scene_ids.get(n).cloned());

    let total_items: usize = scenes.iter().map(|s| s.items.len()).sum();
    let groups: usize = scenes.iter().map(|s| s.groups.len()).sum();
    let filters: usize = scenes
        .iter()
        .flat_map(|s| s.items.iter())
        .map(|i| i.video_filters.len())
        .sum();

    if imp.uses_vertical {
        imp.warn(
            "posições da orientação vertical foram copiadas da horizontal; revise no Estúdio."
                .to_string(),
        );
    }

    CollectionImport {
        scenes,
        groups,
        items: total_items,
        filters,
        audio_channels: imp.audio,
        transitions,
        transition_type: current_transition,
        transition_duration_ms: int(json, "transition_duration")
            .map(|v| v.clamp(50, 10_000) as u32),
        current_scene_id,
        warnings: imp.warnings,
    }
}

struct Importer<'a> {
    json: &'a Value,
    base: (f64, f64),
    probe: ImageProbe<'a>,
    /// Todas as fontes do arquivo, na ordem original.
    sources: Vec<&'a Value>,
    /// Chave estável de cada fonte: uuid quando existe, senão o nome.
    keys: Vec<String>,
    /// Busca por uuid e por nome (cenas antigas referenciam pelo nome).
    by_key: HashMap<String, usize>,
    /// Nome da cena -> id no PrismCast.
    scene_ids: HashMap<String, String>,
    /// Índice da fonte de áudio -> id do canal criado.
    audio_ids: HashMap<usize, String>,
    audio: Vec<AudioChannel>,
    warnings: Vec<String>,
    uses_vertical: bool,
}

impl<'a> Importer<'a> {
    fn new(json: &'a Value, base: (f64, f64), probe: ImageProbe<'a>) -> Self {
        Self {
            json,
            base,
            probe,
            sources: Vec::new(),
            keys: Vec::new(),
            by_key: HashMap::new(),
            scene_ids: HashMap::new(),
            audio_ids: HashMap::new(),
            audio: Vec::new(),
            warnings: Vec::new(),
            uses_vertical: false,
        }
    }

    /// Aviso sem duplicatas (o mesmo filtro aparece em vários itens).
    fn warn(&mut self, msg: String) {
        if !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }

    fn index_sources(&mut self) {
        let srcs: &'a [Value] = items_of(self.json, "sources");
        for src in srcs {
            let idx = self.sources.len();
            let key = st(src, "uuid")
                .map(str::to_string)
                .unwrap_or_else(|| st(src, "name").unwrap_or("fonte").to_string());
            if let Some(u) = st(src, "uuid") {
                self.by_key.insert(u.to_string(), idx);
            }
            if let Some(n) = st(src, "name") {
                self.by_key.entry(n.to_string()).or_insert(idx);
            }
            self.sources.push(src);
            self.keys.push(key);
        }
    }

    /// Localiza a fonte de um item de cena (`source_uuid`, senão `name`).
    fn source_of(&self, item: &Value) -> Option<usize> {
        st(item, "source_uuid")
            .and_then(|u| self.by_key.get(u).copied())
            .or_else(|| st(item, "name").and_then(|n| self.by_key.get(n).copied()))
    }

    fn src_id(&self, idx: usize) -> String {
        format!("src-{}", self.keys[idx])
    }

    /// Converte cada fonte de áudio (e a fonte de mídia, que tem áudio) em um canal.
    fn build_audio(&mut self) {
        for idx in 0..self.sources.len() {
            let src = self.sources[idx];
            let id = st(src, "id").unwrap_or("");
            let kind = match audio_kind_of(id) {
                Some(k) => k,
                None if id == "ffmpeg_source" => AudioChannelKind::Media,
                None => continue,
            };
            let name = st(src, "name").unwrap_or(id).to_string();
            let settings = src.get("settings").cloned().unwrap_or(Value::Null);
            let mut ch = AudioChannel {
                id: format!("aud-{}", self.keys[idx]),
                kind,
                name: name.clone(),
                filters: AudioFilters::default_for(kind),
                ..Default::default()
            };
            if matches!(kind, AudioChannelKind::Desktop | AudioChannelKind::Mic) {
                ch.device_id = st(&settings, "device_id")
                    .filter(|d| !d.is_empty() && *d != "default")
                    .map(str::to_string);
            }
            if kind == AudioChannelKind::App {
                ch.app_exe = st(&settings, "window")
                    .and_then(|w| w.rsplit(':').next())
                    .filter(|e| !e.is_empty())
                    .map(str::to_string);
            }
            fill_audio_common(&mut ch, src);
            for f in items_of(src, "filters") {
                let fid = st(f, "id").unwrap_or("");
                if fid == "gain_filter" {
                    let db = num(f.get("settings").unwrap_or(&Value::Null), "db").unwrap_or(0.0);
                    ch.filters.gain_db = db.clamp(-30.0, 30.0) as f32;
                } else {
                    self.warn(format!(
                        "filtro de áudio '{}' ({fid}) de '{name}' não importado; ajuste no Estúdio.",
                        st(f, "name").unwrap_or("?")
                    ));
                }
            }
            self.audio_ids.insert(idx, ch.id.clone());
            self.audio.push(ch);
        }
    }

    /// Converte os itens de uma cena (ou de um grupo). `group` é o id do grupo, se houver.
    fn build_items(
        &mut self,
        list: &'a [Value],
        group: Option<&str>,
        out: &mut Vec<SceneItem>,
        groups: &mut Vec<SceneGroup>,
    ) {
        let n = list.len();
        for (i, item) in list.iter().enumerate() {
            let z = (n - 1 - i) as i32;
            let Some(idx) = self.source_of(item) else {
                let name = st(item, "name").unwrap_or("?");
                self.warn(format!("item '{name}' sem fonte correspondente; ignorado."));
                continue;
            };
            let src = self.sources[idx];
            let id = st(src, "id").unwrap_or("");

            if id == "group" {
                let gid = format!("grp-{}", Uuid::new_v4());
                groups.push(SceneGroup {
                    id: gid.clone(),
                    name: st(src, "name").unwrap_or("Grupo").to_string(),
                    visible: flag(item, "visible").unwrap_or(true),
                    locked: flag(item, "locked").unwrap_or(false),
                    collapsed: false,
                });
                let children = items_of(src.get("settings").unwrap_or(&Value::Null), "items");
                let mut sub_groups = Vec::new();
                self.build_items(children, Some(&gid), out, &mut sub_groups);
                groups.append(&mut sub_groups);
                continue;
            }
            if audio_kind_of(id).is_some() {
                // Fonte de áudio pura não é item visual: já virou canal de áudio.
                continue;
            }
            let Some(mut scene_item) = self.make_item(idx, item, z) else {
                continue;
            };
            scene_item.group_id = group.map(str::to_string);
            out.push(scene_item);
        }
    }

    /// Cria um item visual a partir da fonte `idx` e da posição `item` na cena.
    fn make_item(&mut self, idx: usize, item: &Value, z: i32) -> Option<SceneItem> {
        let src = self.sources[idx];
        let id = st(src, "id").unwrap_or("");
        let name = st(src, "name").unwrap_or(id).to_string();
        let Some(stype) = source_type_of(id) else {
            self.warn(format!(
                "fonte '{name}' (tipo {id}) não é suportada e foi ignorada."
            ));
            return None;
        };
        let settings_json = src.get("settings").cloned().unwrap_or(Value::Null);

        let mut settings = SourceSettings::default();
        let native = self.native_size(stype, &name, &settings_json);
        let placed = place_item(item, native, self.base);
        let transform = SourceTransform {
            x: placed.x as f32,
            y: placed.y as f32,
            width: placed.w as f32,
            height: placed.h as f32,
            z_index: z,
            crop_left: crop_opt(placed.crop[0]),
            crop_top: crop_opt(placed.crop[1]),
            crop_right: crop_opt(placed.crop[2]),
            crop_bottom: crop_opt(placed.crop[3]),
            flip_x: placed.flip_x,
            flip_y: placed.flip_y,
            opacity: 1.0,
            rotation_deg: placed.rotation as f32,
            blend_mode: blend_of(st(item, "blend_type").unwrap_or("normal")),
        };
        if placed.bounds_stretch {
            self.warn(format!(
                "'{name}' usa bounds 'esticar': o PrismCast mantém a proporção; ajuste no Estúdio."
            ));
        }
        if placed.bounds_cover {
            self.warn(format!(
                "'{name}' usa bounds 'cobrir': o PrismCast mostra a imagem inteira (caber); ajuste no Estúdio."
            ));
        }
        self.uses_vertical = true;

        self.configure(stype, &name, id, &settings_json, &mut settings, idx);

        let video_filters: Vec<VideoFilter> = items_of(src, "filters")
            .iter()
            .filter_map(|f| self.map_filter(f, &name))
            .collect();

        Some(SceneItem {
            id: format!("item-{}", Uuid::new_v4()),
            source_id: self.src_id(idx),
            name,
            source_type: stype,
            visible: flag(item, "visible").unwrap_or(true),
            locked: flag(item, "locked").unwrap_or(false),
            transform: transform.clone(),
            vertical_transform: transform,
            show_on_horizontal: true,
            show_on_vertical: true,
            settings,
            video_filters,
            group_id: None,
            plugin_filters: Vec::new(),
        })
    }

    /// Tamanho nativo `(largura, altura)` da fonte, em pixels. Sem leitura confiável, assume o
    /// canvas base e avisa.
    fn native_size(&mut self, stype: SourceType, name: &str, s: &Value) -> (f64, f64) {
        let base = self.base;
        match stype {
            SourceType::ImageSource => {
                let path = st(s, "file").unwrap_or("");
                match (self.probe)(path) {
                    Some((w, h)) => (w as f64, h as f64),
                    None => {
                        self.warn(format!(
                            "imagem '{name}': tamanho real não lido; assumido o canvas base."
                        ));
                        base
                    }
                }
            }
            SourceType::ColorSource | SourceType::BrowserSource => (
                num(s, "width").unwrap_or(base.0),
                num(s, "height").unwrap_or(base.1),
            ),
            SourceType::ScreenCapture | SourceType::WindowCapture => {
                self.warn(format!(
                    "captura '{name}': tamanho nativo assumido igual ao canvas base; ajuste se necessário."
                ));
                base
            }
            SourceType::TextSource => {
                self.warn(format!(
                    "texto '{name}': tamanho estimado pelo canvas base; ajuste no Estúdio."
                ));
                base
            }
            _ => base,
        }
    }

    /// Preenche `settings` (e `extra`) conforme o tipo da fonte.
    fn configure(
        &mut self,
        stype: SourceType,
        name: &str,
        id: &str,
        s: &Value,
        out: &mut SourceSettings,
        idx: usize,
    ) {
        match stype {
            SourceType::ScreenCapture => {
                out.capture_name = Some(name.to_string());
                self.warn(format!(
                    "captura de tela '{name}': selecione a tela de novo no Estúdio (a seleção do OBS não é portável)."
                ));
            }
            SourceType::WindowCapture => {
                let title = st(s, "window")
                    .and_then(|w| w.split(':').next())
                    .filter(|t| !t.is_empty())
                    .unwrap_or(name);
                out.capture_name = Some(title.to_string());
                self.warn(format!(
                    "captura de janela '{name}': selecione a janela de novo no Estúdio."
                ));
            }
            SourceType::CameraInput => {
                out.device_label = Some(name.to_string());
                self.warn(format!(
                    "câmera '{name}': o dispositivo não é portável; selecione-o de novo no Estúdio."
                ));
            }
            SourceType::ImageSource => match st(s, "file").filter(|p| !p.is_empty()) {
                Some(p) => out.path = Some(p.to_string()),
                None => self.warn(format!("imagem '{name}' sem arquivo.")),
            },
            SourceType::ColorSource => {
                let argb = int(s, "color").unwrap_or(0xFF00_0000u32 as i64);
                out.color = Some(abgr_to_hex(argb));
                out.width = num(s, "width").map(|v| v as u32);
                out.height = num(s, "height").map(|v| v as u32);
            }
            SourceType::TextSource => self.configure_text(name, id, s, out),
            SourceType::BrowserSource => {
                out.url = st(s, "url").map(str::to_string);
                out.width = num(s, "width").map(|v| v as u32);
                out.height = num(s, "height").map(|v| v as u32);
                out.fps = Some(num(s, "fps").unwrap_or(30.0) as u32);
            }
            SourceType::MediaSource => {
                let local = flag(s, "is_local_file").unwrap_or(true);
                let file = st(s, "local_file").filter(|p| !p.is_empty());
                let playlist: Vec<String> = items_of(s, "playlist")
                    .iter()
                    .filter_map(|e| st(e, "value").map(str::to_string))
                    .collect();
                if local {
                    out.path = file.map(str::to_string);
                }
                if out.path.is_none() {
                    out.path = playlist.first().cloned();
                }
                if !local {
                    if let Some(url) = st(s, "input").filter(|u| !u.is_empty()) {
                        self.warn(format!(
                            "mídia '{name}' usa URL ({url}); o PrismCast importa apenas arquivos locais."
                        ));
                    }
                }
                if playlist.len() > 1 {
                    out.extra.insert("playlist".into(), json!(playlist));
                }
                out.extra
                    .insert("loop".into(), json!(flag(s, "looping").unwrap_or(false)));
                out.extra.insert(
                    "closeWhenInactive".into(),
                    json!(flag(s, "close_when_inactive").unwrap_or(false)),
                );
                out.restart_on_show = Some(flag(s, "restart_on_activate").unwrap_or(false));
                out.audio_channel_id = self.audio_ids.get(&idx).cloned();
            }
            SourceType::ImageSlideshow => {
                let files: Vec<String> = items_of(s, "files")
                    .iter()
                    .filter_map(|e| st(e, "value").map(str::to_string))
                    .collect();
                if !files.is_empty() {
                    out.extra.insert("playlist".into(), json!(files));
                }
                let slide_ms = num(s, "slide_time").unwrap_or(8000.0).max(300.0) as u64;
                out.extra.insert("slideDurationMs".into(), json!(slide_ms));
                out.extra.insert(
                    "random".into(),
                    json!(flag(s, "randomize").unwrap_or(false)),
                );
                out.extra
                    .insert("loop".into(), json!(flag(s, "loop").unwrap_or(true)));
            }
            SourceType::SceneSource => match self.scene_ids.get(name) {
                Some(sid) => out.scene_id = Some(sid.clone()),
                None => self.warn(format!(
                    "cena '{name}' referenciada como fonte não foi encontrada."
                )),
            },
            SourceType::AudioInput
            | SourceType::AudioOutput
            | SourceType::NdiSource
            | SourceType::PluginSource => {}
        }
    }

    fn configure_text(&mut self, name: &str, id: &str, s: &Value, out: &mut SourceSettings) {
        out.text = st(s, "text").map(str::to_string);
        out.font_size = s
            .get("font")
            .and_then(|f| num(f, "size"))
            .map(|v| v.max(1.0) as u32);
        let color = int(s, "color").or_else(|| int(s, "color1"));
        if let Some(c) = color {
            out.color = Some(abgr_to_hex(c));
        }
        if flag(s, "outline").unwrap_or(false) {
            let w = num(s, "outline_size").unwrap_or(2.0).max(0.0);
            out.extra.insert("outlineWidth".into(), json!(w));
            if let Some(c) = int(s, "outline_color") {
                out.extra
                    .insert("outlineColor".into(), json!(abgr_to_hex(c)));
            }
        }
        // Texto lido de arquivo: nomes de chave diferentes entre o GDI+ e o FreeType.
        let (from_file, file_key) = if id.starts_with("text_ft2") {
            (flag(s, "from_file"), "text_file")
        } else {
            (flag(s, "read_from_file"), "file")
        };
        if from_file.unwrap_or(false) {
            if let Some(path) = st(s, file_key).filter(|p| !p.is_empty()) {
                out.extra.insert("textFile".into(), json!(path));
            }
        }
        if let Some(a @ ("left" | "center" | "right")) = st(s, "align") {
            out.extra.insert("align".into(), json!(a));
        }
        if let Some(face) = s.get("font").and_then(|f| st(f, "face")) {
            if !face.is_empty() {
                self.warn(format!(
                    "texto '{name}': a fonte '{face}' não é importada; use uma fonte do Estúdio."
                ));
            }
        }
    }

    fn map_filter(&mut self, f: &Value, owner: &str) -> Option<VideoFilter> {
        let ftype = st(f, "id").unwrap_or("");
        let s = f.get("settings").cloned().unwrap_or(Value::Null);
        let kind = match ftype {
            "chroma_key_filter_v2" | "chroma_key_filter" => VideoFilterKind::ChromaKey {
                key_color: key_color_hex(&s),
                similarity: (num(&s, "similarity").unwrap_or(80.0) / 1000.0).clamp(0.0, 1.0) as f32,
                smoothness: (num(&s, "smoothness").unwrap_or(80.0) / 1000.0).clamp(0.0, 1.0) as f32,
                spill: (num(&s, "spill").unwrap_or(100.0) / 1000.0).clamp(0.0, 1.0) as f32,
            },
            "color_key_filter_v2" | "color_key_filter" => VideoFilterKind::ColorKey {
                key_color: key_color_hex(&s),
                similarity: (num(&s, "similarity").unwrap_or(300.0) / 1000.0).clamp(0.0, 1.0)
                    as f32,
                smoothness: (num(&s, "smoothness").unwrap_or(80.0) / 1000.0).clamp(0.0, 1.0) as f32,
            },
            // Correção de cor: escalas do OBS (gama ±20, contraste ±4, saturação 0..4 com 1 neutro,
            // opacidade 0..100) convertidas para as faixas do PrismCast.
            "color_filter_v2" | "color_filter" => VideoFilterKind::ColorCorrection {
                gamma: (num(&s, "gamma").unwrap_or(0.0) / 20.0).clamp(-1.0, 1.0) as f32,
                contrast: (num(&s, "contrast").unwrap_or(0.0) / 4.0).clamp(-1.0, 1.0) as f32,
                brightness: num(&s, "brightness").unwrap_or(0.0).clamp(-1.0, 1.0) as f32,
                saturation: ((num(&s, "saturation").unwrap_or(1.0) - 1.0).clamp(-1.0, 1.0)) as f32,
                hue_shift: num(&s, "hue_shift").unwrap_or(0.0).clamp(-180.0, 180.0) as f32,
                opacity: (num(&s, "opacity").unwrap_or(100.0) / 100.0).clamp(0.0, 1.0) as f32,
            },
            "clut_filter" => {
                let path = st(&s, "image_path").unwrap_or("");
                if !path.to_ascii_lowercase().ends_with(".cube") {
                    self.warn(format!(
                        "LUT '{path}' de '{owner}' não é .cube; o PrismCast aceita apenas .cube."
                    ));
                    return None;
                }
                VideoFilterKind::Lut {
                    path: path.to_string(),
                    amount: num(&s, "clut_amount").unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                }
            }
            "mask_filter_v2" | "mask_filter" => VideoFilterKind::ImageMask {
                path: st(&s, "image_path").unwrap_or("").to_string(),
                use_luma: int(&s, "type") == Some(1),
                invert: flag(&s, "invert").unwrap_or(false),
            },
            "sharpness_filter_v2" | "sharpness_filter" => VideoFilterKind::Sharpen {
                amount: num(&s, "sharpness").unwrap_or(0.08).clamp(0.0, 1.0) as f32,
            },
            "scroll_filter" => VideoFilterKind::Scroll {
                speed_x: num(&s, "speed_x").unwrap_or(0.0) as f32,
                speed_y: num(&s, "speed_y").unwrap_or(0.0) as f32,
            },
            "gpu_delay" | "async_delay_filter" => VideoFilterKind::RenderDelay {
                delay_ms: num(&s, "delay_ms").unwrap_or(0.0).clamp(0.0, 5000.0) as u32,
            },
            _ => {
                self.warn(format!(
                    "filtro '{}' ({ftype}) de '{owner}' não é suportado e foi ignorado.",
                    st(f, "name").unwrap_or("?")
                ));
                return None;
            }
        };
        Some(VideoFilter {
            id: format!("flt-{}", Uuid::new_v4()),
            name: st(f, "name").unwrap_or(ftype).to_string(),
            enabled: flag(f, "enabled").unwrap_or(true),
            kind,
        })
    }
}

fn crop_opt(v: f64) -> Option<f32> {
    (v > 0.0).then_some(v as f32)
}

fn key_color_hex(s: &Value) -> String {
    match st(s, "key_color_type").unwrap_or("green") {
        "blue" => "#0000ff".to_string(),
        "magenta" => "#ff00ff".to_string(),
        "custom" => abgr_to_hex(int(s, "key_color").unwrap_or(0xFF00_FF00)),
        _ => "#00ff00".to_string(),
    }
}

/// Volume, mudo, sincronismo, balanço, mono, faixas e monitoramento de uma fonte de áudio.
fn fill_audio_common(ch: &mut AudioChannel, src: &Value) {
    let vol = num(src, "volume").unwrap_or(1.0);
    ch.volume_db = if vol > 0.0 {
        (20.0 * vol.log10()) as f32
    } else {
        MIN_DB
    };
    ch.muted = flag(src, "muted").unwrap_or(false);
    ch.sync_offset_ms = (int(src, "sync").unwrap_or(0) / 1_000_000) as i32;
    ch.balance = ((num(src, "balance").unwrap_or(0.5) - 0.5) * 2.0).clamp(-1.0, 1.0) as f32;
    // Bit 0 de `flags` = forçar mono.
    ch.mono = int(src, "flags").unwrap_or(0) & 1 != 0;
    // Máscara de faixas: bit 0 = faixa 1, até 6 faixas.
    ch.tracks = (int(src, "mixers").unwrap_or(1) & 0x3F) as u8;
    ch.monitor = match int(src, "monitoring_type").unwrap_or(0) {
        1 => AudioMonitorMode::MonitorOnly,
        2 => AudioMonitorMode::Monitor,
        _ => AudioMonitorMode::Off,
    };
}

// ------------------------------------------------------------------ Posicionamento

/// Retângulo de um item já no espaço normalizado do PrismCast (`0..1` do canvas base).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Recorte em frações do tamanho nativo: esquerda, topo, direita, base.
    pub crop: [f64; 4],
    pub rotation: f64,
    pub flip_x: bool,
    pub flip_y: bool,
    pub bounds_stretch: bool,
    pub bounds_cover: bool,
}

/// Converte a transformação OBS de um item (px do canvas base) para `Placed` (frações).
///
/// Ordem: recorte e escala dão o tamanho do conteúdo; os bounds podem substituí-lo; o
/// `align` ancora a caixa em `pos`; a rotação gira em torno de `pos` (como o OBS), e a
/// caixa resultante volta ao canto superior esquerdo que o PrismCast usa.
pub fn place_item(item: &Value, native: (f64, f64), base: (f64, f64)) -> Placed {
    let (nw, nh) = (native.0.max(1.0), native.1.max(1.0));
    let cl = num(item, "crop_left").unwrap_or(0.0).clamp(0.0, nw - 1.0);
    let cr = num(item, "crop_right").unwrap_or(0.0).clamp(0.0, nw - 1.0);
    let ct = num(item, "crop_top").unwrap_or(0.0).clamp(0.0, nh - 1.0);
    let cb = num(item, "crop_bottom").unwrap_or(0.0).clamp(0.0, nh - 1.0);
    let cw = (nw - cl - cr).max(1.0);
    let ch = (nh - ct - cb).max(1.0);

    let scale = item.get("scale");
    let sx_raw = scale.and_then(|s| num(s, "x")).unwrap_or(1.0);
    let sy_raw = scale.and_then(|s| num(s, "y")).unwrap_or(1.0);
    let sx = sx_raw.abs().max(1e-6);
    let sy = sy_raw.abs().max(1e-6);

    let pos = item.get("pos").map(xy_of).unwrap_or((0.0, 0.0));
    let align = int(item, "align").unwrap_or(5);
    let bounds_type = int(item, "bounds_type").unwrap_or(0);
    let bounds = item.get("bounds").map(xy_of);

    let mut bounds_stretch = false;
    let mut bounds_cover = false;
    let (fw, fh, anchor_w, anchor_h, ox, oy) = match bounds {
        Some((bw, bh)) if (1..=6).contains(&bounds_type) && bw > 0.0 && bh > 0.0 => {
            let (fw, fh) = match bounds_type {
                1 => {
                    bounds_stretch = true;
                    (bw, bh)
                }
                2 | 3 | 6 => {
                    if bounds_type == 3 {
                        bounds_cover = true;
                    }
                    let mut s = (bw / cw).min(bh / ch);
                    if bounds_type == 6 {
                        s = s.min(1.0);
                    }
                    (cw * s, ch * s)
                }
                4 => (bw, ch * bw / cw),
                _ => (cw * bh / ch, bh),
            };
            let bal = int(item, "bounds_align").unwrap_or(0);
            let ox = if bal & 1 != 0 {
                0.0
            } else if bal & 2 != 0 {
                bw - fw
            } else {
                (bw - fw) / 2.0
            };
            let oy = if bal & 4 != 0 {
                0.0
            } else if bal & 8 != 0 {
                bh - fh
            } else {
                (bh - fh) / 2.0
            };
            (fw, fh, bw, bh, ox, oy)
        }
        _ => {
            let (fw, fh) = (cw * sx, ch * sy);
            (fw, fh, fw, fh, 0.0, 0.0)
        }
    };

    // Âncora: bits de `align` dizem qual borda/centro está em `pos`. Sem bit = centro.
    let ax = if align & 1 != 0 {
        0.0
    } else if align & 2 != 0 {
        -anchor_w
    } else {
        -anchor_w / 2.0
    };
    let ay = if align & 4 != 0 {
        0.0
    } else if align & 8 != 0 {
        -anchor_h
    } else {
        -anchor_h / 2.0
    };
    let rel = (ax + ox, ay + oy);

    let rot = num(item, "rot").unwrap_or(0.0).rem_euclid(360.0);
    let (tl_x, tl_y) = if rot.abs() > 1e-9 {
        let (cx, cy) = (rel.0 + fw / 2.0, rel.1 + fh / 2.0);
        let t = rot.to_radians();
        let rx = cx * t.cos() - cy * t.sin();
        let ry = cx * t.sin() + cy * t.cos();
        (pos.0 + rx - fw / 2.0, pos.1 + ry - fh / 2.0)
    } else {
        (pos.0 + rel.0, pos.1 + rel.1)
    };

    Placed {
        x: tl_x / base.0,
        y: tl_y / base.1,
        w: fw / base.0,
        h: fh / base.1,
        crop: [cl / nw, ct / nh, cr / nw, cb / nh],
        rotation: rot,
        flip_x: sx_raw < 0.0,
        flip_y: sy_raw < 0.0,
        bounds_stretch,
        bounds_cover,
    }
}

fn xy_of(v: &Value) -> (f64, f64) {
    (num(v, "x").unwrap_or(0.0), num(v, "y").unwrap_or(0.0))
}

// ------------------------------------------------------------------ Perfil (INI + encoders)

/// Mini-leitor de INI: seções `[Nome]`, pares `chave=valor`, comentários `;`/`#`, BOM e CRLF.
#[derive(Debug, Clone, Default)]
pub struct IniDoc {
    sections: HashMap<String, HashMap<String, String>>,
}

impl IniDoc {
    pub fn parse(text: &str) -> Self {
        let mut doc = IniDoc::default();
        let mut current = String::new();
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                current = name.trim().to_string();
                doc.sections.entry(current.clone()).or_default();
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                doc.sections
                    .entry(current.clone())
                    .or_default()
                    .insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        doc
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.get(section)?.get(key).map(String::as_str)
    }

    fn u32_of(&self, section: &str, key: &str) -> Option<u32> {
        self.get(section, key)?
            .parse::<f64>()
            .ok()
            .map(|v| v as u32)
    }
}

/// Resultado da conversão de um perfil de saída.
#[derive(Debug, Clone)]
pub struct ProfileImport {
    /// Patch parcial de `AppSettings`: `video`, `audioOutput`, `streamEncoder`, `recording`,
    /// `recordingDir`.
    pub settings: Value,
    /// Canvas base do perfil `(largura, altura)`.
    pub base_canvas: (u32, u32),
    /// Destino RTMP personalizado a acrescentar (sem chave; ver `stream_key`).
    pub destination: Option<Destination>,
    /// Chave de transmissão. Só deve ser guardada com a opção explícita do usuário.
    pub stream_key: Option<String>,
    pub warnings: Vec<String>,
}

fn encoder_kind(id: &str) -> Option<EncoderKind> {
    let l = id.to_ascii_lowercase();
    Some(if l.contains("videotoolbox") {
        EncoderKind::VideoToolbox
    } else if l.contains("nvenc") {
        EncoderKind::Nvenc
    } else if l.contains("qsv") {
        EncoderKind::Qsv
    } else if l.contains("amf") {
        EncoderKind::Amf
    } else if l.contains("vaapi") {
        EncoderKind::Vaapi
    } else if l.contains("openh264") {
        EncoderKind::OpenH264
    } else if l.contains("x264") {
        EncoderKind::X264
    } else {
        return None;
    })
}

fn preset_of(s: &str) -> EncoderPreset {
    match s.to_ascii_lowercase().as_str() {
        "veryslow" | "slower" | "slow" | "hq" | "quality" | "p6" | "p7" => EncoderPreset::Quality,
        "ultrafast" | "superfast" | "veryfast" | "faster" | "fast" | "performance" | "speed"
        | "p1" | "p2" | "p3" => EncoderPreset::Performance,
        _ => EncoderPreset::Balanced,
    }
}

/// Monta as configurações de um encoder a partir do id do OBS e do JSON dele (se houver).
fn encoder_from(
    id: &str,
    json: Option<&Value>,
    fallback_kbps: u32,
    fallback_audio_kbps: u32,
    warnings: &mut Vec<String>,
) -> EncoderSettings {
    let mut enc = EncoderSettings::default();
    let l = id.to_ascii_lowercase();
    enc.kind = match encoder_kind(id) {
        Some(k) => k,
        None => {
            if !id.is_empty() && id != "none" {
                warnings.push(format!(
                    "encoder '{id}' não reconhecido; usando detecção automática."
                ));
            }
            EncoderKind::Auto
        }
    };
    enc.codec = if l.contains("hevc") || l.contains("h265") {
        EncoderCodec::Hevc
    } else if l.contains("av1") {
        EncoderCodec::Av1
    } else {
        EncoderCodec::H264
    };
    enc.bitrate_kbps = fallback_kbps;
    enc.audio_bitrate_kbps = fallback_audio_kbps;
    if let Some(j) = json {
        enc.rate_control = match st(j, "rate_control")
            .unwrap_or("CBR")
            .to_ascii_uppercase()
            .as_str()
        {
            "VBR" => RateControl::Vbr,
            "CQP" | "CRF" => RateControl::Cqp,
            _ => RateControl::Cbr,
        };
        if let Some(b) = int(j, "bitrate").filter(|b| *b > 0) {
            enc.bitrate_kbps = b as u32;
        }
        enc.max_bitrate_kbps = int(j, "max_bitrate")
            .filter(|b| *b > 0)
            .map(|b| b as u32)
            .unwrap_or(enc.bitrate_kbps);
        if let Some(cq) = int(j, "cqp").or_else(|| int(j, "crf")) {
            enc.cq = cq.clamp(0, 51) as u32;
        }
        if let Some(k) = num(j, "keyint_sec").filter(|k| *k > 0.0) {
            enc.keyint_sec = k as u32;
        }
        if let Some(p) = st(j, "preset") {
            enc.preset = preset_of(p);
        }
        enc.profile = match st(j, "profile")
            .unwrap_or("high")
            .to_ascii_lowercase()
            .as_str()
        {
            "baseline" => EncoderProfile::Baseline,
            "main" => EncoderProfile::Main,
            _ => EncoderProfile::High,
        };
        if let Some(bf) = int(j, "bf") {
            enc.bframes = bf.clamp(0, 4) as u32;
        }
    }
    enc
}

/// Converte o perfil de saída do OBS.
///
/// `ini` é o `basic.ini`; `stream_enc`/`rec_enc` são `streamEncoder.json` / `recordEncoder.json`
/// (só usados no modo Avançado); `service` é `service.json`.
pub fn import_profile(
    ini: &str,
    stream_enc: Option<&Value>,
    rec_enc: Option<&Value>,
    service: Option<&Value>,
) -> ProfileImport {
    let doc = IniDoc::parse(ini);
    let mut warnings = Vec::new();

    // Vídeo
    let base_w = doc
        .u32_of("Video", "BaseCX")
        .filter(|v| *v > 0)
        .unwrap_or_else(|| {
            warnings.push("perfil sem resolução base: assumido 1920×1080.".into());
            1920
        });
    let base_h = doc
        .u32_of("Video", "BaseCY")
        .filter(|v| *v > 0)
        .unwrap_or(1080);
    let out_w = doc
        .u32_of("Video", "OutputCX")
        .filter(|v| *v > 0)
        .unwrap_or(base_w);
    let out_h = doc
        .u32_of("Video", "OutputCY")
        .filter(|v| *v > 0)
        .unwrap_or(base_h);
    let (fps_num, fps_den) = fps_of(&doc, &mut warnings);
    let scale = match doc.get("Video", "ScaleType").unwrap_or("bicubic") {
        "bilinear" => ScaleFilter::Bilinear,
        "area" => ScaleFilter::Area,
        "lanczos" => ScaleFilter::Lanczos,
        _ => ScaleFilter::Bicubic,
    };
    let color_space = match doc.get("Video", "ColorSpace").unwrap_or("709") {
        "601" => ColorSpace::Rec601,
        "2100PQ" => ColorSpace::Rec2100Pq,
        "2100HLG" => ColorSpace::Rec2100Hlg,
        _ => ColorSpace::Rec709,
    };
    let color_range = match doc.get("Video", "ColorRange").unwrap_or("Partial") {
        "Full" => ColorRange::Full,
        _ => ColorRange::Limited,
    };
    let video = json!({
        "baseWidth": base_w,
        "baseHeight": base_h,
        "outputWidth": out_w,
        "outputHeight": out_h,
        "fpsNum": fps_num,
        "fpsDen": fps_den,
        "scaleFilter": serde_json::to_value(scale).unwrap_or(Value::Null),
        "colorSpace": serde_json::to_value(color_space).unwrap_or(Value::Null),
        "colorRange": serde_json::to_value(color_range).unwrap_or(Value::Null),
    });

    // Áudio
    let sample_rate = match doc.u32_of("Audio", "SampleRate") {
        Some(44_100) => 44_100,
        Some(48_000) | None => 48_000,
        Some(other) => {
            warnings.push(format!(
                "taxa de amostragem {other} Hz não suportada; usando 48 kHz."
            ));
            48_000
        }
    };
    let layout = match doc.get("Audio", "ChannelSetup").unwrap_or("Stereo") {
        "Mono" => ChannelLayout::Mono,
        "2.1" => ChannelLayout::TwoPointOne,
        "4.0" => ChannelLayout::Quad,
        "4.1" => ChannelLayout::FourPointOne,
        "5.1" => ChannelLayout::FivePointOne,
        "7.1" => ChannelLayout::SevenPointOne,
        _ => ChannelLayout::Stereo,
    };
    let audio_output = json!({
        "sampleRate": sample_rate,
        "channelLayout": serde_json::to_value(layout).unwrap_or(Value::Null),
    });

    // Saída: modo Simples ou Avançado.
    let advanced = doc.get("Output", "Mode") == Some("Advanced");
    let simple_bitrate = doc.u32_of("SimpleOutput", "VBitrate").unwrap_or(2500);
    let audio_kbps = doc
        .u32_of("SimpleOutput", "ABitrate")
        .or_else(|| doc.u32_of("AdvOut", "ABitrate"))
        .unwrap_or(160);

    let (
        stream_id,
        stream_json,
        rec_id,
        rec_json,
        rec_format,
        rec_path,
        rec_tracks,
        use_stream_rec,
    ) = if advanced {
        let stream_id = doc.get("AdvOut", "Encoder").unwrap_or("").to_string();
        let rec_id = doc
            .get("AdvOut", "RecEncoder")
            .unwrap_or("none")
            .to_string();
        (
            stream_id,
            stream_enc.cloned(),
            rec_id.clone(),
            rec_enc.cloned(),
            doc.get("AdvOut", "RecFormat2")
                .or_else(|| doc.get("AdvOut", "RecFormat"))
                .unwrap_or("mkv")
                .to_string(),
            doc.get("AdvOut", "RecFilePath")
                .or_else(|| doc.get("SimpleOutput", "FilePath"))
                .unwrap_or("")
                .to_string(),
            doc.u32_of("AdvOut", "RecTracks").unwrap_or(1),
            rec_id == "none",
        )
    } else {
        let stream_id = doc
            .get("SimpleOutput", "StreamEncoder")
            .unwrap_or("")
            .to_string();
        let rec_id = doc
            .get("SimpleOutput", "RecEncoder")
            .unwrap_or("none")
            .to_string();
        let quality = doc.get("SimpleOutput", "RecQuality").unwrap_or("Stream");
        if quality != "Stream" {
            warnings.push(
                    "gravação 'Lossless' do modo Simples não é suportada; usando o encoder de gravação padrão."
                        .into(),
                );
        }
        (
            stream_id,
            None,
            rec_id,
            None,
            doc.get("SimpleOutput", "RecFormat2")
                .or_else(|| doc.get("SimpleOutput", "RecFormat"))
                .unwrap_or("mkv")
                .to_string(),
            doc.get("SimpleOutput", "FilePath")
                .unwrap_or("")
                .to_string(),
            1,
            quality == "Stream",
        )
    };

    // No modo Simples o predefinido do x264 fica em [SimpleOutput] Preset; no Avançado, no JSON.
    let mut stream_json_eff = stream_json;
    if !advanced {
        if let Some(p) = doc.get("SimpleOutput", "Preset") {
            let mut obj = stream_json_eff.take().unwrap_or_else(|| json!({}));
            obj["preset"] = json!(p);
            stream_json_eff = Some(obj);
        }
    }
    let stream_encoder = encoder_from(
        &stream_id,
        stream_json_eff.as_ref(),
        simple_bitrate,
        audio_kbps,
        &mut warnings,
    );
    let rec_encoder = encoder_from(
        &rec_id,
        rec_json.as_ref(),
        simple_bitrate,
        audio_kbps,
        &mut warnings,
    );
    let rec_format_enum = match rec_format.as_str() {
        "mp4" | "fragmented_mp4" | "hybrid_mp4" => RecordingFormat::Mp4,
        "mov" | "fragmented_mov" | "hybrid_mov" => RecordingFormat::Mov,
        "webm" => RecordingFormat::Webm,
        "mkv" => RecordingFormat::Mkv,
        other => {
            warnings.push(format!(
                "formato de gravação '{other}' não suportado; usando MKV."
            ));
            RecordingFormat::Mkv
        }
    };
    let recording = json!({
        "format": serde_json::to_value(rec_format_enum).unwrap_or(Value::Null),
        "useStreamEncoder": use_stream_rec,
        "encoder": serde_json::to_value(&rec_encoder).unwrap_or(Value::Null),
        "audioTracks": (rec_tracks & 0x3F) as u8,
    });

    let mut settings = json!({
        "video": video,
        "audioOutput": audio_output,
        "streamEncoder": serde_json::to_value(&stream_encoder).unwrap_or(Value::Null),
        "recording": recording,
    });
    if !rec_path.is_empty() {
        settings["recordingDir"] = json!(rec_path);
    }

    // Destino RTMP e chave (service.json).
    let mut destination = None;
    let mut stream_key = None;
    if let Some(svc) = service {
        let cfg = svc.get("settings").unwrap_or(&Value::Null);
        let server = st(cfg, "server").unwrap_or("").trim().to_string();
        let svc_name = st(cfg, "service")
            .or_else(|| st(svc, "service"))
            .unwrap_or("")
            .to_string();
        let key = st(cfg, "key").unwrap_or("").trim().to_string();
        if server.is_empty() || server.eq_ignore_ascii_case("auto") {
            warnings.push(format!(
                "destino '{}' usa servidor automático; configure o destino no PrismCast.",
                if svc_name.is_empty() { "?" } else { &svc_name }
            ));
        } else {
            let name = if svc_name.is_empty() {
                "Importado do OBS".to_string()
            } else {
                svc_name.clone()
            };
            let lower = svc_name.to_ascii_lowercase();
            if ["twitch", "youtube", "kick", "tiktok"]
                .iter()
                .any(|p| lower.contains(p))
            {
                warnings.push(format!(
                    "destino '{svc_name}' importado como RTMP personalizado; para a conta vinculada, use Destinos."
                ));
            }
            let has_key = !key.is_empty();
            if has_key {
                stream_key = Some(key);
            }
            destination = Some(Destination {
                id: format!("dest-{}", Uuid::new_v4()),
                platform: PlatformId::Custom,
                name,
                enabled: has_key,
                server,
                has_key,
                orientation: Default::default(),
                bitrate_kbps: stream_encoder.bitrate_kbps.clamp(1000, 25_000),
                account: None,
            });
        }
    }

    ProfileImport {
        settings,
        base_canvas: (base_w, base_h),
        destination,
        stream_key,
        warnings,
    }
}

/// FPS como fração a partir de `FPSType` (0 comum, 1 inteiro, 2 fração).
fn fps_of(doc: &IniDoc, warnings: &mut Vec<String>) -> (u32, u32) {
    let kind = doc.u32_of("Video", "FPSType").unwrap_or(0);
    let parsed = match kind {
        1 => doc.u32_of("Video", "FPSInt").map(|v| (v, 1)),
        2 => match (doc.u32_of("Video", "FPSNum"), doc.u32_of("Video", "FPSDen")) {
            (Some(n), Some(d)) if d > 0 => Some((n, d)),
            _ => None,
        },
        _ => doc
            .get("Video", "FPSCommon")
            .and_then(|s| s.parse::<f64>().ok())
            .map(|f| {
                if (f - 29.97).abs() < 0.01 {
                    (30_000, 1001)
                } else if (f - 59.94).abs() < 0.01 {
                    (60_000, 1001)
                } else if (f - 23.976).abs() < 0.01 {
                    (24_000, 1001)
                } else {
                    (f.round() as u32, 1)
                }
            }),
    };
    match parsed {
        Some((n, d)) if n > 0 && d > 0 => (n, d),
        _ => {
            warnings.push("FPS do perfil não reconhecido; usando 30 fps.".into());
            (30, 1)
        }
    }
}

// ------------------------------------------------------------------ Plano de importação (RPC)

/// Pedido vindo da UI (`obs_import.preview` / `obs_import.apply`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportRequest {
    /// Pasta do OBS (a `obs-studio`, a `basic` ou a que contém `scenes/`).
    pub root: String,
    pub collection: Option<String>,
    pub profile: Option<String>,
    pub import_scenes: bool,
    pub import_audio: bool,
    pub import_profile: bool,
    pub import_stream_key: bool,
}

impl ImportRequest {
    pub fn from_json(v: &Value) -> Result<Self, String> {
        let root = st(v, "root").unwrap_or("").trim().to_string();
        if root.is_empty() {
            return Err("Escolha a pasta do OBS.".into());
        }
        let collection = st(v, "collection")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let profile = st(v, "profile")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if collection.is_none() && profile.is_none() {
            return Err("Escolha uma coleção de cenas ou um perfil.".into());
        }
        Ok(Self {
            root,
            collection,
            profile,
            import_scenes: flag(v, "importScenes").unwrap_or(true),
            import_audio: flag(v, "importAudio").unwrap_or(true),
            import_profile: flag(v, "importProfile").unwrap_or(true),
            import_stream_key: flag(v, "importStreamKey").unwrap_or(false),
        })
    }
}

/// Resultado pronto para aplicar (ou só para mostrar, no preview).
#[derive(Debug, Clone)]
pub struct ImportPlan {
    /// Patch de `AppSettings` (cenas, áudio, perfil). Pode trazer `video.baseWidth`.
    pub patch: Value,
    pub destination: Option<Destination>,
    pub stream_key: Option<String>,
    pub summary: Value,
    pub warnings: Vec<String>,
}

/// Lê os arquivos pedidos e monta o plano. `current_base` é o canvas base atual do PrismCast,
/// usado quando nenhum perfil é importado.
pub fn build_plan(req: &ImportRequest, current_base: (u32, u32)) -> Result<ImportPlan, String> {
    let basic = basic_dir(Path::new(&req.root));
    let mut warnings: Vec<String> = Vec::new();
    let mut patch = json!({});
    let mut summary = json!({});

    let mut base = current_base;
    let mut destination = None;
    let mut stream_key = None;

    if let Some(name) = &req.profile {
        let dir = basic.join("profiles").join(safe_name(name)?);
        let ini = fs::read_to_string(dir.join("basic.ini"))
            .map_err(|e| format!("Perfil '{name}' sem basic.ini legível: {e}"))?;
        let stream_enc = read_json_opt(&dir.join("streamEncoder.json"));
        let rec_enc = read_json_opt(&dir.join("recordEncoder.json"));
        let service = read_json_opt(&dir.join("service.json"));
        let prof = import_profile(
            &ini,
            stream_enc.as_ref(),
            rec_enc.as_ref(),
            service.as_ref(),
        );
        warnings.extend(prof.warnings.iter().cloned());
        if req.import_profile {
            base = prof.base_canvas;
            patch = prof.settings.clone();
            destination = prof.destination.clone();
            if req.import_stream_key {
                stream_key = prof.stream_key.clone();
            }
        }
        summary["profile"] = json!(name);
    }

    if let Some(name) = &req.collection {
        let path = basic
            .join("scenes")
            .join(format!("{}.json", safe_name(name)?));
        let json = read_json_file(&path)?;
        let col = import_collection(&json, base);
        warnings.extend(col.warnings.iter().cloned());
        summary["collection"] = json!(name);
        summary["scenes"] = json!(col.scenes.len());
        summary["items"] = json!(col.items);
        summary["groups"] = json!(col.groups);
        summary["filters"] = json!(col.filters);
        summary["audioChannels"] = json!(col.audio_channels.len());
        summary["transitions"] = json!(col.transitions.len());

        if req.import_scenes && !col.scenes.is_empty() {
            let active = col
                .current_scene_id
                .clone()
                .unwrap_or_else(|| col.scenes[0].id.clone());
            let mut scenes_patch = json!({
                "scenes": serde_json::to_value(&col.scenes).unwrap_or(Value::Null),
                "activeSceneId": active,
                "previewSceneId": active,
            });
            if let Some(t) = col.transition_type {
                scenes_patch["transitionType"] = serde_json::to_value(t).unwrap_or(Value::Null);
            }
            if let Some(d) = col.transition_duration_ms {
                scenes_patch["transitionDurationMs"] = json!(d);
            }
            patch["scenes"] = scenes_patch;
        } else if req.import_scenes {
            warnings.push("a coleção não tem cenas; as cenas atuais foram mantidas.".into());
        }
        if req.import_audio {
            patch["audioMixer"] = json!({
                "channels": serde_json::to_value(&col.audio_channels).unwrap_or(Value::Null),
            });
        }
    }

    summary["destination"] = json!(destination.as_ref().map(|d| d.server.clone()));
    summary["streamKey"] = json!(stream_key.is_some());

    Ok(ImportPlan {
        patch,
        destination,
        stream_key,
        summary,
        warnings,
    })
}

#[cfg(test)]
mod tests;

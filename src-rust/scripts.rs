//! Scripts de automação em Rhai (Fase 5): uma linguagem embutida, pura Rust e sandboxed.
//!
//! Arquitetura:
//! - [`ScriptRuntime`] é o núcleo síncrono: carrega e compila os arquivos `.rhai` ativos,
//!   chama os callbacks (`on_stream_started`, `on_timer`, ...) com limites de operações,
//!   profundidade, tamanho e tempo de parede, e desativa o script que estourar um limite.
//! - [`ScriptHost`] roda o `ScriptRuntime` numa thread dedicada alimentada por canal. O motor
//!   envia configurações e eventos sem nunca bloquear a interface nem o laço de áudio.
//! - Cada função exposta aos scripts (`switch_scene`, `set_mute`, ...) produz um
//!   [`ScriptAction`]. Quem executa a ação é o [`ScriptBackend`]: no app é o motor
//!   (`handle_command`); nos testes é um gravador simples.
//! - [`ScriptEventMapper`] traduz eventos do barramento do motor (`multistream:status`,
//!   `recorder:status`, `settings:changed`, `multichat:event`) em [`ScriptEvent`].
//!
//! Nada aqui acessa arquivos ou rede a partir do script: a única E/S permitida é o
//! armazenamento chave/valor do próprio script (`get_setting` / `set_setting`).

use rhai::{Dynamic, Engine, EvalAltResult, Scope, AST};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::protocol::ScriptEntry;

/// Operações máximas por callback (um `call_fn` inteiro).
pub const MAX_OPERATIONS: u64 = 1_000_000;
/// Tempo de parede máximo de um callback; passou disso o script é desativado.
pub const CALLBACK_TIMEOUT: Duration = Duration::from_millis(200);
/// Profundidade máxima de chamadas de função.
pub const MAX_CALL_LEVELS: usize = 32;
/// Tamanho máximo de uma string criada pelo script, em bytes.
pub const MAX_STRING_BYTES: usize = 64 * 1024;
/// Tamanho máximo de um array criado pelo script.
pub const MAX_ARRAY_LEN: usize = 10_000;
/// Número máximo de entradas de um mapa criado pelo script.
pub const MAX_MAP_LEN: usize = 1_000;
/// Ações que um script pode disparar por segundo (cenas, áudio, transmissão, gravação).
pub const ACTIONS_PER_SECOND: usize = 20;
/// Linhas de log guardadas por script.
pub const LOG_CAP: usize = 200;
/// Timers simultâneos por script.
pub const MAX_TIMERS: usize = 32;
/// Intervalo mínimo de um timer.
pub const MIN_TIMER_MS: u64 = 10;
/// Intervalo em que a thread do script acorda para checar timers.
const TICK: Duration = Duration::from_millis(20);
/// Limites do armazenamento chave/valor de um script.
const MAX_SETTING_KEYS: usize = 256;
const MAX_SETTING_KEY_BYTES: usize = 128;
const MAX_SETTING_VALUE_BYTES: usize = 16 * 1024;

// ------------------------------------------------------------------ Ações e estado do motor

/// Ação pedida por um script. Os nomes já vêm resolvidos para ids quando o motor precisa deles.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptAction {
    SetActiveScene {
        scene_id: String,
    },
    SetPreviewScene {
        scene_id: String,
    },
    Transition,
    SetItemVisible {
        scene_id: String,
        item_id: String,
        visible: bool,
    },
    SetItemText {
        scene_id: String,
        item_id: String,
        text: String,
    },
    SetChannelMute {
        channel_id: String,
        muted: bool,
    },
    SetChannelVolume {
        channel_id: String,
        volume_db: f64,
    },
    StartStream,
    StopStream,
    StartRecording,
    StopRecording,
    SaveReplay,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemInfo {
    pub id: String,
    pub name: String,
    pub is_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneInfo {
    pub id: String,
    pub name: String,
    pub items: Vec<ItemInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
}

/// Retrato do motor que os scripts consultam. Montado pelo backend a cada chamada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptSnapshot {
    pub scenes: Vec<SceneInfo>,
    pub active_scene_id: String,
    pub channels: Vec<ChannelInfo>,
    pub live: bool,
    pub recording: bool,
}

/// Ponte entre os scripts e o motor.
pub trait ScriptBackend: Send + Sync {
    /// Estado atual (cenas, canais, transmissão e gravação).
    fn snapshot(&self) -> ScriptSnapshot;
    /// Executa uma ação. Chamado na thread do script; não deve bloquear.
    fn execute(&self, action: ScriptAction);
    /// O script `script_id` foi desativado por estourar um limite; `message` está em português.
    fn script_disabled(&self, script_id: &str, message: &str);
}

/// Evento que dispara callbacks nos scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptEvent {
    StreamStarted,
    StreamStopped,
    RecordingStarted,
    RecordingStopped,
    SceneChanged(String),
    ChatMessage {
        platform: String,
        user: String,
        text: String,
    },
}

impl ScriptEvent {
    fn callback(&self) -> (&'static str, Vec<Dynamic>) {
        match self {
            Self::StreamStarted => ("on_stream_started", Vec::new()),
            Self::StreamStopped => ("on_stream_stopped", Vec::new()),
            Self::RecordingStarted => ("on_recording_started", Vec::new()),
            Self::RecordingStopped => ("on_recording_stopped", Vec::new()),
            Self::SceneChanged(name) => ("on_scene_changed", vec![Dynamic::from(name.clone())]),
            Self::ChatMessage {
                platform,
                user,
                text,
            } => (
                "on_chat_message",
                vec![
                    Dynamic::from(platform.clone()),
                    Dynamic::from(user.clone()),
                    Dynamic::from(text.clone()),
                ],
            ),
        }
    }
}

/// Estado de um script para a interface e para `scripts.list`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatus {
    pub id: String,
    pub path: String,
    pub name: String,
    pub enabled: bool,
    /// `active`, `error` ou `disabled`.
    pub state: &'static str,
    pub error: Option<String>,
}

// ------------------------------------------------------------------ Utilitários puros

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Janela deslizante de 1 s: no máximo `limit` ações por segundo.
#[derive(Debug)]
pub struct RateLimiter {
    limit: usize,
    window: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            window: VecDeque::new(),
        }
    }

    /// Registra uma ação em `now` se houver cota; `false` quando a cota acabou.
    pub fn allow(&mut self, now: Instant) -> bool {
        while let Some(front) = self.window.front() {
            if now.duration_since(*front) >= Duration::from_secs(1) {
                self.window.pop_front();
            } else {
                break;
            }
        }
        if self.window.len() >= self.limit {
            return false;
        }
        self.window.push_back(now);
        true
    }
}

#[derive(Debug, Clone)]
struct Timer {
    id: String,
    due: Instant,
    interval: Option<Duration>,
}

/// Timers de um script. Recebe o relógio por parâmetro, então é testável sem esperar.
#[derive(Debug, Default)]
pub struct TimerScheduler {
    timers: Vec<Timer>,
}

impl TimerScheduler {
    /// Agenda (ou reagenda, se o id já existe) um timer de `ms` milissegundos.
    pub fn set(&mut self, id: &str, ms: u64, repeat: bool, now: Instant) -> Result<(), String> {
        if ms < MIN_TIMER_MS {
            return Err(format!(
                "intervalo de timer muito curto ({ms} ms; mínimo {MIN_TIMER_MS} ms)"
            ));
        }
        let interval = Duration::from_millis(ms);
        let timer = Timer {
            id: id.to_string(),
            due: now + interval,
            interval: repeat.then_some(interval),
        };
        if let Some(existing) = self.timers.iter_mut().find(|t| t.id == id) {
            *existing = timer;
            return Ok(());
        }
        if self.timers.len() >= MAX_TIMERS {
            return Err(format!("limite de {MAX_TIMERS} timers atingido"));
        }
        self.timers.push(timer);
        Ok(())
    }

    /// Remove um timer; `false` se ele não existia.
    pub fn clear(&mut self, id: &str) -> bool {
        let before = self.timers.len();
        self.timers.retain(|t| t.id != id);
        before != self.timers.len()
    }

    /// Ids dos timers vencidos em `now`, em ordem de vencimento. Timers repetidos são reagendados.
    pub fn take_due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<(Instant, String)> = Vec::new();
        self.timers.retain_mut(|t| {
            if t.due > now {
                return true;
            }
            due.push((t.due, t.id.clone()));
            match t.interval {
                Some(interval) => {
                    t.due = now + interval;
                    true
                }
                None => false,
            }
        });
        due.sort_by_key(|(at, _)| *at);
        due.into_iter().map(|(_, id)| id).collect()
    }

    pub fn len(&self) -> usize {
        self.timers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.timers.is_empty()
    }
}

/// Armazenamento chave/valor de um script, persistido em um arquivo JSON próprio.
#[derive(Debug)]
pub struct KvStore {
    path: PathBuf,
    map: BTreeMap<String, String>,
}

impl KvStore {
    /// Abre (ou cria vazio) o armazenamento em `path`. Arquivo corrompido vira vazio.
    pub fn open(path: PathBuf) -> Self {
        let map = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default();
        Self { path, map }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        if key.is_empty() || key.len() > MAX_SETTING_KEY_BYTES {
            return Err(format!(
                "chave inválida (1 a {MAX_SETTING_KEY_BYTES} bytes)"
            ));
        }
        if value.len() > MAX_SETTING_VALUE_BYTES {
            return Err(format!(
                "valor grande demais (máximo {MAX_SETTING_VALUE_BYTES} bytes)"
            ));
        }
        if !self.map.contains_key(key) && self.map.len() >= MAX_SETTING_KEYS {
            return Err(format!("limite de {MAX_SETTING_KEYS} chaves atingido"));
        }
        self.map.insert(key.to_string(), value.to_string());
        self.persist()
    }

    fn persist(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = serde_json::to_string_pretty(&self.map).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, raw).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}

/// Nome de arquivo seguro para um id de script (só letras, dígitos, `-` e `_`).
fn kv_file_name(script_id: &str) -> String {
    let safe: String = script_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}.json")
}

/// Traduz um evento do barramento do motor em eventos de script, guardando o último estado.
#[derive(Debug, Default)]
pub struct ScriptEventMapper {
    live: Option<bool>,
    recording: Option<bool>,
    scene_id: Option<String>,
}

impl ScriptEventMapper {
    pub fn map(&mut self, event: &str, payload: &Value) -> Vec<ScriptEvent> {
        match event {
            "multistream:status" => {
                let active = payload
                    .get("active")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let changed = self.live.is_some_and(|prev| prev != active);
                self.live = Some(active);
                match (changed, active) {
                    (true, true) => vec![ScriptEvent::StreamStarted],
                    (true, false) => vec![ScriptEvent::StreamStopped],
                    _ => Vec::new(),
                }
            }
            "recorder:status" => {
                let recording = payload
                    .get("recording")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let changed = self.recording.is_some_and(|prev| prev != recording);
                self.recording = Some(recording);
                match (changed, recording) {
                    (true, true) => vec![ScriptEvent::RecordingStarted],
                    (true, false) => vec![ScriptEvent::RecordingStopped],
                    _ => Vec::new(),
                }
            }
            "settings:changed" => {
                let scenes = payload.pointer("/scenes/scenes").and_then(Value::as_array);
                let active = payload
                    .pointer("/scenes/activeSceneId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let changed = self.scene_id.as_deref().is_some_and(|prev| prev != active);
                let name = scenes
                    .and_then(|list| {
                        list.iter()
                            .find(|s| s.get("id").and_then(Value::as_str) == Some(active))
                    })
                    .and_then(|s| s.get("name").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                self.scene_id = Some(active.to_string());
                if changed {
                    vec![ScriptEvent::SceneChanged(name)]
                } else {
                    Vec::new()
                }
            }
            "multichat:event" => {
                if payload.get("t").and_then(Value::as_str) != Some("messages") {
                    return Vec::new();
                }
                let Some(messages) = payload.get("messages").and_then(Value::as_array) else {
                    return Vec::new();
                };
                messages
                    .iter()
                    .filter(|m| m.get("kind").and_then(Value::as_str) != Some("event"))
                    .map(|m| {
                        let text = m
                            .get("fragments")
                            .and_then(Value::as_array)
                            .map(|frags| {
                                frags
                                    .iter()
                                    .map(|f| {
                                        f.get("text")
                                            .or_else(|| f.get("name"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                    })
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default();
                        ScriptEvent::ChatMessage {
                            platform: m
                                .get("platform")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_ascii_lowercase(),
                            user: m
                                .get("user")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            text,
                        }
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

// ------------------------------------------------------------------ Contexto compartilhado com o Rhai

/// Estado de um script visível para as funções registradas no Rhai.
struct ScriptCtx {
    backend: Arc<dyn ScriptBackend>,
    now: Mutex<Instant>,
    deadline: Mutex<Option<Instant>>,
    /// Prazo de parede por callback (padrão [`CALLBACK_TIMEOUT`]).
    timeout: Duration,
    limiter: Mutex<RateLimiter>,
    timers: Mutex<TimerScheduler>,
    log: Mutex<VecDeque<String>>,
    kv: Mutex<KvStore>,
}

impl ScriptCtx {
    fn new(
        backend: Arc<dyn ScriptBackend>,
        kv_path: PathBuf,
        now: Instant,
        timeout: Duration,
    ) -> Self {
        Self {
            backend,
            now: Mutex::new(now),
            deadline: Mutex::new(None),
            timeout,
            limiter: Mutex::new(RateLimiter::new(ACTIONS_PER_SECOND)),
            timers: Mutex::new(TimerScheduler::default()),
            log: Mutex::new(VecDeque::new()),
            kv: Mutex::new(KvStore::open(kv_path)),
        }
    }

    fn log_line(&self, text: impl Into<String>) {
        let mut log = lock(&self.log);
        log.push_back(text.into());
        while log.len() > LOG_CAP {
            log.pop_front();
        }
    }

    fn warn(&self, text: impl AsRef<str>) {
        self.log_line(format!("Aviso: {}", text.as_ref()));
    }

    fn now(&self) -> Instant {
        *lock(&self.now)
    }

    /// Envia uma ação respeitando a cota por segundo.
    fn act(&self, action: ScriptAction) {
        let now = self.now();
        if !lock(&self.limiter).allow(now) {
            self.warn(format!(
                "ação ignorada: limite de {ACTIONS_PER_SECOND} ações por segundo atingido"
            ));
            return;
        }
        self.backend.execute(action);
    }

    fn snapshot(&self) -> ScriptSnapshot {
        self.backend.snapshot()
    }

    fn find_scene(snap: &ScriptSnapshot, name: &str) -> Option<SceneInfo> {
        snap.scenes
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name) || s.id == name)
            .cloned()
    }

    fn switch_scene(&self, name: &str) {
        match Self::find_scene(&self.snapshot(), name) {
            Some(scene) => self.act(ScriptAction::SetActiveScene { scene_id: scene.id }),
            None => self.warn(format!("cena '{name}' não encontrada")),
        }
    }

    fn set_preview_scene(&self, name: &str) {
        match Self::find_scene(&self.snapshot(), name) {
            Some(scene) => self.act(ScriptAction::SetPreviewScene { scene_id: scene.id }),
            None => self.warn(format!("cena '{name}' não encontrada")),
        }
    }

    /// Resolve cena e fonte (item) pelos nomes; avisa e devolve `None` se faltar algo.
    fn resolve_item(&self, scene: &str, source: &str) -> Option<(SceneInfo, ItemInfo)> {
        let snap = self.snapshot();
        let Some(scene_info) = Self::find_scene(&snap, scene) else {
            self.warn(format!("cena '{scene}' não encontrada"));
            return None;
        };
        let item = scene_info
            .items
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case(source) || i.id == source)
            .cloned();
        match item {
            Some(item) => Some((scene_info, item)),
            None => {
                self.warn(format!("fonte '{source}' não encontrada na cena '{scene}'"));
                None
            }
        }
    }

    fn set_source_visible(&self, scene: &str, source: &str, visible: bool) {
        if let Some((scene_info, item)) = self.resolve_item(scene, source) {
            self.act(ScriptAction::SetItemVisible {
                scene_id: scene_info.id,
                item_id: item.id,
                visible,
            });
        }
    }

    fn set_text(&self, scene: &str, source: &str, text: &str) {
        if let Some((scene_info, item)) = self.resolve_item(scene, source) {
            if !item.is_text {
                self.warn(format!("a fonte '{source}' não é uma fonte de texto"));
                return;
            }
            self.act(ScriptAction::SetItemText {
                scene_id: scene_info.id,
                item_id: item.id,
                text: text.to_string(),
            });
        }
    }

    fn find_channel(&self, name: &str) -> Option<ChannelInfo> {
        let found = self
            .snapshot()
            .channels
            .into_iter()
            .find(|c| c.name.eq_ignore_ascii_case(name) || c.id == name);
        if found.is_none() {
            self.warn(format!("canal de áudio '{name}' não encontrado"));
        }
        found
    }

    fn set_mute(&self, channel: &str, muted: bool) {
        if let Some(ch) = self.find_channel(channel) {
            self.act(ScriptAction::SetChannelMute {
                channel_id: ch.id,
                muted,
            });
        }
    }

    fn set_volume_db(&self, channel: &str, volume_db: f64) {
        if let Some(ch) = self.find_channel(channel) {
            self.act(ScriptAction::SetChannelVolume {
                channel_id: ch.id,
                volume_db,
            });
        }
    }

    fn scene_names(&self) -> rhai::Array {
        self.snapshot()
            .scenes
            .into_iter()
            .map(|s| Dynamic::from(s.name))
            .collect()
    }

    fn current_scene(&self) -> String {
        let snap = self.snapshot();
        snap.scenes
            .iter()
            .find(|s| s.id == snap.active_scene_id)
            .map(|s| s.name.clone())
            .unwrap_or_default()
    }

    fn set_timer(&self, id: &str, ms: i64, repeat: bool) {
        if ms < 0 {
            self.warn("intervalo de timer negativo ignorado");
            return;
        }
        let now = self.now();
        if let Err(e) = lock(&self.timers).set(id, ms as u64, repeat, now) {
            self.warn(format!("timer '{id}': {e}"));
        }
    }

    fn clear_timer(&self, id: &str) {
        lock(&self.timers).clear(id);
    }

    fn get_setting(&self, key: &str) -> Dynamic {
        lock(&self.kv)
            .get(key)
            .map(|v| Dynamic::from(v.to_string()))
            .unwrap_or(Dynamic::UNIT)
    }

    fn set_setting(&self, key: &str, value: Dynamic) {
        let text = value.to_string();
        if let Err(e) = lock(&self.kv).set(key, &text) {
            self.warn(format!("set_setting('{key}') falhou: {e}"));
        }
    }
}

/// Erro de limite (script desativado) ou erro comum (só registrado no log).
enum Failure {
    Violation(String),
    Ordinary(String),
}

/// Mensagem em português para um estouro de limite, ou `None` para erros comuns.
fn violation_message(err: &EvalAltResult) -> Option<String> {
    match err {
        EvalAltResult::ErrorInFunctionCall(_, _, inner, _) => violation_message(inner),
        EvalAltResult::ErrorInModule(_, inner, _) => violation_message(inner),
        EvalAltResult::ErrorTooManyOperations(_) => Some(format!(
            "o script executou instruções demais em um único evento (limite de {MAX_OPERATIONS})"
        )),
        EvalAltResult::ErrorDataTooLarge(what, _) => Some(format!(
            "o script criou dados grandes demais ({what}); os limites são de {MAX_STRING_BYTES} bytes de texto, {MAX_ARRAY_LEN} itens em listas e {MAX_MAP_LEN} entradas em mapas"
        )),
        EvalAltResult::ErrorStackOverflow(_) => Some(format!(
            "o script chamou funções em excesso (limite de {MAX_CALL_LEVELS} níveis)"
        )),
        EvalAltResult::ErrorTerminated(..) => {
            Some("o script demorou demais em um único evento".to_string())
        }
        _ => None,
    }
}

/// Mensagem amigável de um erro comum (fora dos limites).
fn ordinary_message(err: &EvalAltResult) -> String {
    match err {
        EvalAltResult::ErrorInFunctionCall(_, _, inner, _) => ordinary_message(inner),
        other => other.to_string(),
    }
}

fn classify(err: &EvalAltResult) -> Failure {
    match violation_message(err) {
        Some(msg) => Failure::Violation(msg),
        None => Failure::Ordinary(ordinary_message(err)),
    }
}

/// Exemplos documentados em `docs/scripts.md`: nome sugerido e conteúdo.
pub const EXAMPLES: [(&str, &str); 3] = [
    (
        "trocar_cena_ao_comecar_live.rhai",
        r#"// Troca para a cena "Live" assim que a transmissão começa.
fn on_stream_started() {
    switch_scene("Live");
}
"#,
    ),
    (
        "mutar_microfone_na_brb.rhai",
        r#"// Muta o microfone ao entrar na cena "BRB" e desmuta ao sair.
fn on_scene_changed(nome) {
    set_mute("Microfone", nome == "BRB");
}
"#,
    ),
    (
        "contador_regressivo.rhai",
        r#"// Contador regressivo de 60 s numa fonte de texto "Contador" da cena "Inicio".
// O valor restante fica no armazenamento do script (get_setting / set_setting).
fn on_load() {
    if get_setting("restante") == () {
        set_setting("restante", "60");
    }
    set_timer("contador", 1000, true);
}

fn on_timer(id) {
    if id != "contador" { return; }
    let restante = parse_int(get_setting("restante")) - 1;
    if restante < 0 { restante = 0; }
    set_setting("restante", restante.to_string());
    set_text("Inicio", "Contador", restante.to_string());
    if restante == 0 { clear_timer("contador"); }
}
"#,
    ),
];

/// Monta o `Engine` sandboxed de um script: sem `eval`, com limites e funções do app.
fn build_engine(ctx: &Arc<ScriptCtx>) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(MAX_OPERATIONS)
        .set_max_call_levels(MAX_CALL_LEVELS)
        .set_max_string_size(MAX_STRING_BYTES)
        .set_max_array_size(MAX_ARRAY_LEN)
        .set_max_map_size(MAX_MAP_LEN)
        .set_max_expr_depths(64, 32);
    engine.disable_symbol("eval");
    // Sem `import`: o script não pode carregar outros arquivos do disco.
    engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    engine.disable_symbol("import");

    // Tempo de parede: o relógio de parede só é checado aqui, a cada operação.
    let watch = ctx.clone();
    engine.on_progress(move |_ops| match *lock(&watch.deadline) {
        Some(deadline) if Instant::now() > deadline => Some(Dynamic::UNIT),
        _ => None,
    });

    let c = ctx.clone();
    engine.on_print(move |text| c.log_line(text.to_string()));
    let c = ctx.clone();
    engine.on_debug(move |text, _src, _pos| c.log_line(text.to_string()));

    // Funções do app.
    let c = ctx.clone();
    engine.register_fn("log", move |text: &str| c.log_line(text.to_string()));
    let c = ctx.clone();
    engine.register_fn("switch_scene", move |name: &str| c.switch_scene(name));
    let c = ctx.clone();
    engine.register_fn("set_preview_scene", move |name: &str| {
        c.set_preview_scene(name)
    });
    let c = ctx.clone();
    engine.register_fn("transition", move || c.act(ScriptAction::Transition));
    let c = ctx.clone();
    engine.register_fn(
        "set_source_visible",
        move |scene: &str, source: &str, visible: bool| {
            c.set_source_visible(scene, source, visible)
        },
    );
    let c = ctx.clone();
    engine.register_fn("set_text", move |scene: &str, source: &str, text: &str| {
        c.set_text(scene, source, text)
    });
    let c = ctx.clone();
    engine.register_fn("set_mute", move |channel: &str, muted: bool| {
        c.set_mute(channel, muted)
    });
    let c = ctx.clone();
    engine.register_fn("set_volume_db", move |channel: &str, db: f64| {
        c.set_volume_db(channel, db)
    });
    let c = ctx.clone();
    engine.register_fn("start_stream", move || c.act(ScriptAction::StartStream));
    let c = ctx.clone();
    engine.register_fn("stop_stream", move || c.act(ScriptAction::StopStream));
    let c = ctx.clone();
    engine.register_fn("start_recording", move || {
        c.act(ScriptAction::StartRecording)
    });
    let c = ctx.clone();
    engine.register_fn("stop_recording", move || c.act(ScriptAction::StopRecording));
    let c = ctx.clone();
    engine.register_fn("save_replay", move || c.act(ScriptAction::SaveReplay));
    let c = ctx.clone();
    engine.register_fn("scene_names", move || c.scene_names());
    let c = ctx.clone();
    engine.register_fn("current_scene", move || c.current_scene());
    let c = ctx.clone();
    engine.register_fn("is_live", move || c.snapshot().live);
    let c = ctx.clone();
    engine.register_fn("is_recording", move || c.snapshot().recording);
    let c = ctx.clone();
    engine.register_fn("set_timer", move |id: &str, ms: i64, repeat: bool| {
        c.set_timer(id, ms, repeat)
    });
    let c = ctx.clone();
    engine.register_fn("clear_timer", move |id: &str| c.clear_timer(id));
    let c = ctx.clone();
    engine.register_fn("get_setting", move |key: &str| c.get_setting(key));
    let c = ctx.clone();
    engine.register_fn("set_setting", move |key: &str, value: Dynamic| {
        c.set_setting(key, value)
    });
    engine
}

// ------------------------------------------------------------------ Núcleo síncrono

/// Um script carregado e pronto para receber callbacks.
struct Loaded {
    ctx: Arc<ScriptCtx>,
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
    functions: HashSet<String>,
}

/// Entrada do registro: a configuração, o nome, o script rodando e o último erro.
struct Slot {
    entry: ScriptEntry,
    name: String,
    running: Option<Loaded>,
    error: Option<String>,
}

#[derive(Default)]
struct SharedView {
    statuses: Vec<ScriptStatus>,
    logs: HashMap<String, Vec<String>>,
}

/// Núcleo síncrono de execução de scripts. A [`ScriptHost`] o usa numa thread própria.
pub struct ScriptRuntime {
    backend: Arc<dyn ScriptBackend>,
    data_dir: PathBuf,
    slots: Vec<Slot>,
    view: Arc<Mutex<SharedView>>,
    callback_timeout: Duration,
}

impl ScriptRuntime {
    pub fn new(backend: Arc<dyn ScriptBackend>, data_dir: PathBuf) -> Self {
        Self {
            backend,
            data_dir,
            slots: Vec::new(),
            view: Arc::new(Mutex::new(SharedView::default())),
            callback_timeout: CALLBACK_TIMEOUT,
        }
    }

    /// Troca o prazo de parede por callback (usado em testes para isolar cada limite).
    pub fn with_callback_timeout(mut self, timeout: Duration) -> Self {
        self.callback_timeout = timeout;
        self
    }

    /// Alinha o registro com a configuração: carrega o que entrou ou mudou, descarrega o que saiu.
    pub fn sync(&mut self, entries: &[ScriptEntry], now: Instant) {
        let mut old: Vec<Slot> = std::mem::take(&mut self.slots);
        for entry in entries {
            let mut slot = match old.iter().position(|s| s.entry.id == entry.id) {
                Some(i) => old.remove(i),
                None => Slot {
                    entry: entry.clone(),
                    name: file_stem(&entry.path),
                    running: None,
                    error: None,
                },
            };
            if slot.entry != *entry {
                unload(&*self.backend, &mut slot, now);
                slot.entry = entry.clone();
                slot.name = file_stem(&entry.path);
                slot.error = None;
                if entry.enabled {
                    self.load(&mut slot, now);
                }
            } else if entry.enabled && slot.running.is_none() && slot.error.is_none() {
                self.load(&mut slot, now);
            }
            self.slots.push(slot);
        }
        for mut removed in old {
            unload(&*self.backend, &mut removed, now);
        }
        self.publish();
    }

    /// Recarrega um script (descarrega e carrega de novo, relendo o arquivo).
    pub fn reload(&mut self, script_id: &str, now: Instant) {
        if let Some(i) = self.slots.iter().position(|s| s.entry.id == script_id) {
            let slot = &mut self.slots[i];
            unload(&*self.backend, slot, now);
            slot.error = None;
            if slot.entry.enabled {
                let mut taken = std::mem::replace(slot, Slot::empty());
                self.load(&mut taken, now);
                self.slots[i] = taken;
            }
        }
        self.publish();
    }

    /// Entrega um evento a todos os scripts carregados.
    pub fn dispatch(&mut self, event: &ScriptEvent, now: Instant) {
        let (name, args) = event.callback();
        for slot in &mut self.slots {
            call_slot(&*self.backend, slot, name, args.clone(), now);
        }
        self.publish();
    }

    /// Dispara os timers vencidos em `now`.
    pub fn tick(&mut self, now: Instant) {
        for slot in &mut self.slots {
            let due = match &slot.running {
                Some(loaded) => lock(&loaded.ctx.timers).take_due(now),
                None => continue,
            };
            for id in due {
                call_slot(
                    &*self.backend,
                    slot,
                    "on_timer",
                    vec![Dynamic::from(id)],
                    now,
                );
            }
        }
        self.publish();
    }

    /// Descarrega todos os scripts (chamado ao encerrar o motor).
    pub fn shutdown(&mut self, now: Instant) {
        for slot in &mut self.slots {
            unload(&*self.backend, slot, now);
        }
        self.publish();
    }

    /// Estado atual de todos os scripts.
    pub fn statuses(&self) -> Vec<ScriptStatus> {
        self.slots
            .iter()
            .map(|slot| {
                let (state, error) = if let Some(err) = &slot.error {
                    ("error", Some(err.clone()))
                } else if !slot.entry.enabled {
                    ("disabled", None)
                } else {
                    ("active", None)
                };
                ScriptStatus {
                    id: slot.entry.id.clone(),
                    path: slot.entry.path.clone(),
                    name: slot.name.clone(),
                    enabled: slot.entry.enabled,
                    state,
                    error,
                }
            })
            .collect()
    }

    /// Linhas de log recentes de um script.
    pub fn log_lines(&self, script_id: &str) -> Vec<String> {
        lock(&self.view)
            .logs
            .get(script_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Cópia compartilhada do estado para leitura fora da thread do script.
    fn shared_view(&self) -> Arc<Mutex<SharedView>> {
        self.view.clone()
    }

    fn publish(&self) {
        let statuses = self.statuses();
        let logs = self
            .slots
            .iter()
            .filter_map(|s| {
                s.running.as_ref().map(|l| {
                    (
                        s.entry.id.clone(),
                        lock(&l.ctx.log).iter().cloned().collect::<Vec<_>>(),
                    )
                })
            })
            .collect();
        let mut view = lock(&self.view);
        view.statuses = statuses;
        view.logs = logs;
    }

    fn load(&mut self, slot: &mut Slot, now: Instant) {
        let source = match fs::read_to_string(&slot.entry.path) {
            Ok(s) => s,
            Err(e) => {
                mark_disabled(
                    &*self.backend,
                    slot,
                    format!("não foi possível ler o arquivo: {e}"),
                );
                return;
            }
        };
        let kv_path = self.data_dir.join(kv_file_name(&slot.entry.id));
        let ctx = Arc::new(ScriptCtx::new(
            self.backend.clone(),
            kv_path,
            now,
            self.callback_timeout,
        ));
        let engine = build_engine(&ctx);
        let ast = match engine.compile(&source) {
            Ok(ast) => ast,
            Err(err) => {
                let line = err
                    .1
                    .line()
                    .map(|l| format!(" na linha {l}"))
                    .unwrap_or_default();
                mark_disabled(
                    &*self.backend,
                    slot,
                    format!("erro de sintaxe{line}: {}", err.0),
                );
                return;
            }
        };
        let functions: HashSet<String> = ast.iter_functions().map(|f| f.name.to_string()).collect();
        let mut loaded = Loaded {
            ctx: ctx.clone(),
            engine,
            ast,
            scope: Scope::new(),
            functions,
        };
        // Código de topo (variáveis globais do script) roda uma vez, sob os mesmos limites.
        let top = guarded(&ctx, || {
            loaded
                .engine
                .run_ast_with_scope(&mut loaded.scope, &loaded.ast)
        });
        if let Err(err) = top {
            match classify(&err) {
                Failure::Violation(msg) => {
                    mark_disabled(&*self.backend, slot, msg);
                    return;
                }
                Failure::Ordinary(msg) => ctx.warn(format!("erro no carregamento: {msg}")),
            }
        }
        slot.running = Some(loaded);
        slot.error = None;
        call_slot(&*self.backend, slot, "on_load", Vec::new(), now);
    }
}

impl Slot {
    fn empty() -> Self {
        Self {
            entry: ScriptEntry::default(),
            name: String::new(),
            running: None,
            error: None,
        }
    }
}

/// Descarrega o script (chamando `on_unload` se ele estiver rodando).
fn unload(backend: &dyn ScriptBackend, slot: &mut Slot, now: Instant) {
    if slot.running.is_some() {
        call_slot(backend, slot, "on_unload", Vec::new(), now);
    }
    slot.running = None;
}

/// Marca o script como desativado por erro e avisa o backend para desmarcá-lo na configuração.
fn mark_disabled(backend: &dyn ScriptBackend, slot: &mut Slot, message: String) {
    slot.running = None;
    slot.entry.enabled = false;
    let full = format!("{message}. O script foi desativado; corrija-o e clique em ativar.");
    backend.script_disabled(&slot.entry.id, &full);
    slot.error = Some(full);
}

/// Chama um callback se o script estiver rodando e definir a função. Erros comuns vão para o
/// log do script; estouro de limite desativa o script.
fn call_slot(
    backend: &dyn ScriptBackend,
    slot: &mut Slot,
    name: &str,
    args: Vec<Dynamic>,
    now: Instant,
) {
    let Some(loaded) = slot.running.as_mut() else {
        return;
    };
    if !loaded.functions.contains(name) {
        return;
    }
    *lock(&loaded.ctx.now) = now;
    let ctx = loaded.ctx.clone();
    let result = guarded(&ctx, || {
        loaded
            .engine
            .call_fn::<Dynamic>(&mut loaded.scope, &loaded.ast, name, args)
    });
    if let Err(err) = result {
        match classify(&err) {
            Failure::Ordinary(msg) => ctx.warn(format!("erro em {name}: {msg}")),
            Failure::Violation(msg) => mark_disabled(backend, slot, msg),
        }
    }
}

/// Roda `f` com o prazo de parede do callback armado e o desarma ao final.
fn guarded<T>(
    ctx: &Arc<ScriptCtx>,
    f: impl FnOnce() -> Result<T, Box<EvalAltResult>>,
) -> Result<T, Box<EvalAltResult>> {
    *lock(&ctx.deadline) = Some(Instant::now() + ctx.timeout);
    let result = f();
    *lock(&ctx.deadline) = None;
    result
}

fn file_stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

// ------------------------------------------------------------------ Thread dedicada

enum Msg {
    Sync(Vec<ScriptEntry>),
    Reload(String),
    Event(ScriptEvent),
    Shutdown,
}

/// Dono da thread de scripts. Envia configuração e eventos sem bloquear quem chama.
pub struct ScriptHost {
    tx: mpsc::Sender<Msg>,
    view: Arc<Mutex<SharedView>>,
    worker: Option<JoinHandle<()>>,
}

impl ScriptHost {
    /// Inicia a thread. `data_dir` guarda o armazenamento chave/valor de cada script.
    pub fn spawn(backend: Arc<dyn ScriptBackend>, data_dir: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<Msg>();
        let mut runtime = ScriptRuntime::new(backend, data_dir);
        let view = runtime.shared_view();
        let worker = std::thread::Builder::new()
            .name("prismcast-scripts".into())
            .spawn(move || loop {
                match rx.recv_timeout(TICK) {
                    Ok(Msg::Sync(entries)) => runtime.sync(&entries, Instant::now()),
                    Ok(Msg::Reload(id)) => runtime.reload(&id, Instant::now()),
                    Ok(Msg::Event(ev)) => runtime.dispatch(&ev, Instant::now()),
                    Ok(Msg::Shutdown) => {
                        runtime.shutdown(Instant::now());
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        runtime.shutdown(Instant::now());
                        break;
                    }
                }
                runtime.tick(Instant::now());
            })
            .ok();
        Self { tx, view, worker }
    }

    pub fn sync(&self, entries: Vec<ScriptEntry>) {
        let _ = self.tx.send(Msg::Sync(entries));
    }

    pub fn reload(&self, script_id: &str) {
        let _ = self.tx.send(Msg::Reload(script_id.to_string()));
    }

    pub fn send_event(&self, event: ScriptEvent) {
        let _ = self.tx.send(Msg::Event(event));
    }

    pub fn statuses(&self) -> Vec<ScriptStatus> {
        lock(&self.view).statuses.clone()
    }

    pub fn log_lines(&self, script_id: &str) -> Vec<String> {
        lock(&self.view)
            .logs
            .get(script_id)
            .cloned()
            .unwrap_or_default()
    }
}

impl Drop for ScriptHost {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Backend de teste: grava ações, guarda o estado e registra scripts desativados.
    #[derive(Default)]
    struct RecordingBackend {
        actions: Mutex<Vec<ScriptAction>>,
        snapshot: Mutex<ScriptSnapshot>,
        disabled: Mutex<Vec<(String, String)>>,
    }

    impl RecordingBackend {
        fn with_snapshot(snapshot: ScriptSnapshot) -> Arc<Self> {
            Arc::new(Self {
                snapshot: Mutex::new(snapshot),
                ..Self::default()
            })
        }

        fn actions(&self) -> Vec<ScriptAction> {
            lock(&self.actions).clone()
        }

        fn disabled(&self) -> Vec<(String, String)> {
            lock(&self.disabled).clone()
        }
    }

    impl ScriptBackend for RecordingBackend {
        fn snapshot(&self) -> ScriptSnapshot {
            lock(&self.snapshot).clone()
        }
        fn execute(&self, action: ScriptAction) {
            lock(&self.actions).push(action);
        }
        fn script_disabled(&self, script_id: &str, message: &str) {
            lock(&self.disabled).push((script_id.to_string(), message.to_string()));
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "prismcast-scripts-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Grava um script em `dir` e devolve a entrada de configuração correspondente.
    fn script(dir: &Path, id: &str, source: &str) -> ScriptEntry {
        let path = dir.join(format!("{id}.rhai"));
        fs::write(&path, source).unwrap();
        ScriptEntry {
            id: id.to_string(),
            path: path.to_string_lossy().into_owned(),
            enabled: true,
        }
    }

    fn studio_snapshot() -> ScriptSnapshot {
        ScriptSnapshot {
            scenes: vec![
                SceneInfo {
                    id: "s1".into(),
                    name: "Live".into(),
                    items: vec![
                        ItemInfo {
                            id: "i1".into(),
                            name: "Camera".into(),
                            is_text: false,
                        },
                        ItemInfo {
                            id: "i2".into(),
                            name: "Titulo".into(),
                            is_text: true,
                        },
                    ],
                },
                SceneInfo {
                    id: "s2".into(),
                    name: "BRB".into(),
                    items: vec![ItemInfo {
                        id: "i3".into(),
                        name: "Camera".into(),
                        is_text: false,
                    }],
                },
            ],
            active_scene_id: "s1".into(),
            channels: vec![ChannelInfo {
                id: "c1".into(),
                name: "Mic".into(),
            }],
            live: false,
            recording: false,
        }
    }

    fn runtime(backend: &Arc<RecordingBackend>, dir: &Path) -> ScriptRuntime {
        ScriptRuntime::new(backend.clone(), dir.join("data"))
    }

    fn state_of(rt: &ScriptRuntime, id: &str) -> ScriptStatus {
        rt.statuses().into_iter().find(|s| s.id == id).unwrap()
    }

    #[test]
    fn infinite_loop_is_stopped_and_script_disabled() {
        let dir = temp_dir("loop");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        // Prazo de parede folgado: este teste cobre só o limite de instruções. Com o prazo
        // padrão (200 ms), uma máquina carregada estoura o tempo antes das instruções.
        let mut rt = runtime(&backend, &dir).with_callback_timeout(Duration::from_secs(120));
        let now = Instant::now();
        rt.sync(
            &[script(&dir, "a", "fn on_stream_started() { loop {} }")],
            now,
        );
        assert_eq!(state_of(&rt, "a").state, "active");

        rt.dispatch(&ScriptEvent::StreamStarted, now);

        let status = state_of(&rt, "a");
        assert_eq!(status.state, "error");
        assert!(status.error.unwrap().contains("instruções demais"));
        assert_eq!(backend.disabled().len(), 1);
        assert_eq!(backend.disabled()[0].0, "a");
        // Desativado: próximo evento não chama o script.
        rt.dispatch(&ScriptEvent::StreamStarted, now);
        assert_eq!(backend.disabled().len(), 1);
    }

    #[test]
    fn import_of_other_files_is_refused() {
        let dir = temp_dir("import");
        std::fs::write(dir.join("outro.rhai"), "fn segredo() { 42 }").unwrap();
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        // Caminho absoluto: o resolvedor padrão do Rhai carregaria este arquivo.
        let target = dir.join("outro").to_string_lossy().replace('\\', "/");
        let src =
            format!(r#"import "{target}" as o; fn on_load() {{ log(o::segredo().to_string()); }}"#);
        rt.sync(&[script(&dir, "a", &src)], Instant::now());
        assert_eq!(state_of(&rt, "a").state, "error");
    }

    /// O prazo de parede para um callback lento mesmo antes do limite de instruções.
    #[test]
    fn wall_clock_timeout_stops_slow_callback() {
        let dir = temp_dir("timeout");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir).with_callback_timeout(Duration::from_millis(1));
        let now = Instant::now();
        rt.sync(
            &[script(&dir, "a", "fn on_stream_started() { loop {} }")],
            now,
        );
        rt.dispatch(&ScriptEvent::StreamStarted, now);
        let status = state_of(&rt, "a");
        assert_eq!(status.state, "error");
        assert!(status.error.unwrap().contains("demorou demais"));
    }

    #[test]
    fn huge_string_is_refused_and_script_disabled() {
        let dir = temp_dir("string");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let src = r#"fn on_load() { let s = "x"; loop { s += s; } }"#;
        rt.sync(&[script(&dir, "a", src)], Instant::now());

        let status = state_of(&rt, "a");
        assert_eq!(status.state, "error");
        assert!(status.error.unwrap().contains("dados grandes demais"));
    }

    #[test]
    fn callbacks_receive_arguments() {
        let dir = temp_dir("args");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_chat_message(p, u, t) { log(p + "|" + u + "|" + t); }
                   fn on_scene_changed(n) { log("cena:" + n); }"#,
            )],
            now,
        );
        rt.dispatch(
            &ScriptEvent::ChatMessage {
                platform: "twitch".into(),
                user: "ana".into(),
                text: "oi".into(),
            },
            now,
        );
        rt.dispatch(&ScriptEvent::SceneChanged("BRB".into()), now);
        assert_eq!(rt.log_lines("a"), vec!["twitch|ana|oi", "cena:BRB"]);
    }

    #[test]
    fn host_functions_issue_expected_actions_with_case_insensitive_names() {
        let dir = temp_dir("host");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let src = r#"
            fn on_load() {
                switch_scene("live");
                set_preview_scene("brb");
                set_source_visible("BRB", "CAMERA", false);
                set_text("live", "titulo", "Oi");
                set_mute("mic", true);
                set_volume_db("MIC", -6.0);
                transition();
                start_stream();
            }"#;
        rt.sync(&[script(&dir, "a", src)], Instant::now());
        assert_eq!(
            backend.actions(),
            vec![
                ScriptAction::SetActiveScene {
                    scene_id: "s1".into()
                },
                ScriptAction::SetPreviewScene {
                    scene_id: "s2".into()
                },
                ScriptAction::SetItemVisible {
                    scene_id: "s2".into(),
                    item_id: "i3".into(),
                    visible: false,
                },
                ScriptAction::SetItemText {
                    scene_id: "s1".into(),
                    item_id: "i2".into(),
                    text: "Oi".into(),
                },
                ScriptAction::SetChannelMute {
                    channel_id: "c1".into(),
                    muted: true,
                },
                ScriptAction::SetChannelVolume {
                    channel_id: "c1".into(),
                    volume_db: -6.0,
                },
                ScriptAction::Transition,
                ScriptAction::StartStream,
            ]
        );
    }

    #[test]
    fn unknown_names_log_a_warning_instead_of_failing() {
        let dir = temp_dir("unknown");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_load() { switch_scene("Nada"); set_mute("Fantasma", true); }"#,
            )],
            Instant::now(),
        );
        assert!(backend.actions().is_empty());
        let log = rt.log_lines("a");
        assert!(log.iter().any(|l| l.contains("cena 'Nada' não encontrada")));
        assert!(log.iter().any(|l| l.contains("canal de áudio 'Fantasma'")));
        assert_eq!(state_of(&rt, "a").state, "active");
    }

    #[test]
    fn set_text_refuses_sources_that_are_not_text() {
        let dir = temp_dir("not-text");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_load() { set_text("Live", "Camera", "x"); }"#,
            )],
            Instant::now(),
        );
        assert!(backend.actions().is_empty());
        assert!(rt
            .log_lines("a")
            .iter()
            .any(|l| l.contains("não é uma fonte de texto")));
    }

    #[test]
    fn actions_are_rate_limited_per_second() {
        let dir = temp_dir("rate");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        rt.sync(
            &[script(
                &dir,
                "a",
                "fn on_load() { for i in 0..50 { transition(); } }",
            )],
            now,
        );
        assert_eq!(backend.actions().len(), ACTIONS_PER_SECOND);
        assert!(rt
            .log_lines("a")
            .iter()
            .any(|l| l.contains("limite de 20 ações por segundo")));
    }

    #[test]
    fn rate_limiter_window_slides() {
        let mut limiter = RateLimiter::new(2);
        let t0 = Instant::now();
        assert!(limiter.allow(t0));
        assert!(limiter.allow(t0));
        assert!(!limiter.allow(t0 + Duration::from_millis(500)));
        assert!(limiter.allow(t0 + Duration::from_millis(1000)));
    }

    #[test]
    fn timers_fire_with_injected_time() {
        let dir = temp_dir("timers");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let t0 = Instant::now();
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_load() { set_timer("t1", 100, false); set_timer("r", 50, true); }
                   fn on_timer(id) { log("tick " + id); }"#,
            )],
            t0,
        );
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        rt.tick(at(60));
        assert_eq!(rt.log_lines("a"), vec!["tick r"]);
        rt.tick(at(110));
        assert_eq!(rt.log_lines("a"), vec!["tick r", "tick t1", "tick r"]);
        rt.tick(at(200));
        let log = rt.log_lines("a");
        assert_eq!(log.iter().filter(|l| *l == "tick t1").count(), 1);
        assert_eq!(log.iter().filter(|l| *l == "tick r").count(), 3);
    }

    #[test]
    fn timer_scheduler_rules() {
        let t0 = Instant::now();
        let mut timers = TimerScheduler::default();
        assert!(timers.set("x", 5, false, t0).is_err());
        assert!(timers.set("x", 10, false, t0).is_ok());
        assert!(timers.clear("x"));
        assert!(!timers.clear("x"));
        for i in 0..MAX_TIMERS {
            timers.set(&format!("t{i}"), 10, false, t0).unwrap();
        }
        assert!(timers.set("extra", 10, false, t0).is_err());
        // Reagendar um id existente não conta como novo timer.
        assert!(timers.set("t0", 20, false, t0).is_ok());
        assert_eq!(timers.len(), MAX_TIMERS);
        assert!(timers.take_due(t0).is_empty());
    }

    #[test]
    fn syntax_error_is_reported_without_crashing() {
        let dir = temp_dir("syntax");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        rt.sync(
            &[
                script(&dir, "ruim", "fn on_load( {"),
                script(&dir, "bom", r#"fn on_load() { log("ok"); }"#),
            ],
            Instant::now(),
        );
        let bad = state_of(&rt, "ruim");
        assert_eq!(bad.state, "error");
        assert!(bad.error.unwrap().contains("erro de sintaxe"));
        assert_eq!(state_of(&rt, "bom").state, "active");
        assert_eq!(rt.log_lines("bom"), vec!["ok"]);
        assert_eq!(backend.disabled().len(), 1);
    }

    #[test]
    fn ordinary_runtime_error_keeps_script_active() {
        let dir = temp_dir("throw");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_stream_started() { throw "boom"; }"#,
            )],
            now,
        );
        rt.dispatch(&ScriptEvent::StreamStarted, now);
        assert_eq!(state_of(&rt, "a").state, "active");
        assert!(rt.log_lines("a").iter().any(|l| l.contains("boom")));
        assert!(backend.disabled().is_empty());
    }

    #[test]
    fn dispatch_reaches_stream_callbacks() {
        let dir = temp_dir("dispatch");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        rt.sync(
            &[script(
                &dir,
                "a",
                r#"fn on_stream_started() { switch_scene("BRB"); }
                   fn on_stream_stopped() { switch_scene("Live"); }"#,
            )],
            now,
        );
        rt.dispatch(&ScriptEvent::StreamStarted, now);
        rt.dispatch(&ScriptEvent::StreamStopped, now);
        assert_eq!(
            backend.actions(),
            vec![
                ScriptAction::SetActiveScene {
                    scene_id: "s2".into()
                },
                ScriptAction::SetActiveScene {
                    scene_id: "s1".into()
                },
            ]
        );
    }

    #[test]
    fn settings_survive_a_new_runtime() {
        let dir = temp_dir("kv");
        let entry = script(
            &dir,
            "a",
            r#"fn on_load() {
                   let v = get_setting("contador");
                   if v == () { set_setting("contador", "1"); log("primeira"); }
                   else { log("antes:" + v); set_setting("contador", "2"); }
               }"#,
        );
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut first = runtime(&backend, &dir);
        first.sync(std::slice::from_ref(&entry), Instant::now());
        assert_eq!(first.log_lines("a"), vec!["primeira"]);
        drop(first);

        let mut second = runtime(&backend, &dir);
        second.sync(&[entry], Instant::now());
        assert_eq!(second.log_lines("a"), vec!["antes:1"]);
    }

    #[test]
    fn disabling_unloads_and_calls_on_unload() {
        let dir = temp_dir("unload");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        let mut entry = script(&dir, "a", "fn on_unload() { switch_scene(\"BRB\"); }");
        rt.sync(std::slice::from_ref(&entry), now);
        entry.enabled = false;
        rt.sync(std::slice::from_ref(&entry), now);
        assert_eq!(
            backend.actions(),
            vec![ScriptAction::SetActiveScene {
                scene_id: "s2".into()
            }]
        );
        assert_eq!(state_of(&rt, "a").state, "disabled");
    }

    #[test]
    fn event_mapper_detects_transitions() {
        let mut mapper = ScriptEventMapper::default();
        let on = serde_json::json!({ "active": true });
        let off = serde_json::json!({ "active": false });
        // Primeiro estado conhecido não gera evento; depois só as mudanças.
        assert!(mapper.map("multistream:status", &off).is_empty());
        assert_eq!(
            mapper.map("multistream:status", &on),
            vec![ScriptEvent::StreamStarted]
        );
        assert!(mapper.map("multistream:status", &on).is_empty());
        assert_eq!(
            mapper.map("multistream:status", &off),
            vec![ScriptEvent::StreamStopped]
        );

        let rec_off = serde_json::json!({ "recording": false });
        let rec_on = serde_json::json!({ "recording": true });
        assert!(mapper.map("recorder:status", &rec_off).is_empty());
        assert_eq!(
            mapper.map("recorder:status", &rec_on),
            vec![ScriptEvent::RecordingStarted]
        );
    }

    #[test]
    fn event_mapper_maps_scene_and_chat() {
        let mut mapper = ScriptEventMapper::default();
        let settings = |active: &str| {
            serde_json::json!({
                "scenes": {
                    "activeSceneId": active,
                    "scenes": [{ "id": "s1", "name": "Live" }, { "id": "s2", "name": "BRB" }]
                }
            })
        };
        assert!(mapper.map("settings:changed", &settings("s1")).is_empty());
        assert_eq!(
            mapper.map("settings:changed", &settings("s2")),
            vec![ScriptEvent::SceneChanged("BRB".into())]
        );
        assert!(mapper.map("settings:changed", &settings("s2")).is_empty());

        let chat = serde_json::json!({
            "t": "messages",
            "messages": [
                {
                    "platform": "twitch",
                    "kind": "msg",
                    "user": "ana",
                    "fragments": [{ "t": "text", "text": "oi " }, { "t": "emote", "name": "Kappa" }]
                },
                { "platform": "kick", "kind": "event", "user": "x", "fragments": [] }
            ]
        });
        assert_eq!(
            mapper.map("multichat:event", &chat),
            vec![ScriptEvent::ChatMessage {
                platform: "twitch".into(),
                user: "ana".into(),
                text: "oi Kappa".into(),
            }]
        );
        assert!(mapper
            .map("multichat:event", &serde_json::json!({ "t": "delete" }))
            .is_empty());
    }

    #[test]
    fn kv_file_name_is_path_safe() {
        assert_eq!(kv_file_name("../etc/x"), "___etc_x.json");
        assert_eq!(kv_file_name("abc-123_Z"), "abc-123_Z.json");
    }

    #[test]
    fn documented_examples_load_and_run() {
        let dir = temp_dir("examples");
        let mut snapshot = studio_snapshot();
        snapshot.scenes.push(SceneInfo {
            id: "s3".into(),
            name: "Inicio".into(),
            items: vec![ItemInfo {
                id: "i9".into(),
                name: "Contador".into(),
                is_text: true,
            }],
        });
        let backend = RecordingBackend::with_snapshot(snapshot);
        let mut rt = runtime(&backend, &dir);
        let now = Instant::now();
        let entries: Vec<ScriptEntry> = EXAMPLES
            .iter()
            .enumerate()
            .map(|(i, (_, src))| script(&dir, &format!("ex{i}"), src))
            .collect();
        rt.sync(&entries, now);
        for i in 0..EXAMPLES.len() {
            assert_eq!(state_of(&rt, &format!("ex{i}")).state, "active");
        }
        // Contador: o timer começa a contar a partir de 60.
        rt.tick(now + Duration::from_millis(1100));
        assert_eq!(
            backend.actions().last(),
            Some(&ScriptAction::SetItemText {
                scene_id: "s3".into(),
                item_id: "i9".into(),
                text: "59".into(),
            })
        );
    }

    #[test]
    fn host_thread_runs_and_shuts_down() {
        let dir = temp_dir("host-thread");
        let backend = RecordingBackend::with_snapshot(studio_snapshot());
        let host = ScriptHost::spawn(backend.clone(), dir.join("data"));
        host.sync(vec![script(
            &dir,
            "a",
            r#"fn on_stream_started() { start_recording(); }"#,
        )]);
        host.send_event(ScriptEvent::StreamStarted);
        // A thread é assíncrona: espera o efeito chegar (com teto de tempo).
        let deadline = Instant::now() + Duration::from_secs(5);
        while backend.actions().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(backend.actions(), vec![ScriptAction::StartRecording]);
        assert_eq!(host.statuses().len(), 1);
        drop(host);
    }
}

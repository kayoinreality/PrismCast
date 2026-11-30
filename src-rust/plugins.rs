//! Plugins WASM (Fase 5): módulos WebAssembly core com ABI JSON versionada (v1).
//!
//! Cada plugin é uma pasta `<config>/PrismCast/plugins/<id>/` com `plugin.json` (manifesto) e
//! `plugin.wasm`. O runtime é `wasmtime` (Cranelift, sem Component Model e sem WASI): o plugin
//! só enxerga os imports `prismcast.log`, `prismcast.call` e `prismcast.now_ms`.
//!
//! Garantias:
//! - **Isolamento**: cada chamada tem orçamento de combustível (fuel) e prazo por época; a
//!   memória linear é limitada a [`MEMORY_LIMIT_BYTES`]. Um trap ou estouro de orçamento desativa
//!   só aquele plugin, com mensagem em português, sem derrubar o aplicativo.
//! - **Permissões**: `frames` (filtros de vídeo e fontes), `audio` (filtros de áudio),
//!   `commands` (import `call`, filtrado por [`check_call`]) e `events` (recebe eventos do motor).
//! - **Tempo real**: filtros de áudio rodam no loop do mixer com orçamento de
//!   [`AUDIO_BUDGET`]; estouros repetidos desligam o filtro com aviso.
//!
//! O contrato completo (exports, imports, JSON) está em `docs/plugins.md`.

use crate::protocol::{PluginEntry, PluginFilterRef};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wasmtime::{
    Caller, Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TypedFunc,
};

/// Versão da ABI implementada por este binário (`pc_api_version()` deve devolver o mesmo valor).
pub const API_VERSION: u32 = 1;
pub const PERM_FRAMES: &str = "frames";
pub const PERM_AUDIO: &str = "audio";
pub const PERM_COMMANDS: &str = "commands";
pub const PERM_EVENTS: &str = "events";
pub const KNOWN_PERMISSIONS: [&str; 4] = [PERM_FRAMES, PERM_AUDIO, PERM_COMMANDS, PERM_EVENTS];

/// Teto de memória linear por plugin.
pub const MEMORY_LIMIT_BYTES: usize = 256 << 20;
/// Tamanho máximo do `plugin.wasm`.
pub const MAX_WASM_BYTES: u64 = 32 << 20;
/// Tamanho máximo de um pacote `.zip` / `.pcplugin` descompactado.
pub const MAX_PACKAGE_BYTES: u64 = 64 << 20;
/// Orçamento de tempo de cada chamada de filtro de áudio no loop do mixer.
pub const AUDIO_BUDGET: Duration = Duration::from_millis(2);
/// Estouros consecutivos do orçamento de áudio que desligam o filtro.
pub const AUDIO_OVERRUN_LIMIT: u32 = 50;

const FUEL_INIT: u64 = 200_000_000;
const FUEL_FRAME: u64 = 800_000_000;
const FUEL_AUDIO: u64 = 4_000_000;
const FUEL_EVENT: u64 = 50_000_000;
const FUEL_CALL: u64 = 100_000_000;
/// Período do relógio de épocas (interrupção por tempo de parede).
const EPOCH_PERIOD: Duration = Duration::from_millis(10);
const EPOCH_TICKS_CALL: u64 = 200; // ~2 s
const EPOCH_TICKS_AUDIO: u64 = 2; // ~20 ms: a limitação real de tempo é o orçamento de áudio
const EVENT_QUEUE: usize = 256;

const SLOT_FRAME: usize = 0;
const SLOT_PARAMS: usize = 1;
const SLOT_AUDIO: usize = 2;

/// Comandos do motor que um plugin com a permissão "commands" pode chamar (lista de permitidos).
/// Tudo o que não está aqui é recusado: destinos, chaves, ajustes, atualizador, firewall,
/// importação, perfis, scripts, outros plugins e início/fim de transmissão.
const ALLOWED_METHODS: &[&str] = &[
    "app.info",
    "app_info",
    "multistream.status",
    "multistream_status",
    "recorder.status",
    "recorder_status",
    "recorder.start",
    "recorder_start",
    "recorder.stop",
    "recorder_stop",
    "recorder.pause",
    "recorder_pause",
    "recorder.resume",
    "recorder_resume",
    "recorder.saveReplay",
    "recorder_save_replay",
    "studio.setSceneItemEnabled",
    "studio_set_scene_item_enabled",
    "studio.triggerTransition",
    "studio_trigger_transition",
    "audio.levels",
    "audio_levels",
    "audio.statuses",
    "audio_statuses",
    "audio.setChannelMute",
    "audio_set_channel_mute",
    "audio.setChannelVolume",
    "audio_set_channel_volume",
    "virtualCam.status",
    "virtual_cam_status",
    "twitch.sendChat",
    "twitch_send_chat",
];

// ----------------------------------------------------------------------------- Manifesto

/// `plugin.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub api_version: u32,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub provides: Provides,
    #[serde(default)]
    pub settings_schema: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Provides {
    pub video_filters: Vec<FilterDecl>,
    pub audio_filters: Vec<FilterDecl>,
    pub sources: Vec<FilterDecl>,
}

/// Um filtro ou fonte declarado: `kind` é o identificador usado pela ABI e nas referências.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FilterDecl {
    pub kind: String,
    pub name: String,
    /// Esquema dos parâmetros (`{ "fields": [...] }`, mesmo formato de `settingsSchema`).
    pub params: Option<Value>,
}

/// Interpreta e valida um `plugin.json`.
pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let m: Manifest =
        serde_json::from_str(text).map_err(|e| format!("plugin.json inválido: {e}"))?;
    validate_manifest(&m)?;
    Ok(m)
}

fn valid_ident(s: &str, max: usize) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

/// Regras do manifesto: id seguro (vira nome de pasta), versão de API, permissões conhecidas,
/// tipos declarados com a permissão correspondente e esquemas bem formados.
pub fn validate_manifest(m: &Manifest) -> Result<(), String> {
    if !valid_ident(&m.id, 64) {
        return Err(
            "id do plugin inválido: use letras minúsculas, dígitos, '.', '_' ou '-'.".into(),
        );
    }
    if m.name.trim().is_empty() || m.name.chars().count() > 80 {
        return Err("nome do plugin ausente ou longo demais (máximo 80 caracteres).".into());
    }
    if m.version.trim().is_empty() || m.version.len() > 32 {
        return Err("versão do plugin ausente ou longa demais.".into());
    }
    if m.api_version != API_VERSION {
        return Err(format!(
            "versão de API {} não suportada (este PrismCast usa a versão {API_VERSION}).",
            m.api_version
        ));
    }
    for (i, p) in m.permissions.iter().enumerate() {
        if !KNOWN_PERMISSIONS.contains(&p.as_str()) {
            return Err(format!("permissão desconhecida: '{p}'."));
        }
        if m.permissions[..i].contains(p) {
            return Err(format!("permissão repetida: '{p}'."));
        }
    }
    let has = |p: &str| m.permissions.iter().any(|x| x == p);
    let groups = [
        ("videoFilters", &m.provides.video_filters, PERM_FRAMES),
        ("sources", &m.provides.sources, PERM_FRAMES),
        ("audioFilters", &m.provides.audio_filters, PERM_AUDIO),
    ];
    for (group, decls, perm) in groups {
        if !decls.is_empty() && !has(perm) {
            return Err(format!(
                "'provides.{group}' exige a permissão '{perm}' no manifesto."
            ));
        }
        for (i, d) in decls.iter().enumerate() {
            if !valid_ident(&d.kind, 40) {
                return Err(format!("tipo inválido em '{group}': '{}'.", d.kind));
            }
            if decls[..i].iter().any(|o| o.kind == d.kind) {
                return Err(format!("tipo repetido em '{group}': '{}'.", d.kind));
            }
            if let Some(schema) = &d.params {
                validate_schema(schema)?;
            }
        }
    }
    if let Some(schema) = &m.settings_schema {
        validate_schema(schema)?;
    }
    Ok(())
}

/// Esquema de ajustes: `{ "fields": [ { key, label, type, default, min, max, step, options } ] }`
/// com tipos `number`, `boolean`, `string`, `enum` (exige `options`) e `color` (`#RRGGBB`).
pub fn validate_schema(schema: &Value) -> Result<(), String> {
    let fields = schema
        .get("fields")
        .and_then(Value::as_array)
        .ok_or("esquema de ajustes sem a lista 'fields'.")?;
    for f in fields {
        let key = f.get("key").and_then(Value::as_str).unwrap_or("");
        if !valid_ident(key, 40) {
            return Err(format!("campo de ajustes com chave inválida: '{key}'."));
        }
        match f.get("type").and_then(Value::as_str) {
            Some("number" | "boolean" | "string" | "color") => {}
            Some("enum") => {
                let ok = f
                    .get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|o| !o.is_empty());
                if !ok {
                    return Err(format!("campo '{key}' do tipo enum exige 'options'."));
                }
            }
            other => {
                return Err(format!(
                    "campo '{key}' com tipo não suportado: {}.",
                    other.unwrap_or("(ausente)")
                ))
            }
        }
    }
    Ok(())
}

/// Confere valores de ajustes contra o esquema declarado (tipos e enumerações).
pub fn validate_settings(schema: Option<&Value>, values: &Value) -> Result<(), String> {
    let Some(schema) = schema else {
        return Ok(());
    };
    let obj = values
        .as_object()
        .ok_or("os ajustes devem ser um objeto.")?;
    let fields = schema.get("fields").and_then(Value::as_array);
    for f in fields.into_iter().flatten() {
        let key = f.get("key").and_then(Value::as_str).unwrap_or("");
        let Some(v) = obj.get(key) else { continue };
        let ok = match f.get("type").and_then(Value::as_str) {
            Some("number") => v.is_number(),
            Some("boolean") => v.is_boolean(),
            Some("string") => v.is_string(),
            Some("color") => v.as_str().is_some_and(|s| {
                s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
            }),
            Some("enum") => f
                .get("options")
                .and_then(Value::as_array)
                .is_some_and(|o| o.iter().any(|opt| opt.get("value") == Some(v))),
            _ => true,
        };
        if !ok {
            return Err(format!("valor inválido para o ajuste '{key}'."));
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------------- ABI

/// Empacota `(ptr, len)` no `i64` de retorno: `ptr << 32 | len`.
pub fn pack(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | len as u64) as i64
}

/// Inverso de [`pack`].
pub fn unpack(v: i64) -> (u32, u32) {
    let u = v as u64;
    ((u >> 32) as u32, (u & 0xffff_ffff) as u32)
}

/// Ponte para os comandos do motor (`AppEngine::handle_command`), usada pelo import `call`.
pub trait CommandBridge: Send + Sync {
    fn call(&self, method: &str, params: Value) -> Value;
}

/// Decide se um plugin pode executar um comando via `prismcast.call`.
///
/// Exige a permissão `commands`, recusa métodos ligados a segredos, chaves, ajustes e arquivos
/// e recusa caminhos fora da pasta de dados do próprio plugin.
pub fn check_call(permissions: &[String], data_dir: &Path, request: &Value) -> Result<(), String> {
    if !permissions.iter().any(|p| p == PERM_COMMANDS) {
        return Err("permissão 'commands' não concedida".into());
    }
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .ok_or("requisição sem 'method'")?;
    if method.is_empty()
        || method.len() > 64
        || !method
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    {
        return Err("nome de comando inválido".into());
    }
    if !ALLOWED_METHODS.contains(&method) {
        return Err(format!("comando '{method}' não permitido a plugins"));
    }
    let params = request.get("params").unwrap_or(&Value::Null);
    check_paths(params, data_dir)
}

fn check_paths(v: &Value, data_dir: &Path) -> Result<(), String> {
    match v {
        Value::String(s) => {
            let looks_like_path = s.starts_with('/')
                || s.starts_with('\\')
                || (s.len() > 2 && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'\\')
                || s.split(['/', '\\']).any(|seg| seg == "..");
            if looks_like_path && !Path::new(s).starts_with(data_dir) {
                return Err("caminho fora da pasta de dados do plugin".into());
            }
            Ok(())
        }
        Value::Array(items) => items.iter().try_for_each(|i| check_paths(i, data_dir)),
        Value::Object(map) => map.values().try_for_each(|i| check_paths(i, data_dir)),
        _ => Ok(()),
    }
}

fn trap_text(e: &wasmtime::Error) -> String {
    let s = format!("{e:#}");
    let low = s.to_ascii_lowercase();
    if low.contains("fuel") {
        "tempo de processamento esgotado (limite de instruções)".into()
    } else if low.contains("epoch") || low.contains("interrupt") {
        "tempo limite excedido".into()
    } else if low.contains("memory") && low.contains("limit") {
        "limite de memória excedido".into()
    } else {
        format!("falha do plugin: {s}")
    }
}

struct HostState {
    plugin_id: String,
    permissions: Vec<String>,
    data_dir: PathBuf,
    bridge: Option<Arc<dyn CommandBridge>>,
    limits: StoreLimits,
    log_count: u32,
}

fn guest_memory(caller: &mut Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory").and_then(|e| e.into_memory())
}

fn host_log(mut caller: Caller<'_, HostState>, level: i32, ptr: i32, len: i32) {
    let Some(mem) = guest_memory(&mut caller) else {
        return;
    };
    let len = len.clamp(0, 4096) as usize;
    let mut buf = vec![0u8; len];
    if mem.read(&caller, ptr.max(0) as usize, &mut buf).is_err() {
        return;
    }
    let state = caller.data_mut();
    if state.log_count >= 10_000 {
        return;
    }
    state.log_count += 1;
    let msg = String::from_utf8_lossy(&buf);
    let id = state.plugin_id.clone();
    match level {
        0 | 1 => log::debug!(target: "plugin", "[{id}] {msg}"),
        2 => log::info!(target: "plugin", "[{id}] {msg}"),
        3 => log::warn!(target: "plugin", "[{id}] {msg}"),
        _ => log::error!(target: "plugin", "[{id}] {msg}"),
    }
}

/// Escreve `value` na memória do convidado (via `pc_alloc`) e devolve o `i64` empacotado.
fn respond(caller: &mut Caller<'_, HostState>, value: &Value) -> i64 {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let Some(mem) = guest_memory(caller) else {
        return 0;
    };
    let Some(alloc) = caller.get_export("pc_alloc").and_then(|e| e.into_func()) else {
        return 0;
    };
    let Ok(alloc) = alloc.typed::<i32, i32>(&*caller) else {
        return 0;
    };
    let Ok(ptr) = alloc.call(&mut *caller, bytes.len() as i32) else {
        return 0;
    };
    if mem.write(&mut *caller, ptr as usize, &bytes).is_err() {
        return 0;
    }
    pack(ptr as u32, bytes.len() as u32)
}

fn host_call(mut caller: Caller<'_, HostState>, ptr: i32, len: i32) -> i64 {
    let Some(mem) = guest_memory(&mut caller) else {
        return 0;
    };
    let len = len.clamp(0, 1 << 20) as usize;
    let mut buf = vec![0u8; len];
    let request: Value = if mem.read(&caller, ptr.max(0) as usize, &mut buf).is_ok() {
        serde_json::from_slice(&buf).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let state = caller.data();
    let response = match check_call(&state.permissions, &state.data_dir, &request) {
        Err(e) => json!({ "ok": false, "error": e }),
        Ok(()) => match state.bridge.clone() {
            None => json!({ "ok": false, "error": "motor indisponível" }),
            Some(bridge) => {
                let method = request.get("method").and_then(Value::as_str).unwrap_or("");
                let params = request.get("params").cloned().unwrap_or(Value::Null);
                bridge.call(method, params)
            }
        },
    };
    respond(&mut caller, &response)
}

fn host_now_ms(_caller: Caller<'_, HostState>) -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Uma instância carregada de um plugin. Todas as chamadas passam por `&mut self`
/// (serializadas pelo `Mutex` do registro).
pub struct PluginInstance {
    store: Store<HostState>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    free: TypedFunc<(i32, i32), ()>,
    init: TypedFunc<(i32, i32), i64>,
    video: Option<TypedFunc<(i32, i32, i32, i32, i32), i32>>,
    audio: Option<TypedFunc<(i32, i32, i32, i32), i32>>,
    source: Option<TypedFunc<(i32, i32, i32, i32, i32), i32>>,
    on_event: Option<TypedFunc<(i32, i32), ()>>,
    /// Buffers reaproveitados na memória do convidado: (ptr, capacidade).
    bufs: [Option<(i32, usize)>; 3],
    /// Buffer de bytes do host para áudio (reaproveitado; sem alocação por quantum).
    io: Vec<u8>,
}

impl PluginInstance {
    fn budget(&mut self, fuel: u64, ticks: u64) {
        let _ = self.store.set_fuel(fuel);
        self.store.set_epoch_deadline(ticks);
    }

    fn guest_alloc(&mut self, len: usize) -> Result<i32, String> {
        let n = i32::try_from(len).map_err(|_| "buffer grande demais".to_string())?;
        self.budget(FUEL_CALL, EPOCH_TICKS_CALL);
        self.alloc
            .call(&mut self.store, n)
            .map_err(|e| trap_text(&e))
    }

    fn scratch(&mut self, slot: usize, len: usize) -> Result<i32, String> {
        if let Some((ptr, cap)) = self.bufs[slot] {
            if cap >= len {
                return Ok(ptr);
            }
            self.budget(FUEL_CALL, EPOCH_TICKS_CALL);
            let _ = self.free.call(&mut self.store, (ptr, cap as i32));
            self.bufs[slot] = None;
        }
        let ptr = self.guest_alloc(len)?;
        self.bufs[slot] = Some((ptr, len));
        Ok(ptr)
    }

    fn write_guest(&mut self, ptr: i32, bytes: &[u8]) -> Result<(), String> {
        self.memory
            .write(&mut self.store, ptr as usize, bytes)
            .map_err(|_| "acesso fora da memória do plugin".to_string())
    }

    fn read_guest(&self, ptr: u32, buf: &mut [u8]) -> Result<(), String> {
        self.memory
            .read(&self.store, ptr as usize, buf)
            .map_err(|_| "resultado fora da memória do plugin".to_string())
    }

    /// Chama `pc_init` com o JSON de entrada e devolve o JSON de saída do plugin.
    fn init(&mut self, input: &Value) -> Result<Value, String> {
        let bytes = serde_json::to_vec(input).map_err(|e| e.to_string())?;
        let ptr = self.guest_alloc(bytes.len())?;
        self.write_guest(ptr, &bytes)?;
        self.budget(FUEL_INIT, EPOCH_TICKS_CALL);
        let packed = self
            .init
            .call(&mut self.store, (ptr, bytes.len() as i32))
            .map_err(|e| trap_text(&e))?;
        let (rp, rl) = unpack(packed);
        let mut out = vec![0u8; rl as usize];
        self.read_guest(rp, &mut out)?;
        self.budget(FUEL_CALL, EPOCH_TICKS_CALL);
        let _ = self.free.call(&mut self.store, (rp as i32, rl as i32));
        serde_json::from_slice(&out).map_err(|e| format!("resposta de pc_init inválida: {e}"))
    }

    /// Filtro de vídeo in place sobre BGRA straight alpha.
    pub fn video_filter(
        &mut self,
        frame: &mut [u8],
        w: u32,
        h: u32,
        params: &[u8],
    ) -> Result<(), String> {
        let Some(f) = self.video.clone() else {
            return Err("o plugin não exporta pc_video_filter".into());
        };
        let fp = self.scratch(SLOT_FRAME, frame.len())?;
        let pp = self.scratch(SLOT_PARAMS, params.len().max(1))?;
        self.write_guest(fp, frame)?;
        self.write_guest(pp, params)?;
        self.budget(FUEL_FRAME, EPOCH_TICKS_CALL);
        let rc = f
            .call(
                &mut self.store,
                (fp, w as i32, h as i32, pp, params.len() as i32),
            )
            .map_err(|e| trap_text(&e))?;
        if rc != 0 {
            return Err(format!("filtro de vídeo devolveu o código {rc}"));
        }
        self.read_guest(fp as u32, frame)
    }

    /// Filtro de áudio in place sobre f32 estéreo intercalado (48 kHz).
    pub fn audio_filter(
        &mut self,
        samples: &mut [f32],
        frames: usize,
        params: &[u8],
    ) -> Result<(), String> {
        let Some(f) = self.audio.clone() else {
            return Err("o plugin não exporta pc_audio_filter".into());
        };
        let nbytes = samples.len() * 4;
        let ap = self.scratch(SLOT_AUDIO, nbytes)?;
        let pp = self.scratch(SLOT_PARAMS, params.len().max(1))?;
        self.io.clear();
        for s in samples.iter() {
            self.io.extend_from_slice(&s.to_le_bytes());
        }
        let io = std::mem::take(&mut self.io);
        let w = self.write_guest(ap, &io);
        self.io = io;
        w?;
        self.write_guest(pp, params)?;
        self.budget(FUEL_AUDIO, EPOCH_TICKS_AUDIO);
        let rc = f
            .call(
                &mut self.store,
                (ap, frames as i32, pp, params.len() as i32),
            )
            .map_err(|e| trap_text(&e))?;
        if rc != 0 {
            return Err(format!("filtro de áudio devolveu o código {rc}"));
        }
        let mut tmp = std::mem::take(&mut self.io);
        tmp.resize(nbytes, 0);
        let r = self.read_guest(ap as u32, &mut tmp);
        for (dst, chunk) in samples.iter_mut().zip(tmp.as_chunks::<4>().0.iter()) {
            *dst = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        self.io = tmp;
        r
    }

    /// Renderiza um quadro BGRA de uma fonte do plugin (`out.len() == w * h * 4`).
    pub fn render_source(
        &mut self,
        out: &mut [u8],
        w: u32,
        h: u32,
        t_ms: u64,
    ) -> Result<(), String> {
        let Some(f) = self.source.clone() else {
            return Err("o plugin não exporta pc_source_render".into());
        };
        let fp = self.scratch(SLOT_FRAME, out.len())?;
        self.budget(FUEL_FRAME, EPOCH_TICKS_CALL);
        let rc = f
            .call(
                &mut self.store,
                (
                    fp,
                    w as i32,
                    h as i32,
                    (t_ms & 0xffff_ffff) as u32 as i32,
                    (t_ms >> 32) as u32 as i32,
                ),
            )
            .map_err(|e| trap_text(&e))?;
        if rc != 0 {
            return Err(format!("fonte devolveu o código {rc}"));
        }
        self.read_guest(fp as u32, out)
    }

    /// Entrega um evento JSON `{ "event": ..., "payload": ... }` ao plugin.
    pub fn deliver_event(&mut self, json: &[u8]) -> Result<(), String> {
        let Some(f) = self.on_event.clone() else {
            return Ok(());
        };
        let p = self.scratch(SLOT_PARAMS, json.len())?;
        self.write_guest(p, json)?;
        self.budget(FUEL_EVENT, EPOCH_TICKS_CALL);
        f.call(&mut self.store, (p, json.len() as i32))
            .map_err(|e| trap_text(&e))
    }
}

/// Carrega e instancia um módulo, conferindo a ABI (`pc_api_version`) e os exports obrigatórios.
fn instantiate(
    engine: &Engine,
    wasm: &[u8],
    plugin_id: &str,
    permissions: &[String],
    data_dir: &Path,
    bridge: Option<Arc<dyn CommandBridge>>,
) -> Result<PluginInstance, String> {
    let module =
        Module::new(engine, wasm).map_err(|e| format!("módulo WebAssembly inválido: {e:#}"))?;
    let mut linker: Linker<HostState> = Linker::new(engine);
    linker
        .func_wrap("prismcast", "log", host_log)
        .map_err(|e| e.to_string())?;
    linker
        .func_wrap("prismcast", "call", host_call)
        .map_err(|e| e.to_string())?;
    linker
        .func_wrap("prismcast", "now_ms", host_now_ms)
        .map_err(|e| e.to_string())?;

    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_LIMIT_BYTES)
        .instances(8)
        .memories(4)
        .tables(16)
        .build();
    let state = HostState {
        plugin_id: plugin_id.to_string(),
        permissions: permissions.to_vec(),
        data_dir: data_dir.to_path_buf(),
        bridge,
        limits,
        log_count: 0,
    };
    let mut store = Store::new(engine, state);
    store.limiter(|s: &mut HostState| &mut s.limits as &mut dyn wasmtime::ResourceLimiter);
    let _ = store.set_fuel(FUEL_INIT);
    store.set_epoch_deadline(EPOCH_TICKS_CALL);

    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|e| format!("falha ao instanciar o plugin: {e:#}"))?;

    let version = instance
        .get_typed_func::<(), i32>(&mut store, "pc_api_version")
        .map_err(|_| "export pc_api_version ausente".to_string())?;
    let v = version.call(&mut store, ()).map_err(|e| trap_text(&e))?;
    if v as u32 != API_VERSION {
        return Err(format!(
            "versão de API {v} não suportada (este PrismCast usa a versão {API_VERSION})."
        ));
    }
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or("export memory ausente")?;
    let alloc = instance
        .get_typed_func::<i32, i32>(&mut store, "pc_alloc")
        .map_err(|_| "export pc_alloc ausente".to_string())?;
    let free = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "pc_free")
        .map_err(|_| "export pc_free ausente".to_string())?;
    let init_fn = instance
        .get_typed_func::<(i32, i32), i64>(&mut store, "pc_init")
        .map_err(|_| "export pc_init ausente".to_string())?;
    let video = instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut store, "pc_video_filter")
        .ok();
    let audio = instance
        .get_typed_func::<(i32, i32, i32, i32), i32>(&mut store, "pc_audio_filter")
        .ok();
    let source = instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut store, "pc_source_render")
        .ok();
    let on_event = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "pc_on_event")
        .ok();

    Ok(PluginInstance {
        store,
        memory,
        alloc,
        free,
        init: init_fn,
        video,
        audio,
        source,
        on_event,
        bufs: [None; 3],
        io: Vec::new(),
    })
}

// ----------------------------------------------------------------------------- Registro

/// Contadores do orçamento de áudio de um filtro, lidos sem bloqueio pelo loop do mixer.
#[derive(Debug, Default)]
pub struct AudioGuard {
    consecutive: AtomicU32,
    total: AtomicU32,
    /// Desligado pelo mixer (estouros ou falha); o registro converte isso em erro na próxima leitura.
    tripped: AtomicBool,
    /// Para de ser usado (plugin desativado, removido ou recarregado).
    retired: AtomicBool,
    failed: Mutex<Option<String>>,
}

impl AudioGuard {
    fn ok(&self) {
        self.consecutive.store(0, Ordering::Relaxed);
    }

    fn overrun(&self) {
        self.total.fetch_add(1, Ordering::Relaxed);
        if self.consecutive.fetch_add(1, Ordering::Relaxed) + 1 >= AUDIO_OVERRUN_LIMIT {
            self.tripped.store(true, Ordering::Relaxed);
        }
    }

    fn fail(&self, msg: String) {
        if let Ok(mut g) = self.failed.try_lock() {
            *g = Some(msg);
        }
        self.tripped.store(true, Ordering::Relaxed);
    }

    fn is_off(&self) -> bool {
        self.tripped.load(Ordering::Relaxed) || self.retired.load(Ordering::Relaxed)
    }

    fn reason(&self) -> String {
        if let Ok(g) = self.failed.lock() {
            if let Some(m) = g.as_ref() {
                return m.clone();
            }
        }
        format!(
            "filtro de áudio desligado: excedeu {} ms por bloco em {AUDIO_OVERRUN_LIMIT} blocos seguidos",
            AUDIO_BUDGET.as_millis()
        )
    }
}

/// Filtro de áudio resolvido para o mixer (ver [`PluginHost::resolve_audio`]).
pub struct AudioFx {
    pub plugin_id: String,
    pub inst: Arc<Mutex<PluginInstance>>,
    pub guard: Arc<AudioGuard>,
    pub params: Vec<u8>,
    pub enabled: bool,
}

struct Entry {
    dir: PathBuf,
    manifest: Option<Manifest>,
    instance: Option<Arc<Mutex<PluginInstance>>>,
    guard: Option<Arc<AudioGuard>>,
    error: Option<String>,
}

/// Estado de um plugin como a interface e o motor o veem.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub api_version: u32,
    pub permissions: Vec<String>,
    pub provides: Provides,
    pub settings_schema: Option<Value>,
    pub enabled: bool,
    pub granted: Vec<String>,
    pub settings: Value,
    /// `ativo`, `desativado` ou `erro`.
    pub status: &'static str,
    pub message: Option<String>,
    /// `false` quando o manifesto é inválido (o plugin não pode ser ativado).
    pub valid: bool,
}

/// Registro de plugins instalados e carregados.
pub struct PluginHost {
    base_dir: PathBuf,
    entries: RwLock<BTreeMap<String, Entry>>,
    engine: OnceLock<Engine>,
    bridge: RwLock<Option<Arc<dyn CommandBridge>>>,
    stop: Arc<AtomicBool>,
    subscribers: AtomicUsize,
    active: AtomicUsize,
    events_tx: Mutex<Option<SyncSender<(String, Value)>>>,
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

static HOST: OnceLock<Arc<PluginHost>> = OnceLock::new();

/// Pasta de plugins: `<config>/PrismCast/plugins`.
pub fn default_plugins_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismCast")
        .join("plugins")
}

/// Registro global do processo (criado no primeiro uso).
pub fn host() -> &'static Arc<PluginHost> {
    HOST.get_or_init(|| Arc::new(PluginHost::new(default_plugins_dir())))
}

/// Registro global, se algum plugin já foi usado; `None` mantém o caminho de áudio/vídeo sem custo.
pub fn host_if_started() -> Option<&'static Arc<PluginHost>> {
    HOST.get()
}

/// Encaminha um evento do motor aos plugins com permissão `events` (não bloqueante).
pub fn forward_event(event: &str, payload: &Value) {
    if let Some(h) = HOST.get() {
        h.forward_event(event, payload);
    }
}

/// Id da fonte de plugin no compositor: `plugin:<id do item>`.
pub fn source_capture_key(item_id: &str) -> String {
    format!("plugin:{item_id}")
}

fn scan_dir_entries(base: &Path) -> BTreeMap<String, Entry> {
    let mut out = BTreeMap::new();
    let Ok(rd) = fs::read_dir(base) else {
        return out;
    };
    for ent in rd.flatten() {
        let dir = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !dir.is_dir() {
            continue;
        }
        let (manifest, error) = match fs::read_to_string(dir.join("plugin.json")) {
            Err(_) => (None, Some("plugin.json ausente".to_string())),
            Ok(text) => match parse_manifest(&text) {
                Err(e) => (None, Some(e)),
                Ok(m) if m.id != name => (
                    None,
                    Some("o nome da pasta deve ser igual ao id do plugin".to_string()),
                ),
                Ok(m) => (Some(m), None),
            },
        };
        out.insert(
            name,
            Entry {
                dir,
                manifest,
                instance: None,
                guard: None,
                error,
            },
        );
    }
    out
}

fn io_err(ctx: &str, e: std::io::Error) -> String {
    format!("{ctx}: {e}")
}

fn copy_tree(src: &Path, dst: &Path, total: &mut u64) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| io_err("criar pasta", e))?;
    for ent in fs::read_dir(src)
        .map_err(|e| io_err("ler pasta", e))?
        .flatten()
    {
        let ft = ent.file_type().map_err(|e| io_err("ler entrada", e))?;
        if ft.is_symlink() {
            return Err("links simbólicos não são aceitos em plugins".into());
        }
        let to = dst.join(ent.file_name());
        if ft.is_dir() {
            copy_tree(&ent.path(), &to, total)?;
        } else {
            let n = fs::copy(ent.path(), &to).map_err(|e| io_err("copiar arquivo", e))?;
            *total += n;
            if *total > MAX_PACKAGE_BYTES {
                return Err("plugin grande demais".into());
            }
        }
    }
    Ok(())
}

fn extract_zip(src: &Path, dst: &Path) -> Result<(), String> {
    let file = fs::File::open(src).map_err(|e| io_err("abrir pacote", e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("pacote inválido: {e}"))?;
    let mut total: u64 = 0;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("pacote inválido: {e}"))?;
        if entry.is_symlink() {
            return Err("links simbólicos não são aceitos em plugins".into());
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err("caminho inseguro dentro do pacote".into());
        };
        let out = dst.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| io_err("criar pasta", e))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err("criar pasta", e))?;
        }
        let mut f = fs::File::create(&out).map_err(|e| io_err("criar arquivo", e))?;
        let budget = MAX_PACKAGE_BYTES.saturating_sub(total) + 1;
        let n = std::io::copy(&mut (&mut entry).take(budget), &mut f)
            .map_err(|e| format!("pacote corrompido: {e}"))?;
        total += n;
        if total > MAX_PACKAGE_BYTES {
            return Err("plugin grande demais (limite de 64 MiB descompactado)".into());
        }
    }
    Ok(())
}

/// Pacotes `.zip` costumam trazer a pasta do plugin no topo; aceita `plugin.json` na raiz ou
/// em uma única subpasta.
fn locate_root(staging: &Path) -> Result<PathBuf, String> {
    if staging.join("plugin.json").is_file() {
        return Ok(staging.to_path_buf());
    }
    let subdirs: Vec<PathBuf> = fs::read_dir(staging)
        .map_err(|e| io_err("ler pacote", e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    match subdirs.as_slice() {
        [only] if only.join("plugin.json").is_file() => Ok(only.clone()),
        _ => Err("plugin.json não encontrado no pacote".into()),
    }
}

impl PluginHost {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            entries: RwLock::new(BTreeMap::new()),
            engine: OnceLock::new(),
            bridge: RwLock::new(None),
            stop: Arc::new(AtomicBool::new(false)),
            subscribers: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            events_tx: Mutex::new(None),
        }
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Ponte para os comandos do motor (o `import` `call`).
    pub fn set_bridge(&self, bridge: Arc<dyn CommandBridge>) {
        if let Ok(mut g) = self.bridge.write() {
            *g = Some(bridge);
        }
    }

    /// Número de instâncias carregadas (zero quando nenhum plugin está ativo).
    pub fn active_count(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    fn engine(&self) -> Result<&Engine, String> {
        if let Some(e) = self.engine.get() {
            return Ok(e);
        }
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        cfg.epoch_interruption(true);
        let engine = Engine::new(&cfg)
            .map_err(|e| format!("falha ao iniciar o runtime WebAssembly: {e:#}"))?;
        // Relógio de épocas: interrompe chamadas que passam do prazo de tempo de parede.
        let ticker = engine.clone();
        let stop = self.stop.clone();
        if self.engine.set(engine).is_ok() {
            std::thread::Builder::new()
                .name("plugin-epocas".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(EPOCH_PERIOD);
                        ticker.increment_epoch();
                    }
                })
                .map_err(|e| format!("falha ao iniciar o relógio de plugins: {e}"))?;
        }
        self.engine
            .get()
            .ok_or_else(|| "runtime WebAssembly indisponível".to_string())
    }

    /// Relê a pasta de plugins, mantendo as instâncias já carregadas.
    pub fn rescan(&self) {
        let fresh = scan_dir_entries(&self.base_dir);
        let Ok(mut map) = self.entries.write() else {
            return;
        };
        let mut merged = BTreeMap::new();
        for (name, mut e) in fresh {
            if let Some(old) = map.remove(&name) {
                e.instance = old.instance;
                e.guard = old.guard;
                if e.error.is_none() {
                    e.error = old.error;
                }
            }
            merged.insert(name, e);
        }
        // Instâncias de plugins que sumiram da pasta são aposentadas.
        for old in map.values() {
            if let Some(g) = &old.guard {
                g.retired.store(true, Ordering::Relaxed);
            }
            if old.instance.is_some() {
                self.active.fetch_sub(1, Ordering::Relaxed);
            }
        }
        *map = merged;
    }

    /// Visão de todos os plugins (pasta + configuração salva). Também converte filtros de
    /// áudio que estouraram o orçamento em erro visível.
    pub fn views(&self, cfg: &[PluginEntry]) -> Vec<PluginView> {
        self.reap_tripped();
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        map.iter()
            .map(|(id, e)| {
                let saved = cfg.iter().find(|p| &p.id == id);
                let running = e.instance.is_some();
                let (status, message) = if running {
                    ("ativo", None)
                } else if let Some(err) = e.error.clone() {
                    ("erro", Some(err))
                } else {
                    ("desativado", None)
                };
                let m = e.manifest.clone();
                let blank = Manifest {
                    id: id.clone(),
                    name: id.clone(),
                    version: String::new(),
                    author: String::new(),
                    description: String::new(),
                    api_version: API_VERSION,
                    permissions: Vec::new(),
                    provides: Provides::default(),
                    settings_schema: None,
                };
                let valid = m.is_some();
                let m = m.unwrap_or(blank);
                PluginView {
                    id: id.clone(),
                    name: m.name,
                    version: m.version,
                    author: m.author,
                    description: m.description,
                    api_version: m.api_version,
                    permissions: m.permissions,
                    provides: m.provides,
                    settings_schema: m.settings_schema,
                    enabled: saved.is_some_and(|p| p.enabled),
                    granted: saved.map(|p| p.granted.clone()).unwrap_or_default(),
                    settings: saved.map(|p| p.settings.clone()).unwrap_or(Value::Null),
                    status,
                    message,
                    valid,
                }
            })
            .collect()
    }

    /// Carrega, na inicialização, os plugins que estavam ativados na configuração.
    pub fn restore(self: &Arc<Self>, cfg: &[PluginEntry]) {
        self.rescan();
        for p in cfg.iter().filter(|p| p.enabled) {
            if let Err(e) = self.enable(&p.id, &p.granted, &p.settings) {
                log::warn!(target: "plugin", "plugin '{}' não foi carregado: {e}", p.id);
            }
        }
    }

    /// Ativa um plugin com as permissões concedidas. Compila e instancia fora do bloqueio
    /// do registro, para não travar a interface.
    pub fn enable(
        self: &Arc<Self>,
        id: &str,
        granted: &[String],
        settings: &Value,
    ) -> Result<(), String> {
        let (manifest, dir) = {
            let map = self.entries.read().map_err(|_| "registro indisponível")?;
            let e = map.get(id).ok_or("plugin não encontrado")?;
            let m = e.manifest.clone().ok_or_else(|| {
                e.error
                    .clone()
                    .unwrap_or_else(|| "manifesto inválido".into())
            })?;
            (m, e.dir.clone())
        };
        for p in &manifest.permissions {
            if !granted.iter().any(|g| g == p) {
                return Err(format!(
                    "permissão '{p}' precisa ser concedida para ativar o plugin"
                ));
            }
        }
        validate_settings(manifest.settings_schema.as_ref(), settings)?;
        let result = self.load_instance(&manifest, &dir, granted, settings);
        let mut map = self.entries.write().map_err(|_| "registro indisponível")?;
        let e = map.get_mut(id).ok_or("plugin não encontrado")?;
        match result {
            Ok(inst) => {
                if let Some(old) = e.guard.take() {
                    old.retired.store(true, Ordering::Relaxed);
                }
                let had = e.instance.is_some();
                e.guard = Some(Arc::new(AudioGuard::default()));
                e.instance = Some(Arc::new(Mutex::new(inst)));
                e.error = None;
                if !had {
                    self.active.fetch_add(1, Ordering::Relaxed);
                }
                let wants_events = granted.iter().any(|g| g == PERM_EVENTS);
                drop(map);
                if wants_events {
                    self.start_event_worker();
                }
                self.refresh_subscribers();
                Ok(())
            }
            Err(msg) => {
                if e.instance.take().is_some() {
                    self.active.fetch_sub(1, Ordering::Relaxed);
                }
                e.error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn load_instance(
        &self,
        manifest: &Manifest,
        dir: &Path,
        granted: &[String],
        settings: &Value,
    ) -> Result<PluginInstance, String> {
        let wasm_path = dir.join("plugin.wasm");
        let meta = fs::metadata(&wasm_path).map_err(|_| "plugin.wasm ausente".to_string())?;
        if meta.len() > MAX_WASM_BYTES {
            return Err("plugin.wasm grande demais (limite de 32 MiB)".into());
        }
        let wasm = fs::read(&wasm_path).map_err(|e| io_err("ler plugin.wasm", e))?;
        let data_dir = dir.join("data");
        fs::create_dir_all(&data_dir).map_err(|e| io_err("criar pasta de dados", e))?;
        let engine = self.engine()?;
        let bridge = self.bridge.read().ok().and_then(|g| g.clone());
        let granted: Vec<String> = granted
            .iter()
            .filter(|g| manifest.permissions.contains(g))
            .cloned()
            .collect();
        let mut inst = instantiate(engine, &wasm, &manifest.id, &granted, &data_dir, bridge)?;
        let input = json!({
            "apiVersion": API_VERSION,
            "pluginId": manifest.id,
            "host": {
                "name": "PrismCast",
                "version": env!("CARGO_PKG_VERSION"),
                "os": std::env::consts::OS,
                "audioSampleRate": 48_000,
                "audioChannels": 2,
            },
            "permissions": granted,
            "settings": settings,
        });
        let out = inst.init(&input)?;
        if out.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = out
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("pc_init recusou o plugin");
            return Err(err.to_string());
        }
        Ok(inst)
    }

    fn start_event_worker(self: &Arc<Self>) {
        let Ok(mut tx_slot) = self.events_tx.lock() else {
            return;
        };
        if tx_slot.is_some() {
            return;
        }
        let (tx, rx) = mpsc::sync_channel::<(String, Value)>(EVENT_QUEUE);
        *tx_slot = Some(tx);
        // O worker segura só um `Weak`: ao descartar o registro, ele termina.
        let weak: Weak<PluginHost> = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("plugin-eventos".into())
            .spawn(move || {
                while let Ok((event, payload)) = rx.recv() {
                    let Some(host) = weak.upgrade() else {
                        break;
                    };
                    host.deliver(&event, &payload);
                }
            });
    }

    fn deliver(&self, event: &str, payload: &Value) {
        let targets: Vec<(String, Arc<Mutex<PluginInstance>>)> = match self.entries.read() {
            Ok(map) => map
                .iter()
                .filter_map(|(id, e)| {
                    let m = e.manifest.as_ref()?;
                    if !m.permissions.iter().any(|p| p == PERM_EVENTS) {
                        return None;
                    }
                    e.instance.clone().map(|i| (id.clone(), i))
                })
                .collect(),
            Err(_) => return,
        };
        if targets.is_empty() {
            return;
        }
        let json =
            serde_json::to_vec(&json!({ "event": event, "payload": payload })).unwrap_or_default();
        for (id, inst) in targets {
            let res = match inst.lock() {
                Ok(mut i) => i.deliver_event(&json),
                Err(p) => p.into_inner().deliver_event(&json),
            };
            if let Err(msg) = res {
                self.set_error(&id, msg);
            }
        }
    }

    fn forward_event(&self, event: &str, payload: &Value) {
        if self.subscribers.load(Ordering::Relaxed) == 0 {
            return;
        }
        if let Ok(g) = self.events_tx.lock() {
            if let Some(tx) = g.as_ref() {
                let _ = tx.try_send((event.to_string(), payload.clone()));
            }
        }
    }

    /// Desativa um plugin (instância descartada; a configuração é tratada pelo chamador).
    pub fn disable(&self, id: &str) {
        let Ok(mut map) = self.entries.write() else {
            return;
        };
        if let Some(e) = map.get_mut(id) {
            if let Some(g) = e.guard.take() {
                g.retired.store(true, Ordering::Relaxed);
            }
            if e.instance.take().is_some() {
                self.active.fetch_sub(1, Ordering::Relaxed);
            }
            e.error = None;
            drop(map);
            // Quem sai de `events` deixa de contar como assinante.
            self.refresh_subscribers();
        }
    }

    fn refresh_subscribers(&self) {
        let n = self.entries.read().map(|m| {
            m.values()
                .filter(|e| e.instance.is_some())
                .filter(|e| {
                    e.manifest
                        .as_ref()
                        .is_some_and(|m| m.permissions.iter().any(|p| p == PERM_EVENTS))
                })
                .count()
        });
        if let Ok(n) = n {
            self.subscribers.store(n, Ordering::Relaxed);
        }
    }

    fn set_error(&self, id: &str, msg: String) {
        if let Ok(mut map) = self.entries.write() {
            if let Some(e) = map.get_mut(id) {
                if let Some(g) = e.guard.take() {
                    g.retired.store(true, Ordering::Relaxed);
                }
                if e.instance.take().is_some() {
                    self.active.fetch_sub(1, Ordering::Relaxed);
                }
                e.error = Some(msg);
            }
        }
        self.refresh_subscribers();
    }

    /// Converte filtros de áudio desligados pelo mixer em erro e libera as instâncias.
    pub fn reap_tripped(&self) {
        let tripped: Vec<(String, String)> = match self.entries.read() {
            Ok(map) => map
                .iter()
                .filter_map(|(id, e)| {
                    let g = e.guard.as_ref()?;
                    g.tripped
                        .load(Ordering::Relaxed)
                        .then(|| (id.clone(), g.reason()))
                })
                .collect(),
            Err(_) => return,
        };
        for (id, msg) in tripped {
            self.set_error(&id, msg);
        }
    }

    /// Desinstala: desativa, apaga a pasta do plugin e remove o registro.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.disable(id);
        let dir = {
            let mut map = self.entries.write().map_err(|_| "registro indisponível")?;
            map.remove(id).map(|e| e.dir)
        };
        match dir {
            Some(d) => fs::remove_dir_all(&d).map_err(|e| io_err("remover pasta do plugin", e)),
            None => Ok(()),
        }
    }

    /// Instala a partir de uma pasta ou de um `.zip` / `.pcplugin`. Valida o manifesto e compila
    /// o `plugin.wasm` antes de publicar a pasta em `<base>/<id>`.
    pub fn install(&self, src: &Path) -> Result<Manifest, String> {
        fs::create_dir_all(&self.base_dir).map_err(|e| io_err("criar pasta de plugins", e))?;
        let staging = self
            .base_dir
            .join(format!(".staging-{}", uuid::Uuid::new_v4()));
        let result = (|| -> Result<Manifest, String> {
            fs::create_dir_all(&staging).map_err(|e| io_err("criar pasta temporária", e))?;
            if src.is_dir() {
                let mut total = 0;
                copy_tree(src, &staging, &mut total)?;
            } else {
                let ext = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext != "zip" && ext != "pcplugin" {
                    return Err("escolha uma pasta de plugin ou um arquivo .zip / .pcplugin".into());
                }
                extract_zip(src, &staging)?;
            }
            let root = locate_root(&staging)?;
            let text = fs::read_to_string(root.join("plugin.json"))
                .map_err(|e| io_err("ler plugin.json", e))?;
            let manifest = parse_manifest(&text)?;
            let wasm_len = fs::metadata(root.join("plugin.wasm"))
                .map_err(|_| "plugin.wasm ausente".to_string())?
                .len();
            if wasm_len > MAX_WASM_BYTES {
                return Err("plugin.wasm grande demais (limite de 32 MiB)".into());
            }
            let wasm =
                fs::read(root.join("plugin.wasm")).map_err(|e| io_err("ler plugin.wasm", e))?;
            Module::new(self.engine()?, &wasm)
                .map_err(|e| format!("plugin.wasm inválido: {e:#}"))?;
            self.disable(&manifest.id);
            let target = self.base_dir.join(&manifest.id);
            if target.exists() {
                fs::remove_dir_all(&target).map_err(|e| io_err("substituir plugin antigo", e))?;
            }
            fs::rename(&root, &target).map_err(|e| io_err("publicar plugin", e))?;
            Ok(manifest)
        })();
        let _ = fs::remove_dir_all(&staging);
        if result.is_ok() {
            self.rescan();
        }
        result
    }

    /// Aplica os filtros de vídeo do plugin em ordem sobre um quadro BGRA (`w * h * 4` bytes).
    /// Plugins inativos são ignorados; um erro desativa o plugin que falhou.
    pub fn apply_video(
        &self,
        refs: &[PluginFilterRef],
        w: u32,
        h: u32,
        bgra: &mut [u8],
    ) -> Result<(), String> {
        for r in refs.iter().filter(|r| r.enabled) {
            let Some(inst) = self.instance_declaring(&r.plugin_id, &r.kind, Group::Video) else {
                continue;
            };
            let params = serde_json::to_vec(&r.params).unwrap_or_default();
            let res = match inst.lock() {
                Ok(mut i) => i.video_filter(bgra, w, h, &params),
                Err(p) => p.into_inner().video_filter(bgra, w, h, &params),
            };
            if let Err(msg) = res {
                self.set_error(&r.plugin_id, msg.clone());
                return Err(msg);
            }
        }
        Ok(())
    }

    /// Renderiza um quadro de fonte de plugin. `Ok(false)` quando o plugin não está ativo.
    pub fn render_source(
        &self,
        plugin_id: &str,
        kind: &str,
        w: u32,
        h: u32,
        t_ms: u64,
        out: &mut Vec<u8>,
    ) -> Result<bool, String> {
        let Some(inst) = self.instance_declaring(plugin_id, kind, Group::Source) else {
            return Ok(false);
        };
        out.resize(w as usize * h as usize * 4, 0);
        let res = match inst.lock() {
            Ok(mut i) => i.render_source(out, w, h, t_ms),
            Err(p) => p.into_inner().render_source(out, w, h, t_ms),
        };
        match res {
            Ok(()) => Ok(true),
            Err(msg) => {
                self.set_error(plugin_id, msg.clone());
                Err(msg)
            }
        }
    }

    /// Resolve os filtros de áudio para o mixer (fora do loop de tempo real).
    pub fn resolve_audio(&self, refs: &[PluginFilterRef]) -> Vec<AudioFx> {
        let Ok(map) = self.entries.read() else {
            return Vec::new();
        };
        refs.iter()
            .filter_map(|r| {
                let e = map.get(&r.plugin_id)?;
                let m = e.manifest.as_ref()?;
                if !declares(m, &r.kind, Group::Audio) {
                    return None;
                }
                Some(AudioFx {
                    plugin_id: r.plugin_id.clone(),
                    inst: e.instance.clone()?,
                    guard: e.guard.clone()?,
                    params: serde_json::to_vec(&r.params).unwrap_or_default(),
                    enabled: r.enabled,
                })
            })
            .collect()
    }

    fn instance_declaring(
        &self,
        id: &str,
        kind: &str,
        group: Group,
    ) -> Option<Arc<Mutex<PluginInstance>>> {
        let map = self.entries.read().ok()?;
        let e = map.get(id)?;
        let m = e.manifest.as_ref()?;
        if !declares(m, kind, group) {
            return None;
        }
        e.instance.clone()
    }

    /// Lista para `plugins.list` e para a interface.
    pub fn plugin_count(&self) -> usize {
        self.entries.read().map(|m| m.len()).unwrap_or(0)
    }
}

#[derive(Clone, Copy)]
enum Group {
    Video,
    Audio,
    Source,
}

fn declares(m: &Manifest, kind: &str, group: Group) -> bool {
    let list = match group {
        Group::Video => &m.provides.video_filters,
        Group::Audio => &m.provides.audio_filters,
        Group::Source => &m.provides.sources,
    };
    list.iter().any(|d| d.kind == kind)
}

/// Executa os filtros de áudio sobre um bloco do mixer (`l`/`r` têm `QUANTUM_FRAMES` amostras).
///
/// Roda no loop de tempo real: não aloca (o `scratch` vem pré-dimensionado), usa `try_lock`
/// e descarta o resultado de um bloco que excedeu [`AUDIO_BUDGET`].
pub fn run_audio(fx: &mut [AudioFx], l: &mut [f32], r: &mut [f32], scratch: &mut Vec<f32>) {
    run_audio_with_budget(fx, l, r, scratch, AUDIO_BUDGET);
}

/// [`run_audio`] com o orçamento de tempo por bloco explícito (os testes usam um orçamento
/// folgado: em build de debug num runner de CI ocupado, 2 ms de tempo de parede não são
/// garantidos e o bloco seria descartado como estouro).
fn run_audio_with_budget(
    fx: &mut [AudioFx],
    l: &mut [f32],
    r: &mut [f32],
    scratch: &mut Vec<f32>,
    budget: Duration,
) {
    let frames = l.len().min(r.len());
    for f in fx.iter_mut() {
        if !f.enabled || f.guard.is_off() {
            continue;
        }
        scratch.clear();
        for i in 0..frames {
            scratch.push(l[i]);
            scratch.push(r[i]);
        }
        let Ok(mut inst) = f.inst.try_lock() else {
            f.guard.overrun();
            continue;
        };
        let t0 = Instant::now();
        let res = inst.audio_filter(scratch, frames, &f.params);
        let dt = t0.elapsed();
        drop(inst);
        match res {
            Err(msg) => f.guard.fail(msg),
            Ok(()) if dt > budget => f.guard.overrun(),
            Ok(()) => {
                f.guard.ok();
                for i in 0..frames {
                    l[i] = scratch[2 * i];
                    r[i] = scratch[2 * i + 1];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct TestBridge;

    impl CommandBridge for TestBridge {
        fn call(&self, method: &str, _params: Value) -> Value {
            json!({ "ok": true, "result": { "method": method } })
        }
    }

    /// Módulo de teste: memória de 2 páginas, `pc_alloc` em bump allocator a partir de 4096.
    fn module(imports: &str, data: &str, funcs: &str) -> Vec<u8> {
        let src = format!(
            r#"(module
  {imports}
  (memory (export "memory") 2)
  (global $heap (mut i32) (i32.const 4096))
  (func (export "pc_alloc") (param $len i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $len)))
    (local.get $p))
  (func (export "pc_free") (param $p i32) (param $len i32))
  (func (export "pc_api_version") (result i32) (i32.const 1))
  {data}
  {funcs}
)"#
        );
        wat::parse_str(&src).unwrap_or_else(|e| panic!("WAT de teste inválido: {e}"))
    }

    const OK_DATA: &str = r#"(data (i32.const 0) "{\"ok\":true}")"#;
    const OK_INIT: &str =
        r#"(func (export "pc_init") (param i32 i32) (result i64) (i64.const 11))"#;

    fn invert_wasm() -> Vec<u8> {
        module(
            "",
            OK_DATA,
            &format!(
                r#"{OK_INIT}
  (func (export "pc_video_filter") (param $p i32) (param $w i32) (param $h i32) (param $pp i32) (param $pl i32) (result i32)
    (local $i i32) (local $n i32)
    (local.set $n (i32.mul (i32.mul (local.get $w) (local.get $h)) (i32.const 4)))
    (block $done
      (loop $l
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (if (i32.ne (i32.rem_u (local.get $i) (i32.const 4)) (i32.const 3))
          (then (i32.store8 (i32.add (local.get $p) (local.get $i))
                (i32.sub (i32.const 255) (i32.load8_u (i32.add (local.get $p) (local.get $i)))))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $l)))
    (i32.const 0))"#
            ),
        )
    }

    fn halve_wasm() -> Vec<u8> {
        module(
            "",
            OK_DATA,
            &format!(
                r#"{OK_INIT}
  (func (export "pc_audio_filter") (param $p i32) (param $frames i32) (param $pp i32) (param $pl i32) (result i32)
    (local $i i32) (local $n i32) (local $a i32)
    (local.set $n (i32.mul (local.get $frames) (i32.const 2)))
    (block $done
      (loop $l
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (local.set $a (i32.add (local.get $p) (i32.mul (local.get $i) (i32.const 4))))
        (f32.store (local.get $a) (f32.mul (f32.load (local.get $a)) (f32.const 0.5)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $l)))
    (i32.const 0))"#
            ),
        )
    }

    fn fill_source_wasm() -> Vec<u8> {
        module(
            "",
            OK_DATA,
            &format!(
                r#"{OK_INIT}
  (func (export "pc_source_render") (param $p i32) (param $w i32) (param $h i32) (param $tlo i32) (param $thi i32) (result i32)
    (local $i i32) (local $n i32)
    (local.set $n (i32.mul (local.get $w) (local.get $h)))
    (block $done
      (loop $l
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (i32.store (i32.add (local.get $p) (i32.mul (local.get $i) (i32.const 4))) (i32.const 0xFF00FF00))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $l)))
    (i32.const 0))"#
            ),
        )
    }

    fn trap_wasm() -> Vec<u8> {
        module(
            "",
            OK_DATA,
            &format!(
                r#"{OK_INIT}
  (func (export "pc_video_filter") (param i32 i32 i32 i32 i32) (result i32) unreachable)"#
            ),
        )
    }

    fn spin_wasm() -> Vec<u8> {
        module(
            "",
            OK_DATA,
            &format!(
                r#"{OK_INIT}
  (func (export "pc_video_filter") (param i32 i32 i32 i32 i32) (result i32)
    (loop $l (br $l))
    (i32.const 0))"#
            ),
        )
    }

    /// `pc_init` tenta crescer a memória em 256 MiB + 128 KiB: o limite de 256 MiB deve negar.
    fn mem_hog_wasm() -> Vec<u8> {
        module(
            "",
            r#"(data (i32.const 0) "{\"ok\":true}")
  (data (i32.const 16) "{\"ok\":false,\"error\":\"sem memoria\"}")"#,
            r#"(func (export "pc_init") (param i32 i32) (result i64)
    (if (result i64) (i32.eq (memory.grow (i32.const 4096)) (i32.const -1))
      (then (i64.const 0x1000000022))
      (else (i64.const 11))))"#,
        )
    }

    /// `pc_init` chama `prismcast.call` com a requisição em `data` e devolve a resposta.
    fn caller_wasm(request: &str) -> Vec<u8> {
        let len = request.len();
        let escaped = request.replace('"', "\\\"");
        module(
            r#"(import "prismcast" "call" (func $call (param i32 i32) (result i64)))"#,
            &format!(r#"(data (i32.const 64) "{escaped}")"#),
            &format!(
                r#"(func (export "pc_init") (param i32 i32) (result i64)
    (call $call (i32.const 64) (i32.const {len})))"#
            ),
        )
    }

    fn engine() -> Engine {
        let mut cfg = Config::new();
        cfg.consume_fuel(true);
        cfg.epoch_interruption(true);
        Engine::new(&cfg).expect("engine de teste")
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("prismcast-plugins-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&p).expect("criar pasta temporária");
        p
    }

    fn manifest(
        id: &str,
        perms: &[&str],
        video: &[&str],
        audio: &[&str],
        sources: &[&str],
    ) -> String {
        let decl = |kinds: &[&str]| -> Vec<Value> {
            kinds
                .iter()
                .map(|k| json!({ "kind": k, "name": k, "params": { "fields": [] } }))
                .collect()
        };
        json!({
            "id": id,
            "name": format!("Plugin {id}"),
            "version": "1.0.0",
            "author": "Teste",
            "description": "Plugin de teste",
            "apiVersion": 1,
            "permissions": perms,
            "provides": {
                "videoFilters": decl(video),
                "audioFilters": decl(audio),
                "sources": decl(sources),
            },
            "settingsSchema": { "fields": [
                { "key": "cor", "label": "Cor", "type": "color", "default": "#00FF00" },
                { "key": "ganho", "label": "Ganho", "type": "number", "default": 1.0, "min": 0, "max": 2 },
                { "key": "modo", "label": "Modo", "type": "enum", "default": "a",
                  "options": [ { "value": "a", "label": "A" }, { "value": "b", "label": "B" } ] }
            ] }
        })
        .to_string()
    }

    /// Cria `<base>/<id>/` com manifesto e módulo.
    fn write_plugin(base: &Path, id: &str, manifest_text: &str, wasm: &[u8]) -> PathBuf {
        let dir = base.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plugin.json"), manifest_text).unwrap();
        fs::write(dir.join("plugin.wasm"), wasm).unwrap();
        dir
    }

    fn filter_ref(id: &str, kind: &str) -> PluginFilterRef {
        PluginFilterRef {
            plugin_id: id.into(),
            kind: kind.into(),
            params: json!({}),
            enabled: true,
        }
    }

    #[test]
    fn packing_round_trips() {
        let p = pack(0x1234, 0xABCD);
        assert_eq!(unpack(p), (0x1234, 0xABCD));
    }

    #[test]
    fn manifest_rules_are_enforced() {
        let ok = manifest("cor.invert", &["frames"], &["invert"], &[], &[]);
        assert!(parse_manifest(&ok).is_ok());
        let v2 = ok.replace("\"apiVersion\":1", "\"apiVersion\":2");
        assert!(parse_manifest(&v2).unwrap_err().contains("versão de API 2"));
        let bad_id = manifest("../x", &["frames"], &[], &[], &[]);
        assert!(parse_manifest(&bad_id).is_err());
        let no_perm = manifest("a.b", &[], &["invert"], &[], &[]);
        assert!(parse_manifest(&no_perm).unwrap_err().contains("frames"));
        let unknown = manifest("a.b", &["network"], &[], &[], &[]);
        assert!(parse_manifest(&unknown)
            .unwrap_err()
            .contains("desconhecida"));
    }

    #[test]
    fn settings_are_checked_against_schema() {
        let schema = json!({ "fields": [
            { "key": "ganho", "type": "number" },
            { "key": "modo", "type": "enum", "options": [ { "value": "a" } ] },
            { "key": "cor", "type": "color" },
        ]});
        assert!(validate_settings(
            Some(&schema),
            &json!({ "ganho": 1.5, "modo": "a", "cor": "#11AAFF" })
        )
        .is_ok());
        assert!(validate_settings(Some(&schema), &json!({ "ganho": "alto" })).is_err());
        assert!(validate_settings(Some(&schema), &json!({ "modo": "z" })).is_err());
        assert!(validate_settings(Some(&schema), &json!({ "cor": "vermelho" })).is_err());
    }

    #[test]
    fn version_mismatch_refuses_the_module() {
        let eng = engine();
        let wat_src = r#"(module
  (memory (export "memory") 2)
  (func (export "pc_alloc") (param i32) (result i32) (i32.const 4096))
  (func (export "pc_free") (param i32 i32))
  (func (export "pc_api_version") (result i32) (i32.const 2))
  (func (export "pc_init") (param i32 i32) (result i64) (i64.const 0)))"#;
        let bytes = wat::parse_str(wat_src).unwrap();
        let dir = temp_dir("versao");
        let err = instantiate(&eng, &bytes, "v.teste", &[], &dir, None)
            .err()
            .expect("versão 2 deve ser recusada");
        assert!(err.contains("versão de API 2"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn video_filter_inverts_colors_and_keeps_alpha() {
        let eng = engine();
        let dir = temp_dir("inverte");
        let mut inst = instantiate(
            &eng,
            &invert_wasm(),
            "cor.invert",
            &["frames".into()],
            &dir,
            None,
        )
        .unwrap();
        let init = inst.init(&json!({ "settings": {} })).unwrap();
        assert_eq!(init["ok"], true);
        let mut frame = vec![
            10, 20, 30, 255, 0, 0, 0, 128, 100, 100, 100, 255, 1, 2, 3, 0,
        ];
        inst.video_filter(&mut frame, 2, 2, b"{}").unwrap();
        assert_eq!(&frame[0..4], &[245, 235, 225, 255]);
        assert_eq!(&frame[4..8], &[255, 255, 255, 128]);
        assert_eq!(&frame[12..16], &[254, 253, 252, 0]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn audio_filter_halves_gain() {
        let eng = engine();
        let dir = temp_dir("audio");
        let mut inst = instantiate(
            &eng,
            &halve_wasm(),
            "a.halve",
            &["audio".into()],
            &dir,
            None,
        )
        .unwrap();
        inst.init(&json!({})).unwrap();
        let mut samples = vec![0.0f32; 2 * 128];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = if i % 2 == 0 { 1.0 } else { -0.5 };
        }
        inst.audio_filter(&mut samples, 128, b"{}").unwrap();
        assert!((samples[0] - 0.5).abs() < 1e-6);
        assert!((samples[1] + 0.25).abs() < 1e-6);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn source_fills_a_color() {
        let eng = engine();
        let dir = temp_dir("fonte");
        let mut inst = instantiate(
            &eng,
            &fill_source_wasm(),
            "f.verde",
            &["frames".into()],
            &dir,
            None,
        )
        .unwrap();
        inst.init(&json!({})).unwrap();
        let mut out = vec![0u8; 2 * 2 * 4];
        inst.render_source(&mut out, 2, 2, 1234).unwrap();
        assert!(out
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [0, 255, 0, 255]));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn trap_disables_only_the_failing_plugin() {
        let base = temp_dir("trap");
        let host = Arc::new(PluginHost::new(base.clone()));
        write_plugin(
            &base,
            "a.quebra",
            &manifest("a.quebra", &["frames"], &["boom"], &[], &[]),
            &trap_wasm(),
        );
        write_plugin(
            &base,
            "b.inverte",
            &manifest("b.inverte", &["frames"], &["invert"], &[], &[]),
            &invert_wasm(),
        );
        host.rescan();
        host.enable("a.quebra", &["frames".into()], &json!({}))
            .unwrap();
        host.enable("b.inverte", &["frames".into()], &json!({}))
            .unwrap();

        let mut frame = vec![0u8; 16];
        let err = host
            .apply_video(&[filter_ref("a.quebra", "boom")], 2, 2, &mut frame)
            .unwrap_err();
        assert!(err.contains("falha do plugin"), "{err}");

        let views = host.views(&[]);
        let a = views.iter().find(|v| v.id == "a.quebra").unwrap();
        assert_eq!(a.status, "erro");
        let b_status = views.iter().find(|v| v.id == "b.inverte").unwrap().status;
        assert_eq!(b_status, "ativo");

        let mut frame = vec![10u8, 10, 10, 255];
        host.apply_video(&[filter_ref("b.inverte", "invert")], 1, 1, &mut frame)
            .unwrap();
        assert_eq!(frame, vec![245, 245, 245, 255]);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn infinite_loop_is_stopped_by_budget() {
        let base = temp_dir("loop");
        let host = Arc::new(PluginHost::new(base.clone()));
        write_plugin(
            &base,
            "a.gira",
            &manifest("a.gira", &["frames"], &["gira"], &[], &[]),
            &spin_wasm(),
        );
        host.rescan();
        host.enable("a.gira", &["frames".into()], &json!({}))
            .unwrap();
        let started = Instant::now();
        let mut frame = vec![0u8; 16];
        let err = host
            .apply_video(&[filter_ref("a.gira", "gira")], 2, 2, &mut frame)
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(err.contains("tempo") || err.contains("falha"), "{err}");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn memory_cap_refuses_growth_beyond_limit() {
        let base = temp_dir("memoria");
        let host = Arc::new(PluginHost::new(base.clone()));
        write_plugin(
            &base,
            "a.memoria",
            &manifest("a.memoria", &["frames"], &[], &[], &[]),
            &mem_hog_wasm(),
        );
        host.rescan();
        let err = host
            .enable("a.memoria", &["frames".into()], &json!({}))
            .unwrap_err();
        assert!(err.contains("sem memoria"), "{err}");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn enable_requires_every_declared_permission() {
        let base = temp_dir("permissao");
        let host = Arc::new(PluginHost::new(base.clone()));
        write_plugin(
            &base,
            "a.inverte",
            &manifest("a.inverte", &["frames"], &["invert"], &[], &[]),
            &invert_wasm(),
        );
        host.rescan();
        let err = host.enable("a.inverte", &[], &json!({})).unwrap_err();
        assert!(err.contains("frames"), "{err}");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn call_is_denied_without_commands_permission() {
        let eng = engine();
        let dir = temp_dir("call-negado");
        let wasm = caller_wasm(r#"{"method":"app.info"}"#);
        let mut inst = instantiate(
            &eng,
            &wasm,
            "a.chama",
            &[],
            &dir,
            Some(Arc::new(TestBridge)),
        )
        .unwrap();
        let resp = inst.init(&json!({})).unwrap();
        assert_eq!(resp["ok"], false);
        assert!(resp["error"].as_str().unwrap().contains("commands"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn call_is_allowed_with_commands_permission() {
        let eng = engine();
        let dir = temp_dir("call-ok");
        let wasm = caller_wasm(r#"{"method":"app.info"}"#);
        let perms = vec!["commands".to_string()];
        let mut inst = instantiate(
            &eng,
            &wasm,
            "a.chama",
            &perms,
            &dir,
            Some(Arc::new(TestBridge)),
        )
        .unwrap();
        let resp = inst.init(&json!({})).unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["method"], "app.info");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn denylisted_command_is_refused() {
        let eng = engine();
        let dir = temp_dir("call-proibido");
        let wasm = caller_wasm(r#"{"method":"settings.get"}"#);
        let perms = vec!["commands".to_string()];
        let mut inst = instantiate(
            &eng,
            &wasm,
            "a.chama",
            &perms,
            &dir,
            Some(Arc::new(TestBridge)),
        )
        .unwrap();
        let resp = inst.init(&json!({})).unwrap();
        assert_eq!(resp["ok"], false);
        assert!(resp["error"].as_str().unwrap().contains("não permitido"));
        let _ = fs::remove_dir_all(dir);
    }

    /// Só a lista de permitidos passa: aliases e comandos sensíveis sem termo proibido também caem.
    #[test]
    fn only_allowlisted_commands_pass() {
        let data = PathBuf::from("/tmp/plugin-x/data");
        let perms = vec!["commands".to_string()];
        for denied in [
            "multistream.start",
            "multistream_start",
            "multistream.stop",
            "destinations.update",
            "dest_update",
            "updater.install",
            "firewall.allow",
            "obs_import.apply",
            "profiles.switch",
            "scripts.add",
        ] {
            assert!(
                check_call(&perms, &data, &json!({ "method": denied })).is_err(),
                "{denied} deveria ser recusado"
            );
        }
        for allowed in [
            "audio.setChannelMute",
            "studio_trigger_transition",
            "recorder.status",
        ] {
            assert!(
                check_call(&perms, &data, &json!({ "method": allowed })).is_ok(),
                "{allowed} deveria passar"
            );
        }
    }

    #[test]
    fn call_refuses_paths_outside_plugin_data_dir() {
        let data = PathBuf::from("/tmp/plugin-x/data");
        let perms = vec!["commands".to_string()];
        assert!(check_call(
            &perms,
            &data,
            &json!({ "method": "app.info", "params": { "p": "/etc/passwd" } })
        )
        .is_err());
        assert!(check_call(
            &perms,
            &data,
            &json!({ "method": "app.info", "params": { "p": "../x" } })
        )
        .is_err());
        assert!(check_call(
            &perms,
            &data,
            &json!({ "method": "app.info", "params": { "p": "/tmp/plugin-x/data/a.json" } })
        )
        .is_ok());
        assert!(check_call(&[], &data, &json!({ "method": "app.info" })).is_err());
        assert!(check_call(&perms, &data, &json!({ "method": "stream.secret_key" })).is_err());
    }

    #[test]
    fn install_from_folder_and_zip() {
        let base = temp_dir("instala-base");
        let src = temp_dir("instala-src");
        let host = Arc::new(PluginHost::new(base.clone()));

        let folder = write_plugin(
            &src,
            "a.pasta",
            &manifest("a.pasta", &["frames"], &["invert"], &[], &[]),
            &invert_wasm(),
        );
        let m = host.install(&folder).unwrap();
        assert_eq!(m.id, "a.pasta");
        assert!(base.join("a.pasta").join("plugin.wasm").is_file());

        let zip_path = src.join("b.pcplugin");
        {
            let file = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("b.zip/plugin.json", opts).unwrap();
            zw.write_all(manifest("b.zip", &["frames"], &["invert"], &[], &[]).as_bytes())
                .unwrap();
            zw.start_file("b.zip/plugin.wasm", opts).unwrap();
            zw.write_all(&invert_wasm()).unwrap();
            zw.finish().unwrap();
        }
        let m2 = host.install(&zip_path).unwrap();
        assert_eq!(m2.id, "b.zip");
        assert!(base.join("b.zip").join("plugin.json").is_file());

        let bad = src.join("c.pcplugin");
        {
            let file = fs::File::create(&bad).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("plugin.json", opts).unwrap();
            zw.write_all(manifest("c.ruim", &["frames"], &[], &[], &[]).as_bytes())
                .unwrap();
            zw.start_file("plugin.wasm", opts).unwrap();
            zw.write_all(b"nao sou wasm").unwrap();
            zw.finish().unwrap();
        }
        assert!(host.install(&bad).is_err());
        assert!(!base.join("c.ruim").exists());

        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(src);
    }

    #[test]
    fn audio_chain_runs_through_the_mixer_stage() {
        let base = temp_dir("audio-cadeia");
        let host = Arc::new(PluginHost::new(base.clone()));
        write_plugin(
            &base,
            "a.meio",
            &manifest("a.meio", &["audio"], &[], &["meio"], &[]),
            &halve_wasm(),
        );
        host.rescan();
        host.enable("a.meio", &["audio".into()], &json!({}))
            .unwrap();
        let mut fx = host.resolve_audio(&[filter_ref("a.meio", "meio")]);
        assert_eq!(fx.len(), 1);
        let mut l = vec![1.0f32; 128];
        let mut r = vec![0.5f32; 128];
        let mut scratch = Vec::with_capacity(256);
        // Orçamento folgado: o que se testa aqui é a cadeia, não o tempo de parede do runner.
        run_audio_with_budget(
            &mut fx,
            &mut l,
            &mut r,
            &mut scratch,
            Duration::from_secs(5),
        );
        assert!((l[0] - 0.5).abs() < 1e-6);
        assert!((r[127] - 0.25).abs() < 1e-6);
        let _ = fs::remove_dir_all(base);
    }
}

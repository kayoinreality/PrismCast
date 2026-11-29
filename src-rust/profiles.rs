//! Perfis e coleções de cenas, no modelo do OBS.
//!
//! - **Perfil**: saída, vídeo, áudio de saída, encoder, gravação, rede, ABR e destinos (sem
//!   chaves). Trocar de perfil não mexe nas cenas.
//! - **Coleção de cenas**: cenas (com transições) e canais de áudio. Trocar de coleção não
//!   mexe na saída.
//! - Cada um vive em arquivo próprio no diretório de configuração: `prismcast-profiles.json`
//!   (nomes e ativos), `profiles/<id>.json` e `scenes/<id>.json`.
//! - `prismcast-settings.json` continua com a cópia de trabalho dos campos (compatível com
//!   versões anteriores). Na carga, os arquivos do perfil e da coleção ativos prevalecem; a
//!   cada alteração (`apply_patch`) eles são regravados (`sync_active_files`).
//! - Chaves de transmissão no cofre: `streamKey:<perfil>:<destino>`. Na primeira execução, a
//!   chave antiga `streamKey:<destino>` é copiada para o perfil "Padrão" (a antiga é mantida).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::protocol::{
    AppSettings, AudioChannel, AudioMixerSettings, AudioOutputSettings, Destination,
    DynamicBitrateSettings, EncoderSettings, NetworkSettings, PresetId, QualitySettings,
    RecordingSettings, StudioScenesState, VideoSettings,
};
use crate::rpc::AppEngine;
use crate::store::{
    atomic_write, deep_merge, default_scenes_state, fresh_settings, legacy_stream_key_secret,
    stream_key_secret, SecretVault, SettingsStore,
};

/// Nome do perfil e da coleção criados na primeira execução.
pub const NOME_PADRAO: &str = "Padrão";
const ARQUIVO_INDICE: &str = "prismcast-profiles.json";
const DIR_PERFIS: &str = "profiles";
const DIR_COLECOES: &str = "scenes";
const VERSAO_EXPORTACAO: u32 = 1;
const MAX_NOME_CHARS: usize = 60;
const MAX_IMPORTACAO_BYTES: u64 = 16 * 1024 * 1024;

/// Tipo de item da biblioteca.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    Profile,
    Collection,
}

impl LibraryKind {
    /// Converte `profiles.*` / `collections.*` (ponto ou sublinhado) no tipo correspondente.
    fn from_method(method: &str) -> Option<Self> {
        if method.starts_with("profiles.") {
            Some(Self::Profile)
        } else if method.starts_with("collections.") {
            Some(Self::Collection)
        } else {
            None
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Collection => "collection",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Profile => "perfil",
            Self::Collection => "coleção de cenas",
        }
    }
}

/// Item (perfil ou coleção) listado no índice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryEntry {
    pub id: String,
    pub name: String,
}

/// Índice persistido: nomes e ativos.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProfilesIndex {
    pub profiles: Vec<LibraryEntry>,
    pub collections: Vec<LibraryEntry>,
    pub active_profile_id: String,
    pub active_collection_id: String,
}

/// Visão para a UI: listas e ativos.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfilesOverview {
    pub profiles: Vec<LibraryEntry>,
    pub collections: Vec<LibraryEntry>,
    pub active_profile_id: String,
    pub active_collection_id: String,
}

/// Conteúdo de um perfil. Os nomes das chaves são os mesmos de `AppSettings`, então a
/// serialização serve de patch de `settings.set`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProfileContent {
    pub quality: QualitySettings,
    pub video: VideoSettings,
    pub audio_output: AudioOutputSettings,
    pub stream_encoder: EncoderSettings,
    pub recording: RecordingSettings,
    pub recording_dir: Option<String>,
    pub network: NetworkSettings,
    pub dynamic_bitrate: DynamicBitrateSettings,
    pub destinations: Vec<Destination>,
    pub preset_id: PresetId,
    pub ffmpeg_path: Option<String>,
}

impl ProfileContent {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            quality: s.quality.clone(),
            video: s.video.clone(),
            audio_output: s.audio_output.clone(),
            stream_encoder: s.stream_encoder.clone(),
            recording: s.recording.clone(),
            recording_dir: s.recording_dir.clone(),
            network: s.network.clone(),
            dynamic_bitrate: s.dynamic_bitrate.clone(),
            destinations: s.destinations.clone(),
            preset_id: s.preset_id,
            ffmpeg_path: s.ffmpeg_path.clone(),
        }
    }

    /// Patch de `settings.set` que substitui os campos do perfil.
    pub fn to_patch(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Conteúdo de uma coleção de cenas.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CollectionContent {
    pub scenes: StudioScenesState,
    pub audio_channels: Vec<AudioChannel>,
}

impl CollectionContent {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            scenes: s.scenes.clone(),
            audio_channels: s.audio_mixer.channels.clone(),
        }
    }

    /// Patch de `settings.set` que substitui cenas e canais de áudio (o restante do mixer,
    /// como monitor e party voice, continua global).
    pub fn to_patch(&self) -> Value {
        json!({
            "scenes": serde_json::to_value(&self.scenes).unwrap_or(Value::Null),
            "audioMixer": {
                "channels": serde_json::to_value(&self.audio_channels).unwrap_or(Value::Null),
            },
        })
    }
}

/// Arquivo exportado (`.json`) de um perfil ou de uma coleção.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ExportDoc {
    Profile {
        version: u32,
        name: String,
        content: ProfileContent,
    },
    Collection {
        version: u32,
        name: String,
        content: CollectionContent,
    },
}

/// Biblioteca em disco: índice em memória espelhado em `prismcast-profiles.json`.
pub(crate) struct ProfileLibrary {
    base: PathBuf,
    index: Mutex<ProfilesIndex>,
}

impl ProfileLibrary {
    /// Abre a biblioteca. Sem índice válido (primeira execução), cria "Padrão" (perfil e
    /// coleção) a partir de `initial` e copia as chaves de transmissão antigas para o perfil.
    /// Devolve `(biblioteca, criada_agora)`.
    pub(crate) fn open(base: &Path, initial: &AppSettings, vault: &SecretVault) -> (Self, bool) {
        let lib = Self {
            base: base.to_path_buf(),
            index: Mutex::new(ProfilesIndex::default()),
        };
        if let Some(mut idx) = read_json::<ProfilesIndex>(&lib.index_path()) {
            if !idx.profiles.is_empty() && !idx.collections.is_empty() {
                if !idx.profiles.iter().any(|p| p.id == idx.active_profile_id) {
                    idx.active_profile_id = idx.profiles[0].id.clone();
                }
                if !idx
                    .collections
                    .iter()
                    .any(|c| c.id == idx.active_collection_id)
                {
                    idx.active_collection_id = idx.collections[0].id.clone();
                }
                *lib.lock() = idx;
                return (lib, false);
            }
        }

        let profile_id = new_id(LibraryKind::Profile.prefix());
        let collection_id = new_id(LibraryKind::Collection.prefix());
        let idx = ProfilesIndex {
            profiles: vec![LibraryEntry {
                id: profile_id.clone(),
                name: NOME_PADRAO.to_string(),
            }],
            collections: vec![LibraryEntry {
                id: collection_id.clone(),
                name: NOME_PADRAO.to_string(),
            }],
            active_profile_id: profile_id.clone(),
            active_collection_id: collection_id.clone(),
        };
        let _ = write_json(
            &lib.file_path(LibraryKind::Profile, &profile_id),
            &ProfileContent::from_settings(initial),
        );
        let _ = write_json(
            &lib.file_path(LibraryKind::Collection, &collection_id),
            &CollectionContent::from_settings(initial),
        );
        for dest in &initial.destinations {
            if let Some(key) = vault.get(&legacy_stream_key_secret(&dest.id)) {
                let _ = vault.set(&stream_key_secret(&profile_id, &dest.id), Some(&key));
            }
        }
        let _ = write_json(&lib.index_path(), &idx);
        *lib.lock() = idx;
        (lib, true)
    }

    /// Sobrescreve os campos de `s` com o perfil e a coleção ativos.
    pub(crate) fn overlay(&self, s: &mut AppSettings) {
        let idx = self.index();
        let Ok(mut value) = serde_json::to_value(&*s) else {
            return;
        };
        if let Ok(profile) = self.load_profile(&idx.active_profile_id) {
            deep_merge(&mut value, &profile.to_patch());
        }
        if let Ok(collection) = self.load_collection(&idx.active_collection_id) {
            deep_merge(&mut value, &collection.to_patch());
        }
        if let Ok(next) = serde_json::from_value::<AppSettings>(value) {
            *s = next;
        }
    }

    fn lock(&self) -> MutexGuard<'_, ProfilesIndex> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn index(&self) -> ProfilesIndex {
        self.lock().clone()
    }

    pub(crate) fn active_profile_id(&self) -> String {
        self.lock().active_profile_id.clone()
    }

    fn active_id(&self, kind: LibraryKind) -> String {
        let idx = self.lock();
        match kind {
            LibraryKind::Profile => idx.active_profile_id.clone(),
            LibraryKind::Collection => idx.active_collection_id.clone(),
        }
    }

    fn index_path(&self) -> PathBuf {
        self.base.join(ARQUIVO_INDICE)
    }

    fn file_path(&self, kind: LibraryKind, id: &str) -> PathBuf {
        let dir = match kind {
            LibraryKind::Profile => DIR_PERFIS,
            LibraryKind::Collection => DIR_COLECOES,
        };
        self.base.join(dir).join(format!("{id}.json"))
    }

    fn contains(&self, kind: LibraryKind, id: &str) -> bool {
        let idx = self.lock();
        let list = match kind {
            LibraryKind::Profile => &idx.profiles,
            LibraryKind::Collection => &idx.collections,
        };
        list.iter().any(|e| e.id == id)
    }

    fn name_of(&self, kind: LibraryKind, id: &str) -> Result<String, String> {
        let idx = self.lock();
        let list = match kind {
            LibraryKind::Profile => &idx.profiles,
            LibraryKind::Collection => &idx.collections,
        };
        list.iter()
            .find(|e| e.id == id)
            .map(|e| e.name.clone())
            .ok_or_else(|| format!("{} não encontrado.", kind.label()))
    }

    pub(crate) fn load_profile(&self, id: &str) -> Result<ProfileContent, String> {
        if !self.contains(LibraryKind::Profile, id) {
            return Err("Perfil não encontrado.".into());
        }
        read_json(&self.file_path(LibraryKind::Profile, id))
            .ok_or_else(|| "Arquivo do perfil ausente ou corrompido.".into())
    }

    pub(crate) fn load_collection(&self, id: &str) -> Result<CollectionContent, String> {
        if !self.contains(LibraryKind::Collection, id) {
            return Err("Coleção de cenas não encontrada.".into());
        }
        read_json(&self.file_path(LibraryKind::Collection, id))
            .ok_or_else(|| "Arquivo da coleção de cenas ausente ou corrompido.".into())
    }

    pub(crate) fn write_profile(&self, id: &str, content: &ProfileContent) -> Result<(), String> {
        write_json(&self.file_path(LibraryKind::Profile, id), content)
    }

    pub(crate) fn write_collection(
        &self,
        id: &str,
        content: &CollectionContent,
    ) -> Result<(), String> {
        write_json(&self.file_path(LibraryKind::Collection, id), content)
    }

    /// Aplica uma mudança no índice e grava; desfaz a mudança se a gravação falhar.
    fn mutate<T>(
        &self,
        f: impl FnOnce(&mut ProfilesIndex) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.lock();
        let backup = guard.clone();
        match f(&mut guard) {
            Ok(value) => {
                if let Err(e) = write_json(&self.index_path(), &*guard) {
                    *guard = backup;
                    return Err(e);
                }
                Ok(value)
            }
            Err(e) => {
                *guard = backup;
                Err(e)
            }
        }
    }

    fn insert_entry(
        &self,
        kind: LibraryKind,
        entry: LibraryEntry,
        activate: bool,
    ) -> Result<(), String> {
        self.mutate(|idx| {
            let (list, active) = match kind {
                LibraryKind::Profile => (&mut idx.profiles, &mut idx.active_profile_id),
                LibraryKind::Collection => (&mut idx.collections, &mut idx.active_collection_id),
            };
            if activate {
                *active = entry.id.clone();
            }
            list.push(entry);
            Ok(())
        })
    }

    fn rename_entry(&self, kind: LibraryKind, id: &str, name: String) -> Result<(), String> {
        self.mutate(|idx| {
            let list = match kind {
                LibraryKind::Profile => &mut idx.profiles,
                LibraryKind::Collection => &mut idx.collections,
            };
            let entry = list
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| format!("{} não encontrado.", kind.label()))?;
            entry.name = name;
            Ok(())
        })
    }

    fn set_active(&self, kind: LibraryKind, id: &str) -> Result<(), String> {
        if !self.contains(kind, id) {
            return Err(format!("{} não encontrado.", kind.label()));
        }
        self.mutate(|idx| {
            match kind {
                LibraryKind::Profile => idx.active_profile_id = id.to_string(),
                LibraryKind::Collection => idx.active_collection_id = id.to_string(),
            }
            Ok(())
        })
    }

    /// Remove o item do índice e apaga o arquivo. Recusa o ativo e o último.
    fn remove_entry(&self, kind: LibraryKind, id: &str) -> Result<(), String> {
        let count = match kind {
            LibraryKind::Profile => self.lock().profiles.len(),
            LibraryKind::Collection => self.lock().collections.len(),
        };
        if self.active_id(kind) == id {
            return Err(match kind {
                LibraryKind::Profile => {
                    "Troque para outro perfil antes de remover este.".to_string()
                }
                LibraryKind::Collection => {
                    "Troque para outra coleção antes de remover esta.".to_string()
                }
            });
        }
        if count <= 1 {
            return Err(format!("É preciso manter ao menos um {}.", kind.label()));
        }
        self.name_of(kind, id)?;
        self.mutate(|idx| {
            match kind {
                LibraryKind::Profile => idx.profiles.retain(|e| e.id != id),
                LibraryKind::Collection => idx.collections.retain(|e| e.id != id),
            }
            Ok(())
        })?;
        let _ = fs::remove_file(self.file_path(kind, id));
        Ok(())
    }
}

impl SettingsStore {
    /// Id do perfil ativo (usado nos nomes das chaves do cofre).
    pub fn active_profile_id(&self) -> String {
        self.library.active_profile_id()
    }

    pub fn profiles_overview(&self) -> ProfilesOverview {
        let idx = self.library.index();
        ProfilesOverview {
            profiles: idx.profiles,
            collections: idx.collections,
            active_profile_id: idx.active_profile_id,
            active_collection_id: idx.active_collection_id,
        }
    }

    fn library_active_id(&self, kind: LibraryKind) -> String {
        match kind {
            LibraryKind::Profile => self.library.active_profile_id(),
            LibraryKind::Collection => self.library.index().active_collection_id,
        }
    }

    /// Cria um item vazio (ou cópia do ativo). Não ativa o novo item.
    pub fn library_create(
        &self,
        kind: LibraryKind,
        name: &str,
        duplicate: bool,
    ) -> Result<String, String> {
        let name = validar_nome(name)?;
        let id = new_id(kind.prefix());
        match kind {
            LibraryKind::Profile => {
                let source = if duplicate {
                    self.snapshot()
                } else {
                    fresh_settings()
                };
                let content = ProfileContent::from_settings(&source);
                if duplicate {
                    let active = self.library.active_profile_id();
                    for dest in &content.destinations {
                        if let Some(key) = self.vault.get(&stream_key_secret(&active, &dest.id)) {
                            self.vault
                                .set(&stream_key_secret(&id, &dest.id), Some(&key))?;
                        }
                    }
                }
                self.library.write_profile(&id, &content)?;
            }
            LibraryKind::Collection => {
                let content = if duplicate {
                    CollectionContent::from_settings(&self.snapshot())
                } else {
                    CollectionContent {
                        scenes: default_scenes_state(),
                        audio_channels: AudioMixerSettings::default().channels,
                    }
                };
                self.library.write_collection(&id, &content)?;
            }
        }
        self.library.insert_entry(
            kind,
            LibraryEntry {
                id: id.clone(),
                name,
            },
            false,
        )?;
        Ok(id)
    }

    pub fn library_rename(&self, kind: LibraryKind, id: &str, name: &str) -> Result<(), String> {
        let name = validar_nome(name)?;
        self.library.rename_entry(kind, id, name)
    }

    /// Remove um perfil (e as chaves de transmissão dele) ou uma coleção.
    pub fn library_delete(&self, kind: LibraryKind, id: &str) -> Result<(), String> {
        match kind {
            LibraryKind::Profile => {
                let content = self.library.load_profile(id)?;
                self.library.remove_entry(kind, id)?;
                for dest in &content.destinations {
                    let _ = self.vault.set(&stream_key_secret(id, &dest.id), None);
                }
            }
            LibraryKind::Collection => self.library.remove_entry(kind, id)?,
        }
        Ok(())
    }

    /// Passo 1 da troca: torna o item ativo e devolve o patch a aplicar em `settings.set`
    /// (o chamador aplica com `apply_settings_patch_internal`, que reconfigura o motor).
    pub fn library_prepare_switch(&self, kind: LibraryKind, id: &str) -> Result<Value, String> {
        match kind {
            LibraryKind::Profile => {
                let content = self.library.load_profile(id)?;
                self.library.set_active(kind, id)?;
                Ok(content.to_patch())
            }
            LibraryKind::Collection => {
                let content = self.library.load_collection(id)?;
                self.library.set_active(kind, id)?;
                Ok(content.to_patch())
            }
        }
    }

    /// Grava o item em um `.json` autocontido (sem chaves de transmissão).
    pub fn library_export(&self, kind: LibraryKind, id: &str, path: &Path) -> Result<(), String> {
        let name = self.library.name_of(kind, id)?;
        let doc = match kind {
            LibraryKind::Profile => {
                let mut content = self.library.load_profile(id)?;
                for dest in &mut content.destinations {
                    dest.has_key = false;
                }
                ExportDoc::Profile {
                    version: VERSAO_EXPORTACAO,
                    name,
                    content,
                }
            }
            LibraryKind::Collection => ExportDoc::Collection {
                version: VERSAO_EXPORTACAO,
                name,
                content: self.library.load_collection(id)?,
            },
        };
        let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        atomic_write(path, &bytes)
    }

    /// Importa um `.json` exportado como item novo (não ativa).
    pub fn library_import(&self, kind: LibraryKind, path: &Path) -> Result<String, String> {
        let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
        if size > MAX_IMPORTACAO_BYTES {
            return Err("Arquivo grande demais para ser uma exportação do PrismCast.".into());
        }
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let doc: ExportDoc = serde_json::from_str(&text)
            .map_err(|_| "Arquivo inválido: não é uma exportação do PrismCast.".to_string())?;
        let id = new_id(kind.prefix());
        match (kind, doc) {
            (
                LibraryKind::Profile,
                ExportDoc::Profile {
                    version,
                    name,
                    mut content,
                },
            ) => {
                check_version(version)?;
                for dest in &mut content.destinations {
                    dest.has_key = false;
                }
                self.library.write_profile(&id, &content)?;
                self.library.insert_entry(
                    kind,
                    LibraryEntry {
                        id: id.clone(),
                        name: nome_importado(&name),
                    },
                    false,
                )?;
            }
            (
                LibraryKind::Collection,
                ExportDoc::Collection {
                    version,
                    name,
                    mut content,
                },
            ) => {
                check_version(version)?;
                content.scenes.normalize();
                self.library.write_collection(&id, &content)?;
                self.library.insert_entry(
                    kind,
                    LibraryEntry {
                        id: id.clone(),
                        name: nome_importado(&name),
                    },
                    false,
                )?;
            }
            _ => {
                return Err(format!(
                    "Este arquivo não é um {} do PrismCast.",
                    kind.label()
                ))
            }
        }
        Ok(id)
    }

    /// Regrava o perfil e a coleção ativos com os valores atuais (chamado a cada alteração).
    pub(crate) fn sync_active_files(&self, settings: &AppSettings) {
        let idx = self.library.index();
        let _ = self.library.write_profile(
            &idx.active_profile_id,
            &ProfileContent::from_settings(settings),
        );
        let _ = self.library.write_collection(
            &idx.active_collection_id,
            &CollectionContent::from_settings(settings),
        );
    }
}

impl AppEngine {
    /// Comandos `profiles.*` e `collections.*` (também aceitos com sublinhado).
    pub(crate) async fn profile_command(self: &Arc<Self>, method: &str, params: Value) -> Value {
        let norm = method.replace('_', ".");
        let (Some(kind), Some(op)) = (LibraryKind::from_method(&norm), norm.split('.').nth(1))
        else {
            return json!({ "ok": false, "error": "Método desconhecido." });
        };
        match self.library_op(kind, op, &params).await {
            Ok(Value::Object(mut map)) => {
                map.insert("ok".into(), Value::Bool(true));
                Value::Object(map)
            }
            Ok(other) => json!({ "ok": true, "value": other }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    async fn library_op(
        self: &Arc<Self>,
        kind: LibraryKind,
        op: &str,
        params: &Value,
    ) -> Result<Value, String> {
        let text = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let id = text("id");
        let store = &self.store;
        match op {
            "list" => Ok(serde_json::to_value(store.profiles_overview()).unwrap_or(Value::Null)),
            "create" => {
                let duplicate = params
                    .get("duplicate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let new_id = store.library_create(kind, &text("name"), duplicate)?;
                Ok(json!({ "id": new_id }))
            }
            "rename" => {
                store.library_rename(kind, &id, &text("name"))?;
                Ok(json!({}))
            }
            "delete" => {
                store.library_delete(kind, &id)?;
                Ok(json!({}))
            }
            "export" => {
                store.library_export(kind, &id, Path::new(&text("path")))?;
                Ok(json!({}))
            }
            "import" => {
                let new_id = store.library_import(kind, Path::new(&text("path")))?;
                Ok(json!({ "id": new_id }))
            }
            "switch" => {
                if store.library_active_id(kind) == id {
                    return Ok(json!({ "id": id, "unchanged": true }));
                }
                if kind == LibraryKind::Profile && self.is_busy() {
                    return Err("Pare a transmissão e a gravação antes de trocar de perfil.".into());
                }
                let patch = store.library_prepare_switch(kind, &id)?;
                let (_prev, next) = self.apply_settings_patch_internal(patch).await;
                self.emit_serializable("settings:changed", &next);
                let warning = (kind == LibraryKind::Collection && self.is_busy()).then(|| {
                    "A coleção foi trocada durante a transmissão ou gravação; as cenas mudam no ar."
                        .to_string()
                });
                Ok(json!({ "id": id, "warning": warning }))
            }
            _ => Err("Operação desconhecida.".into()),
        }
    }
}

fn validar_nome(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Informe um nome.".into());
    }
    if name.chars().count() > MAX_NOME_CHARS {
        return Err(format!(
            "Nome muito longo (máximo de {MAX_NOME_CHARS} caracteres)."
        ));
    }
    Ok(name.to_string())
}

fn nome_importado(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        "Importado".to_string()
    } else {
        name.chars().take(MAX_NOME_CHARS).collect()
    }
}

fn check_version(version: u32) -> Result<(), String> {
    if version > VERSAO_EXPORTACAO {
        return Err("Esta exportação é de uma versão mais nova do PrismCast.".into());
    }
    Ok(())
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::new_v4())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    atomic_write(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::PlatformId;
    use crate::store::make_destination;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-profiles-test-{tag}-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn overview(store: &SettingsStore) -> ProfilesOverview {
        store.profiles_overview()
    }

    fn switch(store: &SettingsStore, kind: LibraryKind, id: &str) -> AppSettings {
        let patch = store.library_prepare_switch(kind, id).unwrap();
        store.apply_patch(patch)
    }

    #[test]
    fn primeira_execucao_cria_padrao_e_e_idempotente() {
        let dir = temp_dir("migra");
        let store = SettingsStore::with_dir(dir.clone());
        let ov = overview(&store);
        assert_eq!(ov.profiles.len(), 1);
        assert_eq!(ov.collections.len(), 1);
        assert_eq!(ov.profiles[0].name, NOME_PADRAO);
        assert_eq!(ov.collections[0].name, NOME_PADRAO);
        assert_eq!(ov.active_profile_id, ov.profiles[0].id);
        assert!(dir.join(ARQUIVO_INDICE).exists());
        assert!(dir
            .join(DIR_PERFIS)
            .join(format!("{}.json", ov.active_profile_id))
            .exists());
        drop(store);

        let again = SettingsStore::with_dir(dir.clone());
        let ov2 = overview(&again);
        assert_eq!(ov2.profiles, ov.profiles);
        assert_eq!(ov2.collections, ov.collections);
        assert_eq!(ov2.active_profile_id, ov.active_profile_id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migracao_copia_chave_antiga_para_o_perfil_padrao_sem_perder_nada() {
        let dir = temp_dir("chaves");
        let dest = make_destination(PlatformId::Twitch, Some("dest-teste-1"));
        let settings = json!({ "destinations": [serde_json::to_value(&dest).unwrap()] });
        fs::write(
            dir.join("prismcast-settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        SecretVault::new_file_only(&dir)
            .set(
                &legacy_stream_key_secret("dest-teste-1"),
                Some("live_111_chaveAntiga"),
            )
            .unwrap();

        let store = SettingsStore::with_dir(dir.clone());
        let pid = store.active_profile_id();
        assert_eq!(
            store.destination_stream_key("dest-teste-1").as_deref(),
            Some("live_111_chaveAntiga")
        );
        assert_eq!(
            store
                .get_secret(&stream_key_secret(&pid, "dest-teste-1"))
                .as_deref(),
            Some("live_111_chaveAntiga")
        );
        assert_eq!(
            store
                .get_secret(&legacy_stream_key_secret("dest-teste-1"))
                .as_deref(),
            Some("live_111_chaveAntiga")
        );
        assert!(store.snapshot().destinations[0].has_key);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn troca_de_perfil_restaura_campos_e_chaves_por_perfil() {
        let dir = temp_dir("troca");
        let store = SettingsStore::with_dir(dir.clone());
        let padrao = store.active_profile_id();
        let dest_id = store.snapshot().destinations[0].id.clone();
        store
            .set_secret(&stream_key_secret(&padrao, &dest_id), Some("live_1_padrao"))
            .unwrap();
        store.apply_patch(json!({ "quality": { "fps": 60 } }));

        let live = store
            .library_create(LibraryKind::Profile, "Live", false)
            .unwrap();
        let s = switch(&store, LibraryKind::Profile, &live);
        assert_eq!(store.active_profile_id(), live);
        assert_eq!(s.quality.fps, 30, "perfil novo começa com os padrões");
        assert!(!s.destinations.iter().any(|d| d.id == dest_id && d.has_key));

        let s = switch(&store, LibraryKind::Profile, &padrao);
        assert_eq!(s.quality.fps, 60);
        assert!(s.destinations.iter().any(|d| d.id == dest_id && d.has_key));

        // Persistência: reabrir mantém o perfil ativo e os valores.
        drop(store);
        let again = SettingsStore::with_dir(dir.clone());
        assert_eq!(again.active_profile_id(), padrao);
        assert_eq!(again.snapshot().quality.fps, 60);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicar_copia_campos_e_chaves() {
        let dir = temp_dir("dup");
        let store = SettingsStore::with_dir(dir.clone());
        let padrao = store.active_profile_id();
        let dest_id = store.snapshot().destinations[0].id.clone();
        store
            .set_secret(&stream_key_secret(&padrao, &dest_id), Some("live_2_copia"))
            .unwrap();
        store.apply_patch(json!({ "quality": { "fps": 60 } }));

        let copia = store
            .library_create(LibraryKind::Profile, "Cópia", true)
            .unwrap();
        let s = switch(&store, LibraryKind::Profile, &copia);
        assert_eq!(s.quality.fps, 60);
        assert!(s.destinations.iter().any(|d| d.id == dest_id && d.has_key));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nao_remove_ativo_nem_ultimo_e_remove_chaves_do_perfil() {
        let dir = temp_dir("remove");
        let store = SettingsStore::with_dir(dir.clone());
        let padrao = store.active_profile_id();
        let dest_id = store.snapshot().destinations[0].id.clone();
        assert!(store.library_delete(LibraryKind::Profile, &padrao).is_err());

        let extra = store
            .library_create(LibraryKind::Profile, "Extra", false)
            .unwrap();
        store
            .set_secret(&stream_key_secret(&extra, &dest_id), Some("live_3_extra"))
            .unwrap();
        store.library_delete(LibraryKind::Profile, &extra).unwrap();
        assert_eq!(store.get_secret(&stream_key_secret(&extra, &dest_id)), None);
        assert_eq!(overview(&store).profiles.len(), 1);
        assert!(store.library_delete(LibraryKind::Profile, &padrao).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn colecao_troca_cenas_sem_mexer_na_saida() {
        let dir = temp_dir("colecao");
        let store = SettingsStore::with_dir(dir.clone());
        let padrao_colecao = overview(&store).active_collection_id;
        let original_scenes = store.snapshot().scenes.scenes.len();
        let fps = store.snapshot().quality.fps;

        let nova = store
            .library_create(LibraryKind::Collection, "Show", false)
            .unwrap();
        let s = switch(&store, LibraryKind::Collection, &nova);
        assert_eq!(
            s.scenes.scenes.len(),
            1,
            "coleção nova começa com a cena principal"
        );
        assert_eq!(s.quality.fps, fps);

        let s = switch(&store, LibraryKind::Collection, &padrao_colecao);
        assert_eq!(s.scenes.scenes.len(), original_scenes);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exportar_e_importar_perfil_sem_chaves() {
        let dir = temp_dir("export");
        let store = SettingsStore::with_dir(dir.clone());
        let padrao = store.active_profile_id();
        let dest_id = store.snapshot().destinations[0].id.clone();
        store
            .set_secret(
                &stream_key_secret(&padrao, &dest_id),
                Some("live_4_segredo"),
            )
            .unwrap();
        store.apply_patch(json!({ "quality": { "fps": 60 } }));

        let arquivo = dir.join("perfil-exportado.json");
        store
            .library_export(LibraryKind::Profile, &padrao, &arquivo)
            .unwrap();
        let texto = fs::read_to_string(&arquivo).unwrap();
        assert!(
            !texto.contains("live_4_segredo"),
            "a exportação não leva chaves"
        );

        let id = store
            .library_import(LibraryKind::Profile, &arquivo)
            .unwrap();
        let ov = overview(&store);
        let entry = ov.profiles.iter().find(|p| p.id == id).unwrap();
        assert_eq!(entry.name, NOME_PADRAO);
        let s = switch(&store, LibraryKind::Profile, &id);
        assert_eq!(s.quality.fps, 60);
        assert!(!s.destinations.iter().any(|d| d.has_key));

        // Importar uma exportação de perfil como coleção deve falhar.
        assert!(store
            .library_import(LibraryKind::Collection, &arquivo)
            .is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Histórico de desfazer/refazer da interface (paridade com o OBS).
//!
//! Cada entrada guarda o estado de **cenas e fontes** e o de **canais de áudio** antes de uma
//! edição, com um rótulo legível ("Volume de Microfone", "Alteração"). Edições em sequência com
//! o mesmo rótulo dentro de [`COALESCE_WINDOW`] viram um único passo, para que arrastar um
//! fader ou um slider desfaça de uma vez só.

use crate::native_ui::i18n::tr;
use crate::protocol::{AudioChannel, StudioScenesState};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Número máximo de passos guardados em cada pilha.
pub const HISTORY_CAP: usize = 100;

/// Janela (desde a última edição) em que pushes com o mesmo rótulo são agrupados.
pub const COALESCE_WINDOW: Duration = Duration::from_millis(600);

/// Estado completo da interface em um instante.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub label: String,
    pub scenes: StudioScenesState,
    pub audio_channels: Vec<AudioChannel>,
}

/// Pilhas de desfazer e refazer.
#[derive(Debug, Default)]
pub struct UndoHistory {
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    /// Rótulo e instante do último push, usados para agrupar edições contínuas.
    last_push: Option<(String, Instant)>,
}

impl UndoHistory {
    /// Registra o estado anterior a uma edição. Limpa o refazer. Um push com o mesmo rótulo
    /// dentro de [`COALESCE_WINDOW`] do anterior é absorvido (mantém o estado mais antigo).
    pub fn push_at(&mut self, label: &str, snapshot: Snapshot, now: Instant) {
        self.redo.clear();
        if let Some((last_label, last_at)) = &self.last_push {
            if last_label == label && now.duration_since(*last_at) < COALESCE_WINDOW {
                self.last_push = Some((label.to_string(), now));
                return;
            }
        }
        self.last_push = Some((label.to_string(), now));
        self.push_entry(snapshot);
    }

    /// Como [`push_at`](Self::push_at), com o relógio atual.
    pub fn push(&mut self, label: &str, snapshot: Snapshot) {
        self.push_at(label, snapshot, Instant::now());
    }

    /// Registra um passo que nunca é agrupado com o anterior (edições discretas).
    pub fn push_discrete(&mut self, snapshot: Snapshot) {
        self.redo.clear();
        self.last_push = None;
        self.push_entry(snapshot);
    }

    /// Desfaz o último passo. `current` é o estado atual, que vai para a pilha de refazer
    /// com o rótulo do passo desfeito. Devolve o estado a restaurar.
    pub fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let prev = self.undo.pop_back()?;
        self.redo.push(Snapshot {
            label: prev.label.clone(),
            ..current
        });
        self.last_push = None;
        Some(prev)
    }

    /// Refaz o último passo desfeito. `current` é o estado atual, que volta para a pilha de
    /// desfazer. Devolve o estado a restaurar.
    pub fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push_back(Snapshot {
            label: next.label.clone(),
            ..current
        });
        self.last_push = None;
        self.trim();
        Some(next)
    }

    /// Rótulo do próximo passo a desfazer.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().map(|s| s.label.as_str())
    }

    /// Rótulo do próximo passo a refazer.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    /// Esvazia as duas pilhas (ex.: ao trocar de coleção de cenas).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last_push = None;
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    fn push_entry(&mut self, snapshot: Snapshot) {
        self.undo.push_back(snapshot);
        self.trim();
    }

    fn trim(&mut self) {
        while self.undo.len() > HISTORY_CAP {
            self.undo.pop_front();
        }
        if self.redo.len() > HISTORY_CAP {
            let excess = self.redo.len() - HISTORY_CAP;
            self.redo.drain(..excess);
        }
    }
}

/// Rótulo da primeira alteração de canal entre `before` e `after` (mesmo `id`), ou `None` se
/// nada mudou. Canais adicionados ou removidos não entram aqui: essas edições registram o
/// próprio passo.
pub fn audio_edit_label(before: &[AudioChannel], after: &[AudioChannel]) -> Option<String> {
    for ch in after {
        let Some(old) = before.iter().find(|c| c.id == ch.id) else {
            continue;
        };
        let (Ok(Value::Object(a)), Ok(Value::Object(b))) =
            (serde_json::to_value(old), serde_json::to_value(ch))
        else {
            continue;
        };
        let Some((field, _)) = b.iter().find(|(k, v)| a.get(k.as_str()) != Some(v)) else {
            continue;
        };
        let prefix = match field.as_str() {
            "volumeDb" => tr("Volume de"),
            "muted" => tr("Mudo de"),
            "monitor" => tr("Monitor de"),
            "syncOffsetMs" => tr("Sincronia de"),
            "balance" => tr("Balanço de"),
            "mono" => tr("Mono de"),
            "tracks" => tr("Faixas de"),
            "filters" => tr("Filtros de"),
            _ => tr("Canal de"),
        };
        return Some(format!("{} {}", prefix, ch.name));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenes(active: &str) -> StudioScenesState {
        serde_json::from_value(serde_json::json!({ "activeSceneId": active })).unwrap()
    }

    fn snap(label: &str, active: &str) -> Snapshot {
        Snapshot {
            label: label.to_string(),
            scenes: scenes(active),
            audio_channels: Vec::new(),
        }
    }

    fn active_of(s: &Snapshot) -> &str {
        s.scenes.active_scene_id.as_str()
    }

    #[test]
    fn undo_and_redo_restore_previous_states() {
        let mut h = UndoHistory::default();
        h.push_discrete(snap("A", "s1"));
        h.push_discrete(snap("B", "s2"));

        let prev = h.undo(snap("cur", "s3")).unwrap();
        assert_eq!(active_of(&prev), "s2");
        assert_eq!(prev.label, "B");
        assert_eq!(h.redo_label(), Some("B"));

        let next = h.redo(snap("cur2", "s2")).unwrap();
        assert_eq!(active_of(&next), "s3");
        assert_eq!(h.undo_label(), Some("B"));
    }

    #[test]
    fn push_clears_redo() {
        let mut h = UndoHistory::default();
        h.push_discrete(snap("A", "s1"));
        h.undo(snap("cur", "s2")).unwrap();
        assert_eq!(h.redo_len(), 1);
        h.push_discrete(snap("B", "s3"));
        assert_eq!(h.redo_len(), 0);
        assert!(h.redo(snap("x", "s4")).is_none());
    }

    #[test]
    fn empty_history_returns_none() {
        let mut h = UndoHistory::default();
        assert!(h.undo(snap("cur", "s1")).is_none());
        assert!(h.redo(snap("cur", "s1")).is_none());
        assert_eq!(h.undo_label(), None);
    }

    #[test]
    fn history_is_capped() {
        let mut h = UndoHistory::default();
        for i in 0..(HISTORY_CAP + 50) {
            h.push_discrete(snap(&format!("p{i}"), "s"));
        }
        assert_eq!(h.undo_len(), HISTORY_CAP);
        assert_eq!(
            h.undo_label(),
            Some(format!("p{}", HISTORY_CAP + 49).as_str())
        );
        // O passo mais antigo foi descartado: desfazer tudo deixa exatamente HISTORY_CAP passos.
        while h.undo(snap("c", "s")).is_some() {}
        assert_eq!(h.redo_len(), HISTORY_CAP);
    }

    #[test]
    fn same_label_within_window_is_coalesced() {
        let mut h = UndoHistory::default();
        let t0 = Instant::now();
        h.push_at("Volume de Mic", snap("first", "s1"), t0);
        h.push_at(
            "Volume de Mic",
            snap("second", "s2"),
            t0 + Duration::from_millis(100),
        );
        h.push_at(
            "Volume de Mic",
            snap("third", "s3"),
            t0 + Duration::from_millis(300),
        );
        assert_eq!(h.undo_len(), 1);
        // Mantém o estado mais antigo (antes do arraste).
        let prev = h.undo(snap("cur", "s9")).unwrap();
        assert_eq!(active_of(&prev), "s1");
    }

    #[test]
    fn window_is_sliding_from_last_push() {
        let mut h = UndoHistory::default();
        let t0 = Instant::now();
        h.push_at("Volume", snap("a", "s1"), t0);
        // Cada push está a menos de 600 ms do anterior, mas o total passa de 600 ms.
        for step in 1..=5 {
            h.push_at(
                "Volume",
                snap("b", "s"),
                t0 + Duration::from_millis(400 * step),
            );
        }
        assert_eq!(h.undo_len(), 1);
    }

    #[test]
    fn different_label_or_late_push_is_not_coalesced() {
        let mut h = UndoHistory::default();
        let t0 = Instant::now();
        h.push_at("Volume de A", snap("a", "s1"), t0);
        h.push_at("Mudo de A", snap("b", "s2"), t0 + Duration::from_millis(50));
        assert_eq!(h.undo_len(), 2);
        h.push_at(
            "Mudo de A",
            snap("c", "s3"),
            t0 + Duration::from_millis(5000),
        );
        assert_eq!(h.undo_len(), 3);
    }

    #[test]
    fn undo_breaks_coalescing_chain() {
        let mut h = UndoHistory::default();
        let t0 = Instant::now();
        h.push_at("Volume", snap("a", "s1"), t0);
        h.undo(snap("cur", "s2")).unwrap();
        h.push_at("Volume", snap("b", "s3"), t0 + Duration::from_millis(10));
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.redo_len(), 0);
    }

    #[test]
    fn audio_label_names_changed_field_and_channel() {
        let ch = AudioChannel {
            id: "mic".into(),
            name: "Microfone".into(),
            ..Default::default()
        };
        let mut louder = ch.clone();
        louder.volume_db = -3.0;
        let label = audio_edit_label(std::slice::from_ref(&ch), std::slice::from_ref(&louder))
            .expect("alteração de volume");
        assert!(label.ends_with("Microfone"), "{label}");

        assert!(audio_edit_label(std::slice::from_ref(&ch), std::slice::from_ref(&ch)).is_none());
    }

    #[test]
    fn audio_label_ignores_added_and_removed_channels() {
        let ch = AudioChannel {
            id: "mic".into(),
            ..Default::default()
        };
        let other = AudioChannel {
            id: "other".into(),
            ..Default::default()
        };
        assert!(audio_edit_label(std::slice::from_ref(&ch), &[ch.clone(), other]).is_none());
        assert!(audio_edit_label(std::slice::from_ref(&ch), &[]).is_none());
    }
}

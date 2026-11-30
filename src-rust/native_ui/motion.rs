//! Animações de janelas, popups e transições de início/fim de live e gravação.
//!
//! Dono: subagente "Movimento & Modo Ao Vivo".

use egui::{Context, Id, Pos2, Rect};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Duração da abertura de popups e menus (escala 98→100% + opacidade).
pub const POPUP_FADE_SECS: f32 = 0.16;
/// Duração do fechamento de popups e menus (SPEC §3.6: fechar mais rápido que abrir).
pub const POPUP_CLOSE_SECS: f32 = 0.10;
/// Duração da transição de início/fim de live ou gravação.
pub const TRANSITION_SECS: f32 = 0.6;
/// Quantidade de amostras de bitrate guardadas por destino (sparkline).
pub const SPARKLINE_LEN: usize = 60;
/// Intervalo entre amostras de bitrate.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Curva ease-out cúbica sobre `t` limitado a 0..1.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Id da memória de "Reduzir movimento", publicada a cada quadro por `set_reduce_motion`.
fn reduce_motion_id() -> Id {
    Id::NULL.with("prismcast_reduce_motion")
}

/// Publica a preferência "Reduzir movimento" para os componentes que animam sem receber `app`.
pub fn set_reduce_motion(ctx: &Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(reduce_motion_id(), on));
}

/// `true` quando a animação deve ficar parada (preferência "Reduzir movimento").
pub fn reduce_motion(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(reduce_motion_id()).unwrap_or(false))
}

/// Progresso 0..1 (com ease-out) de um popup que abre/fecha. Usa a memória de animação
/// do egui, então precisa ser chamada todo frame, mesmo com o popup fechado. Abrir leva
/// `POPUP_FADE_SECS`, fechar `POPUP_CLOSE_SECS`; com "Reduzir movimento" não há transição.
pub fn fade_scale_in(ctx: &Context, id: Id, open: bool) -> f32 {
    if reduce_motion(ctx) {
        return if open { 1.0 } else { 0.0 };
    }
    let secs = if open {
        POPUP_FADE_SECS
    } else {
        POPUP_CLOSE_SECS
    };
    ease_out_cubic(ctx.animate_bool_with_time(id, open, secs))
}

/// Transição disparada por um evento (live iniciou/terminou, gravação iniciou/parou).
#[derive(Debug, Clone, Copy, Default)]
pub struct LiveTransition {
    started: Option<Instant>,
}

impl LiveTransition {
    pub fn trigger(&mut self, now: Instant) {
        self.started = Some(now);
    }

    /// Progresso linear 0..1 em `TRANSITION_SECS`; 1.0 quando nenhuma transição está ativa.
    pub fn linear(&self, now: Instant) -> f32 {
        match self.started {
            None => 1.0,
            Some(t) => (now.saturating_duration_since(t).as_secs_f32() / TRANSITION_SECS).min(1.0),
        }
    }

    /// Progresso suavizado (ease-out cúbico).
    pub fn progress(&self, now: Instant) -> f32 {
        ease_out_cubic(self.linear(now))
    }

    /// Intensidade do brilho: sobe e desce ao longo da transição, 0 fora dela.
    pub fn pulse(&self, now: Instant) -> f32 {
        if self.started.is_none() {
            return 0.0;
        }
        (std::f32::consts::PI * self.linear(now)).sin().max(0.0)
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.linear(now) < 1.0
    }
}

/// Nível de saúde de um destino, para o ponto colorido da barra de status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthLevel {
    Good,
    Warning,
    Critical,
}

/// Classifica o destino a partir do estado reportado pelo engine e do bitrate atual.
pub fn health_level(state: &str, has_error: bool, bitrate_kbps: u32) -> HealthLevel {
    if has_error || state == "error" {
        HealthLevel::Critical
    } else if state == "live" && bitrate_kbps > 0 {
        HealthLevel::Good
    } else {
        // connecting, reconnecting, idle ou live sem bitrate ainda.
        HealthLevel::Warning
    }
}

/// Estado de animação e de modo ao vivo guardado no app (um campo em `PrismCastNativeApp`).
#[derive(Debug, Default)]
pub struct MotionState {
    prev_live: Option<bool>,
    prev_recording: Option<bool>,
    pub live_transition: LiveTransition,
    pub record_transition: LiveTransition,
    settings_revealed: bool,
    history: HashMap<String, VecDeque<u32>>,
    last_sample: Option<Instant>,
}

impl MotionState {
    /// Detecta mudanças de estado desde o frame anterior. Chamar uma vez por frame.
    pub fn observe_frame(&mut self, live: bool, recording: bool, now: Instant) {
        if let Some(prev) = self.prev_live {
            if prev != live {
                self.live_transition.trigger(now);
                if !live {
                    // Ao terminar a live, os ajustes voltam sozinhos e a revelação manual é descartada.
                    self.settings_revealed = false;
                }
            }
        }
        if let Some(prev) = self.prev_recording {
            if prev != recording {
                self.record_transition.trigger(now);
            }
        }
        self.prev_live = Some(live);
        self.prev_recording = Some(recording);
    }

    /// `true` quando os painéis de ajuste devem ficar ocultos (live ativa + preferência ligada,
    /// sem revelação manual nesta sessão).
    pub fn settings_hidden(&self, live: bool, hide_pref: bool) -> bool {
        live && hide_pref && !self.settings_revealed
    }

    pub fn settings_revealed(&self) -> bool {
        self.settings_revealed
    }

    pub fn toggle_settings_reveal(&mut self) {
        self.settings_revealed = !self.settings_revealed;
    }

    /// Acrescenta uma amostra de bitrate por destino, no máximo uma por `SAMPLE_INTERVAL`.
    pub fn record_bitrates<'a>(
        &mut self,
        now: Instant,
        samples: impl IntoIterator<Item = (&'a str, u32)>,
    ) {
        if let Some(last) = self.last_sample {
            if now.saturating_duration_since(last) < SAMPLE_INTERVAL {
                return;
            }
        }
        self.last_sample = Some(now);
        for (id, kbps) in samples {
            let ring = self.history.entry(id.to_string()).or_default();
            if ring.len() == SPARKLINE_LEN {
                ring.pop_front();
            }
            ring.push_back(kbps);
        }
    }

    /// Histórico recente de bitrate de um destino (mais antigo primeiro).
    pub fn history(&self, id: &str) -> Vec<u32> {
        self.history
            .get(id)
            .map(|r| r.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Descarta o histórico (ao sair do ar).
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.last_sample = None;
    }
}

/// Converte amostras de bitrate em pontos dentro de `rect` (X crescente, Y invertido).
/// Escala pelo mínimo e máximo da janela; série constante fica no meio da altura.
pub fn sparkline_points(samples: &[u32], rect: Rect) -> Vec<Pos2> {
    if samples.is_empty() {
        return Vec::new();
    }
    let min = samples.iter().copied().min().unwrap_or(0) as f32;
    let max = samples.iter().copied().max().unwrap_or(0) as f32;
    let span = max - min;
    let n = samples.len();
    samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = if n == 1 {
                rect.right()
            } else {
                rect.left() + rect.width() * i as f32 / (n - 1) as f32
            };
            let norm = if span > 0.0 {
                (v as f32 - min) / span
            } else {
                0.5
            };
            Pos2::new(x, rect.bottom() - norm * rect.height())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    #[test]
    fn motion_ease_out_cubic_endpoints_and_midpoint() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-6);
    }

    #[test]
    fn motion_ease_out_cubic_is_monotonic_and_clamped() {
        let mut prev = -1.0;
        for i in 0..=100 {
            let v = ease_out_cubic(i as f32 / 100.0);
            assert!(v >= prev);
            prev = v;
        }
        assert_eq!(ease_out_cubic(-3.0), 0.0);
        assert_eq!(ease_out_cubic(7.0), 1.0);
    }

    #[test]
    fn motion_live_transition_progress_and_pulse() {
        let t0 = Instant::now();
        let mut tr = LiveTransition::default();
        assert_eq!(tr.progress(t0), 1.0);
        assert_eq!(tr.pulse(t0), 0.0);
        assert!(!tr.is_active(t0));

        tr.trigger(t0);
        assert_eq!(tr.linear(t0), 0.0);
        assert!(tr.is_active(t0));
        let mid = t0 + Duration::from_millis(300);
        assert!((tr.linear(mid) - 0.5).abs() < 1e-3);
        assert!(tr.pulse(mid) > 0.99, "pulse peaks mid-transition");
        let end = t0 + Duration::from_millis(600);
        assert_eq!(tr.linear(end), 1.0);
        assert!(tr.pulse(end).abs() < 1e-3);
        assert!(!tr.is_active(end));
    }

    #[test]
    fn motion_health_level_rules() {
        assert_eq!(health_level("live", false, 4500), HealthLevel::Good);
        assert_eq!(health_level("live", false, 0), HealthLevel::Warning);
        assert_eq!(health_level("reconnecting", false, 0), HealthLevel::Warning);
        assert_eq!(health_level("connecting", false, 0), HealthLevel::Warning);
        assert_eq!(health_level("error", false, 0), HealthLevel::Critical);
        assert_eq!(health_level("live", true, 4500), HealthLevel::Critical);
    }

    #[test]
    fn motion_observe_frame_detects_edges_and_resets_reveal() {
        let t0 = Instant::now();
        let mut m = MotionState::default();
        m.observe_frame(false, false, t0);
        assert!(
            !m.live_transition.is_active(t0),
            "first frame is not a transition"
        );

        m.observe_frame(true, false, t0);
        assert!(m.live_transition.is_active(t0));
        assert!(!m.record_transition.is_active(t0));
        assert!(m.settings_hidden(true, true));
        assert!(!m.settings_hidden(true, false));
        assert!(!m.settings_hidden(false, true));

        m.toggle_settings_reveal();
        assert!(!m.settings_hidden(true, true));

        m.observe_frame(false, true, t0);
        assert!(m.record_transition.is_active(t0));
        assert!(!m.settings_revealed(), "live ended: reveal is discarded");
    }

    #[test]
    fn motion_bitrate_history_is_capped_and_throttled() {
        let t0 = Instant::now();
        let mut m = MotionState::default();
        m.record_bitrates(t0, [("a", 4000)]);
        m.record_bitrates(t0 + Duration::from_millis(200), [("a", 9999)]);
        assert_eq!(
            m.history("a"),
            vec![4000],
            "samples closer than 1s are skipped"
        );
        for i in 1..=(SPARKLINE_LEN as u64 + 10) {
            m.record_bitrates(t0 + Duration::from_secs(i), [("a", i as u32)]);
        }
        let h = m.history("a");
        assert_eq!(h.len(), SPARKLINE_LEN);
        assert_eq!(*h.last().unwrap(), SPARKLINE_LEN as u32 + 10);
        m.clear_history();
        assert!(m.history("a").is_empty());
    }

    #[test]
    fn motion_sparkline_points_geometry() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 10.0));
        assert!(sparkline_points(&[], rect).is_empty());

        let pts = sparkline_points(&[1, 2, 3], rect);
        assert_eq!(pts.len(), 3);
        assert!(pts[0].x < pts[1].x && pts[1].x < pts[2].x);
        assert!((pts[0].y - 10.0).abs() < 1e-4, "min at bottom");
        assert!(pts[2].y.abs() < 1e-4, "max at top");

        let flat = sparkline_points(&[5, 5, 5], rect);
        assert!(flat.iter().all(|p| (p.y - 5.0).abs() < 1e-4));
    }
}

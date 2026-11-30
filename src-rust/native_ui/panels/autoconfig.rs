//! Assistente de auto-configuração (modal): Uso → Destino → Fps → Teste → Resultado.
//!
//! A UI só dispara comandos (`autoconfig.start`, `autoconfig.cancel`, `autoconfig.apply`) e
//! reage aos eventos `autoconfig:progress` e `autoconfig:result`; as medições ficam no motor.

use super::*;
use crate::autoconfig::{
    AutoconfigMode, AutoconfigProgress, AutoconfigResult, FpsPreference, Note, Recommendation,
};
use crate::protocol::{EncoderKind, EncoderPreset, PlatformId, RateControl};
use std::sync::{Arc, Mutex};

/// Passo atual do assistente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WizardStep {
    #[default]
    Usage,
    Destination,
    Fps,
    Test,
    Result,
}

/// Estado do assistente (vive em `PrismCastNativeApp`).
#[derive(Default)]
pub struct AutoconfigUi {
    pub open: bool,
    pub step: WizardStep,
    pub mode: AutoconfigMode,
    pub destination_id: Option<String>,
    pub fps_pref: FpsPreference,
    /// Confirmação do aviso "pode aparecer ao vivo" (plataformas que não são a Twitch).
    pub confirmed_live: bool,
    pub running: bool,
    pub progress: Vec<AutoconfigProgress>,
    pub result: Option<AutoconfigResult>,
    pub error: Option<String>,
    /// Resposta do `autoconfig.start` vinda da tarefa em segundo plano.
    start_reply: Arc<Mutex<Option<serde_json::Value>>>,
}

impl AutoconfigUi {
    /// Abre o assistente no primeiro passo. Um teste em andamento continua visível.
    pub fn open_wizard(&mut self) {
        self.open = true;
        if !self.running {
            self.step = WizardStep::Usage;
            self.progress.clear();
            self.result = None;
            self.error = None;
        }
    }

    /// Recebe eventos do motor (`autoconfig:progress` / `autoconfig:result`).
    pub fn on_event(&mut self, event: &str, payload: &serde_json::Value) {
        match event {
            "autoconfig:progress" => {
                if let Ok(p) = serde_json::from_value::<AutoconfigProgress>(payload.clone()) {
                    self.running = true;
                    self.progress.push(p);
                }
            }
            "autoconfig:result" => {
                self.running = false;
                if payload.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    if let Some(res) = payload
                        .get("result")
                        .and_then(|r| serde_json::from_value::<AutoconfigResult>(r.clone()).ok())
                    {
                        self.result = Some(res);
                        self.error = None;
                        self.step = WizardStep::Result;
                    }
                } else {
                    self.error = payload
                        .get("error")
                        .and_then(|e| e.as_str())
                        .map(str::to_string)
                        .or_else(|| Some(tr("O teste foi interrompido.").to_string()));
                }
            }
            _ => {}
        }
    }

    /// Lê a resposta pendente do `autoconfig.start` (chamado a cada quadro).
    fn poll_start_reply(&mut self) {
        let reply = self
            .start_reply
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(v) = reply {
            if v.get("ok").and_then(|o| o.as_bool()) != Some(true) {
                self.running = false;
                self.error = v.get("error").and_then(|e| e.as_str()).map(str::to_string);
            }
        }
    }
}

fn encoder_label(kind: EncoderKind) -> &'static str {
    match kind {
        EncoderKind::Auto => tr("Automático"),
        EncoderKind::X264 => tr("x264 (CPU)"),
        EncoderKind::OpenH264 => tr("OpenH264 (CPU)"),
        EncoderKind::Nvenc => tr("NVENC (NVIDIA)"),
        EncoderKind::Qsv => tr("QSV (Intel)"),
        EncoderKind::Amf => tr("AMF (AMD)"),
        EncoderKind::Vaapi => tr("VAAPI (Linux)"),
        EncoderKind::VideoToolbox => tr("VideoToolbox (macOS)"),
    }
}

fn rate_label(rc: RateControl) -> &'static str {
    match rc {
        RateControl::Cbr => tr("CBR (taxa constante)"),
        RateControl::Vbr => tr("VBR (taxa variável)"),
        RateControl::Cqp => tr("CQP (qualidade constante)"),
    }
}

fn preset_label(p: EncoderPreset) -> &'static str {
    match p {
        EncoderPreset::Quality => tr("Qualidade"),
        EncoderPreset::Balanced => tr("Equilibrado"),
        EncoderPreset::Performance => tr("Desempenho"),
    }
}

fn note_text(note: Note) -> &'static str {
    match note {
        Note::NoMeasurement => tr(
            "Não foi possível medir a banda; usamos um valor conservador. Rode o teste de novo com a conexão estável.",
        ),
        Note::UnstableConnection => tr(
            "A conexão não sustentou nem o menor degrau: bitrate reduzido ao mínimo seguro. Verifique a rede.",
        ),
        Note::PlatformCap => tr("O bitrate medido passou do teto desta plataforma; usamos o teto."),
        Note::Fps30Hardware => {
            tr("60 fps foram pedidos, mas o hardware não sustenta com folga; usando 30 fps.")
        }
        Note::HardwareUnknown => tr("Hardware não medido; usamos 30 fps por segurança."),
        Note::SoftwareSlow => tr("CPU lenta para x264 em 1080p: preset de desempenho escolhido."),
        Note::RecordingCqp => {
            tr("Gravação com qualidade constante (CQP): o bitrate da rede não se aplica.")
        }
    }
}

/// Bloco de texto de aviso (fundo âmbar sutil).
fn warning_box(ui: &mut Ui, text: &str) {
    let prism = ui.ctx().prism_theme();
    Frame::NONE
        .fill(prism.palette.accent_warm.gamma_multiply(0.16))
        .corner_radius(8.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.label(theme::text(
                ui,
                text,
                12.0,
                FontWeight::Medium,
                prism.palette.text_primary,
            ));
        });
}

fn muted(ui: &mut Ui, text: &str) {
    let prism = ui.ctx().prism_theme();
    ui.add(egui::Label::new(theme::text(
        ui,
        text,
        12.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    )));
}

/// Abre o assistente a partir de qualquer lugar (Ajustes, onboarding, paleta).
pub(crate) fn show_autoconfig_wizard(app: &mut PrismCastNativeApp, ctx: &Context) {
    app.autoconfig_ui.poll_start_reply();
    if !app.autoconfig_ui.open {
        return;
    }
    let mut open = app.autoconfig_ui.open;
    let mut action = WizardAction::None;

    theme::glass_modal_scrim(ctx, "autoconfig");
    egui::Window::new(tr("Assistente de configuração"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(620.0, 0.0))
        .frame(theme::glass_modal_frame())
        .show(ctx, |ui| {
            theme::glass_window_bg(ui);
            let step = app.autoconfig_ui.step;
            muted(
                ui,
                &format!(
                    "{} / 5",
                    match step {
                        WizardStep::Usage => 1,
                        WizardStep::Destination => 2,
                        WizardStep::Fps => 3,
                        WizardStep::Test => 4,
                        WizardStep::Result => 5,
                    }
                ),
            );
            ui.add_space(6.0);
            match step {
                WizardStep::Usage => usage_step(app, ui, &mut action),
                WizardStep::Destination => destination_step(app, ui, &mut action),
                WizardStep::Fps => fps_step(app, ui, &mut action),
                WizardStep::Test => test_step(app, ui, &mut action),
                WizardStep::Result => result_step(app, ui, &mut action),
            }
        });
    app.autoconfig_ui.open = open;

    match action {
        WizardAction::None => {}
        WizardAction::Goto(step) => app.autoconfig_ui.step = step,
        WizardAction::Close => app.autoconfig_ui.open = false,
        WizardAction::Start => start_test(app),
        WizardAction::Cancel => app.run_command("autoconfig.cancel", json!({}), None),
        WizardAction::Apply => {
            app.run_command(
                "autoconfig.apply",
                json!({}),
                Some(tr("Configuração recomendada aplicada.").to_string()),
            );
            app.autoconfig_ui.open = false;
        }
    }
}

#[derive(Clone, Copy)]
enum WizardAction {
    None,
    Goto(WizardStep),
    Close,
    Start,
    Cancel,
    Apply,
}

fn start_test(app: &mut PrismCastNativeApp) {
    let ui_state = &mut app.autoconfig_ui;
    ui_state.progress.clear();
    ui_state.result = None;
    ui_state.error = None;
    ui_state.running = true;
    let params = json!({
        "mode": if ui_state.mode == AutoconfigMode::Record { "record" } else { "stream" },
        "fpsPreference": if ui_state.fps_pref == FpsPreference::Thirty { "30" } else { "60" },
        "destinationId": ui_state.destination_id,
        "confirmed": ui_state.confirmed_live,
    });
    let engine = app.engine.clone();
    let slot = ui_state.start_reply.clone();
    app.rt.spawn(async move {
        let reply = engine.handle_command("autoconfig.start", params).await;
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(reply);
    });
}

fn usage_step(app: &mut PrismCastNativeApp, ui: &mut Ui, action: &mut WizardAction) {
    let s = &mut app.autoconfig_ui;
    ui.label(theme::text(
        ui,
        tr("O que você quer configurar?"),
        15.0,
        FontWeight::Semibold,
        ui.ctx().prism_theme().palette.text_primary,
    ));
    ui.add_space(8.0);
    ui.radio_value(
        &mut s.mode,
        AutoconfigMode::Stream,
        tr("Transmitir: mede sua conexão e recomenda bitrate, resolução e fps."),
    );
    ui.radio_value(
        &mut s.mode,
        AutoconfigMode::Record,
        tr("Só gravar: sem rede; recomenda qualidade constante com base no hardware."),
    );
    ui.add_space(16.0);
    footer(ui, action, None, |ui, action| {
        let next = if s.mode == AutoconfigMode::Stream {
            WizardStep::Destination
        } else {
            WizardStep::Fps
        };
        if theme::button(
            ui,
            tr("Próximo"),
            BtnOpts::new(Btn::Accent)
                .icon(Icon::ChevronRight)
                .height(34.0),
        )
        .clicked()
        {
            *action = WizardAction::Goto(next);
        }
    });
}

fn destination_step(app: &mut PrismCastNativeApp, ui: &mut Ui, action: &mut WizardAction) {
    let destinations: Vec<(String, String, PlatformId, bool)> = app
        .settings
        .destinations
        .iter()
        .filter(|d| d.has_key)
        .map(|d| (d.id.clone(), d.name.clone(), d.platform, d.enabled))
        .collect();
    let s = &mut app.autoconfig_ui;
    ui.label(theme::text(
        ui,
        tr("Escolha o destino para o teste de conexão"),
        15.0,
        FontWeight::Semibold,
        ui.ctx().prism_theme().palette.text_primary,
    ));
    ui.add_space(8.0);
    if destinations.is_empty() {
        muted(
            ui,
            tr("Nenhum destino com chave. Adicione uma chave em Destinos e volte aqui."),
        );
        footer(ui, action, Some(WizardStep::Usage), |_, _| {});
        return;
    }
    let selected_name = s
        .destination_id
        .as_ref()
        .and_then(|id| destinations.iter().find(|d| &d.0 == id))
        .map(|d| d.1.clone())
        .unwrap_or_else(|| tr("Selecione…").to_string());
    theme::GlassCombo::from_id_salt("autoconfig_destination")
        .selected_text(selected_name)
        .width(320.0)
        .show_ui(ui, |ui| {
            for (id, name, _, _) in &destinations {
                if ui
                    .selectable_value(&mut s.destination_id, Some(id.clone()), name)
                    .clicked()
                {
                    s.confirmed_live = false;
                }
            }
        });
    ui.add_space(10.0);
    let chosen = s
        .destination_id
        .as_ref()
        .and_then(|id| destinations.iter().find(|d| &d.0 == id))
        .map(|d| d.2);
    let needs_confirm = chosen.is_some_and(|p| p != PlatformId::Twitch);
    match chosen {
        Some(PlatformId::Twitch) => warning_box(
            ui,
            tr("Twitch: o teste usa bandwidthtest=true e não vai ao ar."),
        ),
        Some(_) => {
            warning_box(
                ui,
                tr("Esta plataforma pode mostrar o teste ao vivo por alguns segundos. Use fora de uma transmissão real."),
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut s.confirmed_live,
                tr("Entendo o aviso e quero testar mesmo assim"),
            );
        }
        None => {}
    }
    ui.add_space(14.0);
    let ready = chosen.is_some() && (!needs_confirm || s.confirmed_live);
    footer(ui, action, Some(WizardStep::Usage), |ui, action| {
        ui.add_enabled_ui(ready, |ui| {
            if theme::button(
                ui,
                tr("Próximo"),
                BtnOpts::new(Btn::Accent)
                    .icon(Icon::ChevronRight)
                    .height(34.0),
            )
            .clicked()
            {
                *action = WizardAction::Goto(WizardStep::Fps);
            }
        });
    });
}

fn fps_step(app: &mut PrismCastNativeApp, ui: &mut Ui, action: &mut WizardAction) {
    let s = &mut app.autoconfig_ui;
    ui.label(theme::text(
        ui,
        tr("Preferência de fps"),
        15.0,
        FontWeight::Semibold,
        ui.ctx().prism_theme().palette.text_primary,
    ));
    ui.add_space(8.0);
    ui.radio_value(
        &mut s.fps_pref,
        FpsPreference::Sixty,
        tr("60 fps se o hardware permitir (mais fluido, usa mais CPU/GPU)"),
    );
    ui.radio_value(
        &mut s.fps_pref,
        FpsPreference::Thirty,
        tr("30 fps (mais leve e mais estável em conexões modestas)"),
    );
    ui.add_space(14.0);
    let back = if s.mode == AutoconfigMode::Stream {
        WizardStep::Destination
    } else {
        WizardStep::Usage
    };
    footer(ui, action, Some(back), |ui, action| {
        if theme::button(
            ui,
            tr("Próximo"),
            BtnOpts::new(Btn::Accent)
                .icon(Icon::ChevronRight)
                .height(34.0),
        )
        .clicked()
        {
            *action = WizardAction::Goto(WizardStep::Test);
        }
    });
}

fn test_step(app: &mut PrismCastNativeApp, ui: &mut Ui, action: &mut WizardAction) {
    let s = &mut app.autoconfig_ui;
    let stream = s.mode == AutoconfigMode::Stream;
    ui.label(theme::text(
        ui,
        tr("Teste"),
        15.0,
        FontWeight::Semibold,
        ui.ctx().prism_theme().palette.text_primary,
    ));
    ui.add_space(6.0);

    if let Some(err) = s.error.clone() {
        warning_box(ui, &err);
        ui.add_space(10.0);
    }

    if !s.running && s.progress.is_empty() {
        muted(
            ui,
            if stream {
                tr("Mede o hardware e envia um teste de cerca de 8 s por degrau para o destino escolhido. Pode ser cancelado a qualquer momento.")
            } else {
                tr("Mede o hardware com uma codificação de 2 s em 1080p. Nada é enviado pela rede.")
            },
        );
        ui.add_space(12.0);
        footer(ui, action, Some(WizardStep::Fps), |ui, action| {
            if theme::button(
                ui,
                tr("Iniciar teste"),
                BtnOpts::new(Btn::Accent).icon(Icon::Check).height(34.0),
            )
            .clicked()
            {
                *action = WizardAction::Start;
            }
        });
        return;
    }

    for p in &s.progress {
        if p.phase == "hardware" {
            let text = if p.passed {
                format!("{} {:.2}×", tr("Hardware: velocidade de 1080p60"), p.speed)
            } else {
                tr("Hardware: não foi possível medir (usando estimativa conservadora)").to_string()
            };
            muted(ui, &text);
        } else {
            let frac = (p.achieved_kbps / p.target_kbps.max(1) as f32).clamp(0.0, 1.0);
            let label = format!(
                "{} {} · {} {:.0} kbps · speed {:.2}× {}",
                tr("Degrau"),
                p.target_kbps,
                tr("medido"),
                p.achieved_kbps,
                p.speed,
                if p.passed { "✓" } else { "✗" }
            );
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(label)
                    .desired_width(560.0),
            );
            ui.add_space(4.0);
        }
    }
    if s.running {
        ui.add_space(6.0);
        muted(ui, tr("Teste em andamento..."));
        ui.add_space(10.0);
        footer(ui, action, None, |ui, action| {
            if theme::button(
                ui,
                tr("Cancelar teste"),
                BtnOpts::new(Btn::Tally).icon(Icon::Close).height(34.0),
            )
            .clicked()
            {
                *action = WizardAction::Cancel;
            }
        });
    } else if s.error.is_some() {
        footer(ui, action, Some(WizardStep::Fps), |ui, action| {
            if theme::button(
                ui,
                tr("Tentar de novo"),
                BtnOpts::new(Btn::Accent).height(34.0),
            )
            .clicked()
            {
                *action = WizardAction::Start;
            }
        });
    }
}

fn result_step(app: &mut PrismCastNativeApp, ui: &mut Ui, action: &mut WizardAction) {
    let Some(res) = app.autoconfig_ui.result.clone() else {
        muted(ui, tr("Sem resultado."));
        return;
    };
    let rec = &res.recommendation;
    let prism = ui.ctx().prism_theme();
    ui.label(theme::text(
        ui,
        tr("Resultado"),
        15.0,
        FontWeight::Semibold,
        prism.palette.text_primary,
    ));
    if let Some(kbps) = res.measured_kbps {
        muted(
            ui,
            &format!("{} {kbps} kbps", tr("Banda medida (sustentada):")),
        );
    }
    ui.add_space(8.0);

    let current = current_values(app, rec.mode);
    let rows = recommended_rows(rec);
    egui::Grid::new("autoconfig_result_grid")
        .num_columns(3)
        .spacing([18.0, 6.0])
        .striped(true)
        .show(ui, |ui| {
            for head in [tr("Ajuste"), tr("Atual"), tr("Recomendado")] {
                ui.label(theme::text(
                    ui,
                    head,
                    11.0,
                    FontWeight::Semibold,
                    prism.palette.text_muted,
                ));
            }
            ui.end_row();
            for ((label, cur), (_, new)) in current.iter().zip(rows.iter()) {
                ui.label(theme::text(
                    ui,
                    *label,
                    12.5,
                    FontWeight::Medium,
                    prism.palette.text_secondary,
                ));
                ui.label(theme::text(
                    ui,
                    cur.clone(),
                    12.5,
                    FontWeight::Regular,
                    prism.palette.text_muted,
                ));
                ui.label(theme::text(
                    ui,
                    new.clone(),
                    12.5,
                    FontWeight::Semibold,
                    prism.palette.text_primary,
                ));
                ui.end_row();
            }
        });

    if !rec.notes.is_empty() {
        ui.add_space(10.0);
        for note in &rec.notes {
            muted(ui, &format!("• {}", note_text(*note)));
        }
    }
    ui.add_space(14.0);
    footer(ui, action, None, |ui, action| {
        if theme::button(
            ui,
            tr("Aplicar"),
            BtnOpts::new(Btn::Accent).icon(Icon::Check).height(34.0),
        )
        .clicked()
        {
            *action = WizardAction::Apply;
        }
    });
}

/// Linhas (rótulo, valor) do que está configurado hoje, na mesma ordem de [`recommended_rows`].
fn current_values(app: &PrismCastNativeApp, mode: AutoconfigMode) -> Vec<(&'static str, String)> {
    let st = &app.settings;
    match mode {
        AutoconfigMode::Stream => {
            let enc = &st.stream_encoder;
            vec![
                (
                    tr("Resolução"),
                    format!("{}×{}", st.video.output_width, st.video.output_height),
                ),
                (tr("Fps"), format!("{:.0}", st.video.fps())),
                (tr("Encoder"), encoder_label(enc.kind).to_string()),
                (
                    tr("Controle de taxa"),
                    rate_label(enc.rate_control).to_string(),
                ),
                (tr("Bitrate"), format!("{} kbps", enc.bitrate_kbps)),
                (tr("Preset"), preset_label(enc.preset).to_string()),
                (tr("Keyframe"), format!("{} s", enc.keyint_sec)),
            ]
        }
        AutoconfigMode::Record => {
            let enc = &st.recording.encoder;
            vec![
                (
                    tr("Resolução"),
                    format!("{}×{}", st.video.output_width, st.video.output_height),
                ),
                (tr("Fps"), format!("{:.0}", st.video.fps())),
                (tr("Encoder"), encoder_label(enc.kind).to_string()),
                (
                    tr("Controle de taxa"),
                    rate_label(enc.rate_control).to_string(),
                ),
                (tr("Qualidade (CQ)"), enc.cq.to_string()),
                (tr("Preset"), preset_label(enc.preset).to_string()),
                (tr("Keyframe"), format!("{} s", enc.keyint_sec)),
            ]
        }
    }
}

/// Linhas recomendadas, com os mesmos rótulos de [`current_values`].
fn recommended_rows(rec: &Recommendation) -> Vec<(&'static str, String)> {
    let stream = rec.mode == AutoconfigMode::Stream;
    let mut rows = vec![
        (tr("Resolução"), format!("{}×{}", rec.width, rec.height)),
        (tr("Fps"), rec.fps.to_string()),
        (tr("Encoder"), encoder_label(rec.encoder).to_string()),
        (
            tr("Controle de taxa"),
            rate_label(rec.rate_control).to_string(),
        ),
    ];
    if stream {
        rows.push((tr("Bitrate"), format!("{} kbps", rec.bitrate_kbps)));
    } else {
        rows.push((tr("Qualidade (CQ)"), rec.cq.to_string()));
    }
    rows.push((tr("Preset"), preset_label(rec.preset).to_string()));
    rows.push((tr("Keyframe"), format!("{} s", rec.keyint_sec)));
    rows
}

/// Rodapé: Cancelar (fecha o assistente; um teste em andamento continua), Voltar opcional
/// e `primary` à direita.
fn footer(
    ui: &mut Ui,
    action: &mut WizardAction,
    back: Option<WizardStep>,
    primary: impl FnOnce(&mut Ui, &mut WizardAction),
) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if theme::button(ui, tr("Cancelar"), BtnOpts::new(Btn::Ghost).small()).clicked() {
            *action = WizardAction::Close;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            primary(ui, action);
            if let Some(prev) = back {
                if theme::button(
                    ui,
                    tr("Voltar"),
                    BtnOpts::new(Btn::Secondary)
                        .icon(Icon::ChevronLeft)
                        .height(34.0),
                )
                .clicked()
                {
                    *action = WizardAction::Goto(prev);
                }
            }
        });
    });
}

/// Cartão de ferramentas para a tela de Ajustes: abre o assistente e o visualizador de logs.
pub(crate) fn show_settings_tools_card(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    Frame::NONE
        .fill(prism.palette.text_primary.gamma_multiply(0.04))
        .corner_radius(10.0)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.label(theme::text(
                ui,
                tr("Configuração e diagnóstico"),
                14.0,
                FontWeight::Semibold,
                prism.palette.text_primary,
            ));
            muted(
                ui,
                tr("Deixe o PrismCast sugerir bitrate, resolução e encoder para sua conexão e seu computador."),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::button(
                    ui,
                    tr("Assistente de configuração"),
                    BtnOpts::new(Btn::Accent).height(32.0),
                )
                .clicked()
                {
                    app.autoconfig_ui.open_wizard();
                }
                if theme::button(
                    ui,
                    tr("Logs e relatórios"),
                    BtnOpts::new(Btn::Secondary).height(32.0),
                )
                .clicked()
                {
                    app.log_viewer.open = true;
                }
            });
        });
}

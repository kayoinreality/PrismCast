//! Visualizador de logs da sessão e aviso de falha da sessão anterior.
//!
//! "Enviar log" é só copiar ou salvar o arquivo: nada sai da máquina pela rede.

use super::*;
use crate::startup_log;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Linhas mostradas (as mais recentes); o arquivo completo fica em disco.
const TAIL_LINES: usize = 3000;
const LEVELS: [&str; 6] = ["Todos", "ERROR", "WARN", "INFO", "DEBUG", "TRACE"];

/// Estado do visualizador (vive em `PrismCastNativeApp`).
pub struct LogViewerState {
    pub open: bool,
    /// Relatório de falha da sessão anterior ainda não visto.
    pub crash_notice: Option<PathBuf>,
    level: usize,
    search: String,
    auto_scroll: bool,
    lines: Vec<String>,
    loaded_at: Option<Instant>,
    status: Option<String>,
}

impl Default for LogViewerState {
    fn default() -> Self {
        Self {
            open: false,
            crash_notice: None,
            level: 0,
            search: String::new(),
            auto_scroll: true,
            lines: Vec::new(),
            loaded_at: None,
            status: None,
        }
    }
}

impl LogViewerState {
    /// Verifica se há relatório de falha pendente no início da sessão.
    pub fn check_crash_on_start() -> Option<PathBuf> {
        startup_log::pending_crash_report(&startup_log::logs_dir())
    }

    fn reload(&mut self) {
        let Some(path) = startup_log::current_session_log() else {
            self.lines = vec![tr("Log de arquivo indisponível nesta sessão.").to_string()];
            self.loaded_at = Some(Instant::now());
            return;
        };
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        let start = all.len().saturating_sub(TAIL_LINES);
        self.lines = all[start..].iter().map(|s| s.to_string()).collect();
        self.loaded_at = Some(Instant::now());
    }

    /// Linhas que passam pelo filtro de nível e pela busca.
    fn visible(&self) -> Vec<&str> {
        let level = LEVELS[self.level];
        let needle = self.search.trim().to_lowercase();
        self.lines
            .iter()
            .filter(|l| {
                let lvl_ok =
                    level == "Todos" || l.split_whitespace().nth(1).is_some_and(|t| t == level);
                lvl_ok && (needle.is_empty() || l.to_lowercase().contains(&needle))
            })
            .map(String::as_str)
            .collect()
    }
}

/// Desenha o visualizador (quando aberto) e o aviso de falha (quando pendente).
pub(crate) fn show_log_viewer(app: &mut PrismCastNativeApp, ctx: &Context) {
    show_crash_notice(app, ctx);
    if !app.log_viewer.open {
        return;
    }
    let due = app
        .log_viewer
        .loaded_at
        .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
    if due {
        app.log_viewer.reload();
    }
    ctx.request_repaint_after(Duration::from_millis(500));

    let mut open = app.log_viewer.open;
    let mut copy = false;
    let mut save = false;
    let mut open_dir = false;
    let size = Vec2::new(760.0, 460.0);
    egui::Window::new(theme::window_title(ctx, tr("Logs da sessão")))
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_size(size)
        .default_pos(theme::centered_pos(ctx, size))
        .frame(theme::glass_modal_frame(ctx))
        .show(ctx, |ui| {
            let st = &mut app.log_viewer;
            ui.horizontal_wrapped(|ui| {
                theme::GlassCombo::from_id_salt("log_level_filter")
                    .selected_text(LEVELS[st.level])
                    .show_ui(ui, |ui| {
                        for (i, name) in LEVELS.iter().enumerate() {
                            ui.selectable_value(&mut st.level, i, *name);
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut st.search)
                        .hint_text(tr("Buscar…"))
                        .desired_width(240.0),
                );
                ui.checkbox(&mut st.auto_scroll, tr("Rolar automaticamente"));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::button(ui, tr("Copiar"), BtnOpts::new(Btn::Secondary).height(30.0))
                    .clicked()
                {
                    copy = true;
                }
                if theme::button(
                    ui,
                    tr("Salvar como…"),
                    BtnOpts::new(Btn::Secondary).height(30.0),
                )
                .clicked()
                {
                    save = true;
                }
                if theme::button(
                    ui,
                    tr("Abrir pasta de logs"),
                    BtnOpts::new(Btn::Ghost).height(30.0),
                )
                .clicked()
                {
                    open_dir = true;
                }
            });
            if let Some(status) = &st.status {
                ui.label(theme::text(
                    ui,
                    status,
                    11.5,
                    FontWeight::Regular,
                    ui.ctx().prism_theme().palette.text_secondary,
                ));
            }
            ui.add_space(6.0);

            let visible = st.visible();
            let text: String = visible.join("\n");
            let auto = st.auto_scroll;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(auto)
                .show(ui, |ui| {
                    let mut body = text.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut body)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .interactive(false),
                    );
                });
        });
    app.log_viewer.open = open;

    if copy {
        let visible = app.log_viewer.visible().join("\n");
        ctx.copy_text(visible);
        app.log_viewer.status = Some(tr("Logs copiados para a área de transferência.").into());
    }
    if save {
        let default_name = startup_log::current_session_log()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "prismcast.log".into());
        if let Some(dest) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter("log", &["log", "txt"])
            .save_file()
        {
            let result = match startup_log::current_session_log() {
                Some(src) => std::fs::copy(&src, &dest).map(|_| ()),
                None => std::fs::write(&dest, app.log_viewer.lines.join("\n")),
            };
            app.log_viewer.status = Some(match result {
                Ok(()) => format!("{} {}", tr("Log salvo em"), dest.display()),
                Err(e) => format!("{}: {e}", tr("Não foi possível salvar o log")),
            });
        }
    }
    if open_dir {
        open_logs_dir(app);
    }
}

fn open_logs_dir(app: &mut PrismCastNativeApp) {
    let dir = startup_log::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Err(e) = open::that(&dir) {
        app.notify(
            format!("{}: {e}", tr("Não foi possível abrir a pasta de logs")),
            true,
        );
    }
}

/// Aviso "O PrismCast fechou inesperadamente da última vez" com "Ver relatório" e
/// "Abrir pasta de logs".
fn show_crash_notice(app: &mut PrismCastNativeApp, ctx: &Context) {
    let Some(report) = app.log_viewer.crash_notice.clone() else {
        return;
    };
    let prism = ctx.prism_theme();
    let mut close = false;
    let mut view = false;
    let mut dir = false;
    egui::Window::new(theme::window_title(ctx, tr("Relatório de falha")))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -64.0))
        .fixed_size(Vec2::new(520.0, 0.0))
        .frame(theme::glass_modal_frame(ctx))
        .show(ctx, |ui| {
            ui.label(theme::text(
                ui,
                tr("O PrismCast fechou inesperadamente da última vez"),
                14.0,
                FontWeight::Semibold,
                prism.palette.text_primary,
            ));
            ui.add_space(4.0);
            ui.label(theme::text(
                ui,
                tr("O relatório técnico foi salvo na pasta de logs. Nenhuma chave de transmissão é incluída."),
                12.0,
                FontWeight::Regular,
                prism.palette.text_secondary,
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if theme::button(ui, tr("Ver relatório"), BtnOpts::new(Btn::Accent).height(32.0))
                    .clicked()
                {
                    view = true;
                }
                if theme::button(
                    ui,
                    tr("Abrir pasta de logs"),
                    BtnOpts::new(Btn::Secondary).height(32.0),
                )
                .clicked()
                {
                    dir = true;
                }
                if theme::button(ui, tr("Dispensar"), BtnOpts::new(Btn::Ghost).height(32.0))
                    .clicked()
                {
                    close = true;
                }
            });
        });
    if view {
        if let Err(e) = open::that(&report) {
            app.notify(
                format!("{}: {e}", tr("Não foi possível abrir o relatório")),
                true,
            );
        }
    }
    if dir {
        open_logs_dir(app);
    }
    if view || dir || close {
        startup_log::mark_crash_seen(&startup_log::logs_dir(), &report);
        app.log_viewer.crash_notice = None;
    }
}

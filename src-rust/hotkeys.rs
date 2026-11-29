//! Atalhos globais e de app. O modelo (`HotkeyBinding`, `HotkeyTarget`) fica em `protocol.rs`;
//! aqui ficam o parse dos aceleradores, a detecção de conflitos e o listener do SO:
//!
//! - Windows: `RegisterHotKey` para ações de disparo único; ações "manter pressionado"
//!   (pressionar para falar/mudo) fazem polling de `GetAsyncKeyState` (~15 ms).
//! - Linux/macOS: crate `global-hotkey` (X11 no Linux, Carbon no macOS), que informa
//!   pressionar e soltar.
//! - Wayland não tem atalhos globais: o escopo `Global` cai para `App` (ver
//!   [`global_hotkeys_supported`]).
//!
//! Cada evento vai para o callback como [`HotkeyEvent`] (id do atalho + pressionado/solto).
//! O callback leva o evento ao canal do engine (`AppEngine::hotkey_tx`), que executa a ação
//! em `hotkey_dispatch`; atalhos de escopo App são repassados à interface.
//!
//! No macOS o gerenciador do `global-hotkey` é criado na thread principal (ver
//! [`init_main_thread_manager`]); o listener usa essa instância e lê o canal global de eventos.

use crate::protocol::{HotkeyBinding, HotkeyBindings, HotkeyScope};
use std::collections::HashMap;
#[cfg(windows)]
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedAccelerator {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub vk: u32,
    pub canonical: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConflict {
    pub accelerator: String,
    /// Ids dos atalhos que usam o mesmo acelerador.
    pub ids: Vec<String>,
}

/// Evento do listener: o atalho `id` foi pressionado (`pressed`) ou solto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub id: String,
    pub pressed: bool,
}

/// `false` quando o SO não entrega atalhos globais (sessão Wayland). Nesse caso os atalhos de
/// escopo global funcionam só com a janela focada.
pub fn global_hotkeys_supported() -> bool {
    if cfg!(all(unix, not(target_os = "macos"))) {
        let wayland_session = std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
            || std::env::var_os("WAYLAND_DISPLAY").is_some();
        !wayland_session
    } else {
        true
    }
}

/// Escopo efetivo de um atalho na plataforma atual (Global vira App sem suporte do SO).
pub fn effective_scope(binding: &HotkeyBinding) -> HotkeyScope {
    match binding.scope {
        HotkeyScope::Global if !global_hotkeys_supported() => HotkeyScope::App,
        other => other,
    }
}

/// Faz parse de uma string de acelerador (suporta formato Electron `CommandOrControl+Shift+M`,
/// `Ctrl+Alt+F1` ou `e.code` do DOM como `KeyM`, `Digit1`, `Numpad0`, `Space`, `ArrowUp`).
pub fn parse_accelerator(raw: &str) -> Result<ParsedAccelerator, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Atalho vazio".to_string());
    }

    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key_token: Option<&str> = None;

    for part in trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "commandorcontrol" | "cmdorctrl" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "meta" | "super" | "cmd" | "command" | "win" => meta = true,
            _ => {
                if key_token.is_some() {
                    return Err(format!("Mais de uma tecla principal em '{trimmed}'"));
                }
                key_token = Some(part);
            }
        }
    }

    let key_str = key_token.ok_or_else(|| format!("Nenhuma tecla principal em '{trimmed}'"))?;
    if !(ctrl || alt || shift || meta) {
        return Err(format!(
            "Atalho '{trimmed}' precisa de pelo menos um modificador (Ctrl, Alt ou Shift)"
        ));
    }

    let (vk, norm_key) = parse_key_vk(key_str)
        .ok_or_else(|| format!("Tecla desconhecida '{key_str}' em '{trimmed}'"))?;

    let mut parts = Vec::with_capacity(5);
    if ctrl {
        parts.push("CommandOrControl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if meta {
        parts.push("Super");
    }
    parts.push(norm_key.as_str());

    Ok(ParsedAccelerator {
        ctrl,
        alt,
        shift,
        meta,
        vk,
        canonical: parts.join("+"),
    })
}

fn parse_key_vk(raw: &str) -> Option<(u32, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // e.code: KeyA..KeyZ
    if let Some(rest) = trimmed
        .strip_prefix("Key")
        .or_else(|| trimmed.strip_prefix("key"))
    {
        if rest.len() == 1 {
            let ch = rest.chars().next()?.to_ascii_uppercase();
            if ch.is_ascii_alphabetic() {
                return Some((ch as u32, ch.to_string()));
            }
        }
    }

    // e.code: Digit0..Digit9
    if let Some(rest) = trimmed
        .strip_prefix("Digit")
        .or_else(|| trimmed.strip_prefix("digit"))
    {
        if rest.len() == 1 {
            let ch = rest.chars().next()?;
            if ch.is_ascii_digit() {
                return Some((ch as u32, ch.to_string()));
            }
        }
    }

    // e.code: Numpad0..Numpad9
    if let Some(rest) = trimmed
        .strip_prefix("Numpad")
        .or_else(|| trimmed.strip_prefix("numpad"))
    {
        if rest.len() == 1 {
            let ch = rest.chars().next()?;
            if ch.is_ascii_digit() {
                let n = ch as u32 - '0' as u32;
                return Some((0x60 + n, format!("Numpad{n}")));
            }
        }
    }

    // Unico caractere A-Z ou 0-9
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?.to_ascii_uppercase();
        if ch.is_ascii_alphanumeric() {
            return Some((ch as u32, ch.to_string()));
        }
    }

    let upper = trimmed.to_ascii_uppercase();
    // F1..F24
    if let Some(num_str) = upper.strip_prefix('F') {
        if let Ok(n) = num_str.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some((0x70 + (n - 1), format!("F{n}")));
            }
        }
    }

    let mapped = match upper.as_str() {
        "SPACE" | " " => (0x20, "Space"),
        "ENTER" | "RETURN" => (0x0D, "Return"),
        "TAB" => (0x09, "Tab"),
        "BACKSPACE" => (0x08, "Backspace"),
        "DELETE" | "DEL" => (0x2E, "Delete"),
        "INSERT" | "INS" => (0x2D, "Insert"),
        "HOME" => (0x24, "Home"),
        "END" => (0x23, "End"),
        "PAGEUP" => (0x21, "PageUp"),
        "PAGEDOWN" => (0x22, "PageDown"),
        "UP" | "ARROWUP" => (0x26, "Up"),
        "DOWN" | "ARROWDOWN" => (0x28, "Down"),
        "LEFT" | "ARROWLEFT" => (0x25, "Left"),
        "RIGHT" | "ARROWRIGHT" => (0x27, "Right"),
        "COMMA" | "," => (0xBC, "Comma"),
        "PERIOD" | "." => (0xBE, "Period"),
        "SLASH" | "/" => (0xBF, "Slash"),
        "MINUS" | "-" => (0xBD, "Minus"),
        "EQUAL" | "=" | "PLUS" => (0xBB, "Equal"),
        "BRACKETLEFT" | "[" => (0xDB, "BracketLeft"),
        "BRACKETRIGHT" | "]" => (0xDD, "BracketRight"),
        "BACKSLASH" | "\\" => (0xDC, "Backslash"),
        "SEMICOLON" | ";" => (0xBA, "Semicolon"),
        "QUOTE" | "'" => (0xDE, "Quote"),
        "BACKQUOTE" | "`" => (0xC0, "Backquote"),
        "PAUSE" => (0x13, "Pause"),
        "PRINTSCREEN" => (0x2C, "PrintScreen"),
        "NUMPADADD" => (0x6B, "NumpadAdd"),
        "NUMPADSUBTRACT" => (0x6D, "NumpadSubtract"),
        "NUMPADMULTIPLY" => (0x6A, "NumpadMultiply"),
        "NUMPADDIVIDE" => (0x6F, "NumpadDivide"),
        "NUMPADDECIMAL" => (0x6E, "NumpadDecimal"),
        _ => return None,
    };
    Some((mapped.0, mapped.1.to_string()))
}

/// Entradas com acelerador válido, na ordem em que foram configuradas.
fn valid_entries(bindings: &HotkeyBindings) -> Vec<(HotkeyBinding, ParsedAccelerator)> {
    bindings
        .entries()
        .into_iter()
        .filter(|b| !b.accelerator.trim().is_empty())
        .filter_map(|b| {
            let parsed = parse_accelerator(&b.accelerator).ok()?;
            Some((b, parsed))
        })
        .collect()
}

/// Detecta atalhos duplicados entre todas as entradas configuradas (qualquer escopo).
pub fn detect_conflicts(bindings: &HotkeyBindings) -> Vec<HotkeyConflict> {
    let mut by_canonical: HashMap<String, Vec<String>> = HashMap::new();
    for (binding, parsed) in valid_entries(bindings) {
        by_canonical
            .entry(parsed.canonical)
            .or_default()
            .push(binding.id);
    }
    let mut conflicts: Vec<HotkeyConflict> = by_canonical
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(accelerator, ids)| HotkeyConflict { accelerator, ids })
        .collect();
    conflicts.sort_by(|a, b| a.accelerator.cmp(&b.accelerator));
    conflicts
}

enum HotkeyCmd {
    Update(HotkeyBindings),
    Stop,
}

/// Gerenciador dos atalhos globais ligados a `HotkeyBindings`. Só registra entradas com
/// escopo `Global` que a plataforma suporta; as de escopo `App` são tratadas pela UI.
pub struct HotkeyManager {
    cmd_tx: Option<mpsc::UnboundedSender<HotkeyCmd>>,
    #[cfg(windows)]
    thread_id: Arc<Mutex<Option<u32>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl HotkeyManager {
    pub fn spawn<F>(initial: HotkeyBindings, on_event: F) -> Self
    where
        F: Fn(HotkeyEvent) + Send + Sync + 'static,
    {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        #[cfg(windows)]
        let thread_id = Arc::new(Mutex::new(None));
        #[cfg(windows)]
        let tid_ref = thread_id.clone();

        let worker = std::thread::Builder::new()
            .name("prismcast-hotkeys".to_string())
            .spawn(move || {
                #[cfg(windows)]
                run_windows_hotkey_loop(initial, cmd_rx, tid_ref, on_event);
                #[cfg(not(windows))]
                run_global_hotkey_loop(initial, cmd_rx, on_event);
            })
            .ok();

        Self {
            cmd_tx: Some(cmd_tx),
            #[cfg(windows)]
            thread_id,
            worker,
        }
    }

    pub fn update_bindings(&self, bindings: HotkeyBindings) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(HotkeyCmd::Update(bindings));
            self.wake_loop();
        }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(HotkeyCmd::Stop);
            self.wake_loop();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }

    #[cfg(windows)]
    fn wake_loop(&self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};

        if let Some(tid) = *self.thread_id.lock().unwrap() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP + 1, WPARAM(0), LPARAM(0));
            }
        }
    }

    #[cfg(not(windows))]
    fn wake_loop(&self) {}
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Gerenciador do `global-hotkey` criado na thread principal (só macOS).
///
/// O Carbon instala o handler de atalhos na thread que cria o gerenciador e entrega os eventos
/// pelo run loop principal, que o eframe roda. Por isso a criação acontece no início de `main`, e
/// o listener (outra thread) só registra e remove atalhos e lê `GlobalHotKeyEvent::receiver()`.
/// O tipo é `Send + Sync` no macOS, então pode ser compartilhado com esse thread.
#[cfg(target_os = "macos")]
static MACOS_MANAGER: std::sync::OnceLock<global_hotkey::GlobalHotKeyManager> =
    std::sync::OnceLock::new();

/// Cria o gerenciador de atalhos globais na thread atual (que deve ser a principal). Chamar no
/// início de `main`, antes de `eframe::run_native`. Sem efeito se já foi criado.
#[cfg(target_os = "macos")]
pub fn init_main_thread_manager() {
    if MACOS_MANAGER.get().is_some() {
        return;
    }
    match global_hotkey::GlobalHotKeyManager::new() {
        Ok(manager) => {
            let _ = MACOS_MANAGER.set(manager);
        }
        Err(err) => log::warn!("atalhos globais indisponíveis: {err}"),
    }
}

/// Tecla W3C (`e.code`) do acelerador, para o crate `global-hotkey`.
#[cfg(not(windows))]
fn global_code(key: &str) -> Option<global_hotkey::hotkey::Code> {
    use global_hotkey::hotkey::Code;
    let code = match key {
        "A" => Code::KeyA,
        "B" => Code::KeyB,
        "C" => Code::KeyC,
        "D" => Code::KeyD,
        "E" => Code::KeyE,
        "F" => Code::KeyF,
        "G" => Code::KeyG,
        "H" => Code::KeyH,
        "I" => Code::KeyI,
        "J" => Code::KeyJ,
        "K" => Code::KeyK,
        "L" => Code::KeyL,
        "M" => Code::KeyM,
        "N" => Code::KeyN,
        "O" => Code::KeyO,
        "P" => Code::KeyP,
        "Q" => Code::KeyQ,
        "R" => Code::KeyR,
        "S" => Code::KeyS,
        "T" => Code::KeyT,
        "U" => Code::KeyU,
        "V" => Code::KeyV,
        "W" => Code::KeyW,
        "X" => Code::KeyX,
        "Y" => Code::KeyY,
        "Z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "Numpad0" => Code::Numpad0,
        "Numpad1" => Code::Numpad1,
        "Numpad2" => Code::Numpad2,
        "Numpad3" => Code::Numpad3,
        "Numpad4" => Code::Numpad4,
        "Numpad5" => Code::Numpad5,
        "Numpad6" => Code::Numpad6,
        "Numpad7" => Code::Numpad7,
        "Numpad8" => Code::Numpad8,
        "Numpad9" => Code::Numpad9,
        "NumpadAdd" => Code::NumpadAdd,
        "NumpadSubtract" => Code::NumpadSubtract,
        "NumpadMultiply" => Code::NumpadMultiply,
        "NumpadDivide" => Code::NumpadDivide,
        "NumpadDecimal" => Code::NumpadDecimal,
        "Space" => Code::Space,
        "Return" => Code::Enter,
        "Tab" => Code::Tab,
        "Backspace" => Code::Backspace,
        "Delete" => Code::Delete,
        "Insert" => Code::Insert,
        "Home" => Code::Home,
        "End" => Code::End,
        "PageUp" => Code::PageUp,
        "PageDown" => Code::PageDown,
        "Up" => Code::ArrowUp,
        "Down" => Code::ArrowDown,
        "Left" => Code::ArrowLeft,
        "Right" => Code::ArrowRight,
        "Comma" => Code::Comma,
        "Period" => Code::Period,
        "Slash" => Code::Slash,
        "Minus" => Code::Minus,
        "Equal" => Code::Equal,
        "BracketLeft" => Code::BracketLeft,
        "BracketRight" => Code::BracketRight,
        "Backslash" => Code::Backslash,
        "Semicolon" => Code::Semicolon,
        "Quote" => Code::Quote,
        "Backquote" => Code::Backquote,
        "Pause" => Code::Pause,
        "PrintScreen" => Code::PrintScreen,
        other => {
            let n: u8 = other.strip_prefix('F')?.parse().ok()?;
            match n {
                1 => Code::F1,
                2 => Code::F2,
                3 => Code::F3,
                4 => Code::F4,
                5 => Code::F5,
                6 => Code::F6,
                7 => Code::F7,
                8 => Code::F8,
                9 => Code::F9,
                10 => Code::F10,
                11 => Code::F11,
                12 => Code::F12,
                _ => return None,
            }
        }
    };
    Some(code)
}

/// Converte o acelerador canônico (`CommandOrControl+Shift+M`) em `HotKey` do crate.
#[cfg(not(windows))]
fn global_hotkey_of(canonical: &str) -> Option<global_hotkey::hotkey::HotKey> {
    use global_hotkey::hotkey::{HotKey, Modifiers};
    let mut mods = Modifiers::empty();
    let mut key = "";
    for part in canonical.split('+') {
        match part {
            "CommandOrControl" => {
                mods |= if cfg!(target_os = "macos") {
                    Modifiers::META
                } else {
                    Modifiers::CONTROL
                }
            }
            "Alt" => mods |= Modifiers::ALT,
            "Shift" => mods |= Modifiers::SHIFT,
            "Super" => mods |= Modifiers::META,
            other => key = other,
        }
    }
    let code = global_code(key)?;
    Some(HotKey::new(Some(mods), code))
}

#[cfg(not(windows))]
fn run_global_hotkey_loop<F>(
    initial: HotkeyBindings,
    mut cmd_rx: mpsc::UnboundedReceiver<HotkeyCmd>,
    on_event: F,
) where
    F: Fn(HotkeyEvent) + Send + Sync + 'static,
{
    #[cfg(not(target_os = "macos"))]
    use global_hotkey::GlobalHotKeyManager;
    use global_hotkey::{GlobalHotKeyEvent, HotKeyState};

    // Linux/X11: o gerenciador é criado aqui mesmo (abre a própria conexão X11, que não exige
    // a thread principal).
    // Sem servidor gráfico (ou Wayland) ele não sobe: o app segue com escopo App.
    #[cfg(not(target_os = "macos"))]
    let own_manager = match GlobalHotKeyManager::new() {
        Ok(m) => Some(m),
        Err(err) => {
            log::warn!("atalhos globais indisponíveis: {err}");
            None
        }
    };
    #[cfg(not(target_os = "macos"))]
    let manager = own_manager.as_ref();
    // macOS: criado na thread principal por `init_main_thread_manager`.
    #[cfg(target_os = "macos")]
    let manager = MACOS_MANAGER.get();
    // id do HotKey do crate -> (id do atalho, dispara ao soltar também)
    let mut registered: HashMap<u32, (String, bool)> = HashMap::new();
    let mut held: Vec<global_hotkey::hotkey::HotKey> = Vec::new();

    let apply = |bindings: &HotkeyBindings,
                 held: &mut Vec<global_hotkey::hotkey::HotKey>,
                 registered: &mut HashMap<u32, (String, bool)>| {
        if let Some(m) = manager.as_ref() {
            for hk in held.drain(..) {
                let _ = m.unregister(hk);
            }
        }
        registered.clear();
        let Some(m) = manager.as_ref() else {
            return;
        };
        for (binding, parsed) in valid_entries(bindings) {
            if effective_scope(&binding) != HotkeyScope::Global {
                continue;
            }
            let Some(hk) = global_hotkey_of(&parsed.canonical) else {
                continue;
            };
            if m.register(hk).is_ok() {
                registered.insert(hk.id(), (binding.id.clone(), binding.action.is_hold()));
                held.push(hk);
            }
        }
    };

    apply(&initial, &mut held, &mut registered);

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HotkeyCmd::Update(bindings) => apply(&bindings, &mut held, &mut registered),
                HotkeyCmd::Stop => {
                    if let Some(m) = manager.as_ref() {
                        for hk in held.drain(..) {
                            let _ = m.unregister(hk);
                        }
                    }
                    return;
                }
            }
        }
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            let Some((id, is_hold)) = registered.get(&ev.id) else {
                continue;
            };
            let pressed = ev.state == HotKeyState::Pressed;
            // Ações de disparo único só reagem ao pressionar.
            if pressed || *is_hold {
                on_event(HotkeyEvent {
                    id: id.clone(),
                    pressed,
                });
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

#[cfg(windows)]
fn run_windows_hotkey_loop<F>(
    initial: HotkeyBindings,
    mut cmd_rx: mpsc::UnboundedReceiver<HotkeyCmd>,
    tid_ref: Arc<Mutex<Option<u32>>>,
    on_event: F,
) where
    F: Fn(HotkeyEvent) + Send + Sync + 'static,
{
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT,
        MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, PM_REMOVE, WM_APP,
        WM_HOTKEY, WM_QUIT,
    };

    unsafe {
        // Garante criacao da fila de mensagens da thread antes de expor o tid.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, Some(HWND::default()), 0, 0, PM_NOREMOVE);
        *tid_ref.lock().unwrap() = Some(GetCurrentThreadId());
    }

    /// Atalho "manter pressionado": acompanha a tecla por polling para ver a transição.
    struct HoldWatch {
        id: String,
        vk: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        meta: bool,
        down: bool,
    }

    let mut registered: HashMap<i32, String> = HashMap::new();
    let mut holds: Vec<HoldWatch> = Vec::new();

    let unregister_all = |reg: &mut HashMap<i32, String>| {
        for id in reg.keys() {
            unsafe {
                let _ = UnregisterHotKey(None, *id);
            }
        }
        reg.clear();
    };

    let apply_bindings = |bindings: &HotkeyBindings,
                          reg: &mut HashMap<i32, String>,
                          holds: &mut Vec<HoldWatch>| {
        unregister_all(reg);
        holds.clear();
        let mut next_id = 1i32;
        for (binding, parsed) in valid_entries(bindings) {
            if effective_scope(&binding) != HotkeyScope::Global {
                continue;
            }
            if binding.action.is_hold() {
                holds.push(HoldWatch {
                    id: binding.id,
                    vk: parsed.vk,
                    ctrl: parsed.ctrl,
                    alt: parsed.alt,
                    shift: parsed.shift,
                    meta: parsed.meta,
                    down: false,
                });
                continue;
            }
            let mut mods = MOD_NOREPEAT;
            if parsed.ctrl {
                mods |= MOD_CONTROL;
            }
            if parsed.alt {
                mods |= MOD_ALT;
            }
            if parsed.shift {
                mods |= MOD_SHIFT;
            }
            if parsed.meta {
                mods |= MOD_WIN;
            }
            let id = next_id;
            next_id += 1;
            let ok =
                unsafe { RegisterHotKey(None, id, HOT_KEY_MODIFIERS(mods.0), parsed.vk).is_ok() };
            if ok {
                reg.insert(id, binding.id);
            }
        }
    };

    apply_bindings(&initial, &mut registered, &mut holds);

    let key_down = |vk: u32| unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 };

    let mut msg = MSG::default();
    loop {
        // Com atalhos "manter pressionado" ativos, acorda a cada 15 ms para ler o teclado.
        if holds.is_empty() {
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if ret.0 <= 0 {
                break;
            }
            if msg.message == WM_HOTKEY {
                if let Some(id) = registered.get(&(msg.wParam.0 as i32)) {
                    on_event(HotkeyEvent {
                        id: id.clone(),
                        pressed: true,
                    });
                }
            } else if msg.message == WM_QUIT {
                break;
            }
        } else {
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    unregister_all(&mut registered);
                    *tid_ref.lock().unwrap() = None;
                    return;
                }
                if msg.message == WM_HOTKEY {
                    if let Some(id) = registered.get(&(msg.wParam.0 as i32)) {
                        on_event(HotkeyEvent {
                            id: id.clone(),
                            pressed: true,
                        });
                    }
                } else if msg.message != WM_APP + 1 {
                    unsafe {
                        DispatchMessageW(&msg);
                    }
                }
            }
            for watch in &mut holds {
                let mods_ok = (!watch.ctrl || key_down(0x11))
                    && (!watch.alt || key_down(0x12))
                    && (!watch.shift || key_down(0x10))
                    && (!watch.meta || key_down(0x5B) || key_down(0x5C));
                let now_down = mods_ok && key_down(watch.vk);
                if now_down != watch.down {
                    watch.down = now_down;
                    on_event(HotkeyEvent {
                        id: watch.id.clone(),
                        pressed: now_down,
                    });
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        let mut should_stop = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HotkeyCmd::Update(bindings) => {
                    apply_bindings(&bindings, &mut registered, &mut holds)
                }
                HotkeyCmd::Stop => should_stop = true,
            }
        }
        if should_stop {
            break;
        }
    }

    unregister_all(&mut registered);
    *tid_ref.lock().unwrap() = None;
}

/// Compatibilidade: listener sem configuração, só para testes e chamadores antigos.
pub fn spawn_global_hotkey_listener<F>(on_event: F) -> HotkeyManager
where
    F: Fn(HotkeyEvent) + Send + Sync + 'static,
{
    HotkeyManager::spawn(HotkeyBindings::default(), on_event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::HotkeyTarget;

    #[test]
    fn test_parse_accelerator_standard_and_dom_code() {
        let p1 = parse_accelerator("CommandOrControl+Shift+M").unwrap();
        assert!(p1.ctrl && p1.shift && !p1.alt && !p1.meta);
        assert_eq!(p1.vk, 0x4D);
        assert_eq!(p1.canonical, "CommandOrControl+Shift+M");

        // e.code em teclados ABNT2 (KeyM, Digit1, F9, ArrowUp)
        let p2 = parse_accelerator("Ctrl+Alt+KeyM").unwrap();
        assert_eq!(p2.vk, 0x4D);
        assert_eq!(p2.canonical, "CommandOrControl+Alt+M");

        let p3 = parse_accelerator("Ctrl+Shift+Digit1").unwrap();
        assert_eq!(p3.vk, 0x31);
        assert_eq!(p3.canonical, "CommandOrControl+Shift+1");

        let p4 = parse_accelerator("Alt+F10").unwrap();
        assert_eq!(p4.vk, 0x79);
        assert_eq!(p4.canonical, "Alt+F10");

        let p5 = parse_accelerator("Shift+ArrowUp").unwrap();
        assert_eq!(p5.vk, 0x26);
        assert_eq!(p5.canonical, "Shift+Up");
    }

    #[test]
    fn test_parse_accelerator_rejects_missing_modifier_or_key() {
        assert!(parse_accelerator("M").is_err());
        assert!(parse_accelerator("Ctrl+Shift").is_err());
        assert!(parse_accelerator("").is_err());
        assert!(parse_accelerator("Ctrl+UnknownKeyXYZ").is_err());
    }

    #[test]
    fn test_default_bindings_match_legacy_defaults() {
        let entries = HotkeyBindings::default().entries();
        assert_eq!(entries.len(), 6, "pausa da gravação não tem atalho padrão");
        assert!(entries
            .iter()
            .any(|b| b.id == "toggle-mic-mute" && b.accelerator == "CommandOrControl+Shift+M"));
        assert!(detect_conflicts(&HotkeyBindings::default()).is_empty());
    }

    #[test]
    fn test_detect_conflicts_finds_normalized_duplicates() {
        let mut bindings = HotkeyBindings::default();
        bindings.custom.push(HotkeyBinding {
            id: "extra".to_string(),
            action: HotkeyTarget::StartStream,
            accelerator: "Ctrl+Shift+KeyM".to_string(),
            scope: HotkeyScope::Global,
        });
        let conflicts = detect_conflicts(&bindings);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].accelerator, "CommandOrControl+Shift+M");
        assert!(conflicts[0].ids.contains(&"toggle-mic-mute".to_string()));
        assert!(conflicts[0].ids.contains(&"extra".to_string()));
    }

    #[test]
    fn test_legacy_fields_migrate_without_losing_bindings() {
        let raw = serde_json::json!({
            "toggleMicMute": "CommandOrControl+Alt+M",
            "toggleCamera": "",
            "saveReplayClip": "Ctrl+Shift+R"
        });
        let mut bindings: HotkeyBindings = serde_json::from_value(raw).unwrap();
        bindings.normalize();
        assert!(bindings.toggle_mic_mute.is_empty());
        let entries = bindings.entries();
        let mic = entries.iter().find(|b| b.id == "toggle-mic-mute").unwrap();
        assert_eq!(mic.accelerator, "CommandOrControl+Alt+M");
        assert_eq!(
            mic.action,
            HotkeyTarget::ToggleMuteChannel {
                channel_id: "mic".to_string()
            }
        );
        // Campo vazio não vira entrada, e campos ausentes contam como vazios.
        assert!(entries.iter().all(|b| b.id != "toggle-camera"));
        assert!(entries.iter().any(|b| b.id == "save-replay-clip"));
    }

    #[test]
    fn test_missing_legacy_fields_keep_old_defaults() {
        let mut bindings: HotkeyBindings =
            serde_json::from_value(serde_json::json!({ "toggleCamera": "Ctrl+Alt+K" })).unwrap();
        bindings.normalize();
        let entries = bindings.entries();
        assert!(entries.iter().any(|b| b.id == "toggle-camera"));
        assert!(entries.iter().all(|b| b.id != "toggle-mic-mute"));
    }

    #[test]
    fn test_custom_bindings_roundtrip_and_unique_ids() {
        let mut bindings = HotkeyBindings::default();
        let dup = bindings.custom[0].clone();
        bindings.custom.push(dup);
        bindings.normalize();
        let ids: std::collections::HashSet<_> = bindings.custom.iter().map(|b| &b.id).collect();
        assert_eq!(ids.len(), bindings.custom.len());

        let json = serde_json::to_value(&bindings).unwrap();
        let back: HotkeyBindings = serde_json::from_value(json).unwrap();
        assert_eq!(back.custom, bindings.custom);
    }

    #[test]
    fn test_hold_targets_are_marked() {
        assert!(HotkeyTarget::PushToTalk {
            channel_id: "mic".into()
        }
        .is_hold());
        assert!(!HotkeyTarget::SaveReplay.is_hold());
    }
}

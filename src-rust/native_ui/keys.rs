//! Detecção de atalhos pelo evento de tecla, com os modificadores **do próprio evento**.
//!
//! `InputState::modifiers` é o estado no fim do quadro. Num toque rápido (ou com a interface a
//! ~20 fps) o Ctrl pode ser solto no mesmo quadro em que o Z foi pressionado: aí
//! `i.modifiers.command && i.key_pressed(Z)` dá falso e o Ctrl+Z some. O evento `Key` guarda os
//! modificadores do instante do pressionamento, que é o que conta para um atalho.

use egui::{Event, Key, Modifiers};

/// `true` quando algum evento deste quadro pressionou `key` com exatamente `mods`
/// (Ctrl/⌘ tratados como "command"; Alt e Shift precisam bater).
pub fn shortcut_pressed(events: &[Event], key: Key, mods: Modifiers) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            Event::Key {
                key: k,
                pressed: true,
                modifiers,
                ..
            } if *k == key && modifiers.matches_exact(mods)
        )
    })
}

/// Modificadores de um atalho configurado (Ctrl/Alt/Shift).
pub fn modifiers_of(ctrl: bool, alt: bool, shift: bool) -> Modifiers {
    Modifiers {
        alt,
        ctrl: false,
        shift,
        mac_cmd: false,
        command: ctrl,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    const CTRL: Modifiers = Modifiers {
        alt: false,
        ctrl: true,
        shift: false,
        mac_cmd: false,
        command: true,
    };

    #[test]
    fn ctrl_released_in_same_frame_still_counts() {
        // Ctrl+Z num toque: no fim do quadro nenhum modificador está pressionado,
        // mas o evento do Z carrega o Ctrl.
        let events = vec![key(Key::Z, CTRL, true), key(Key::Z, CTRL, false)];
        assert!(shortcut_pressed(&events, Key::Z, Modifiers::COMMAND));
    }

    #[test]
    fn shift_must_match_exactly() {
        let ctrl_shift = Modifiers {
            shift: true,
            ..CTRL
        };
        let events = vec![key(Key::Z, ctrl_shift, true)];
        // Ctrl+Shift+Z é refazer, não desfazer.
        assert!(!shortcut_pressed(&events, Key::Z, Modifiers::COMMAND));
        assert!(shortcut_pressed(
            &events,
            Key::Z,
            Modifiers::COMMAND | Modifiers::SHIFT
        ));
    }

    #[test]
    fn plain_key_and_release_do_not_trigger() {
        let events = vec![key(Key::Z, Modifiers::NONE, true), key(Key::Z, CTRL, false)];
        assert!(!shortcut_pressed(&events, Key::Z, Modifiers::COMMAND));
    }

    #[test]
    fn configured_modifiers_map_ctrl_to_command() {
        let m = modifiers_of(true, false, true);
        assert!(m.command && m.shift && !m.alt);
        let events = vec![key(
            Key::S,
            Modifiers {
                shift: true,
                ..CTRL
            },
            true,
        )];
        assert!(shortcut_pressed(&events, Key::S, m));
    }
}

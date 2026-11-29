//! Ajustes de Rede da transmissão: reconexão automática, atraso e protocolos (SRT/WHIP).
//!
//! Dono: subagente "Rede". Chamado logo depois de `show_output_settings` em Ajustes.

use super::*;

pub(crate) fn show_network_settings(_app: &mut PrismCastNativeApp, _ui: &mut Ui) {}

//! Prioridade de CPU das threads de tempo real e do processo.
//!
//! Com um jogo usando 100% da CPU, o agendador do Windows atrasa threads comuns em dezenas de
//! milissegundos. Para o áudio isso é um estalo; para o vídeo, quadros repetidos.

use crate::protocol::ProcessPriority;

/// Papel da thread atual, do mais ao menos urgente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadRole {
    /// Mixer de áudio: acorda a cada 10 ms e trabalha por bem menos de 1 ms.
    Audio,
    /// Composição de vídeo.
    Video,
}

/// Aumenta a prioridade da thread atual. Falha em silêncio: sem ela, tudo funciona como antes.
pub fn raise_current_thread(role: ThreadRole) {
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
            THREAD_PRIORITY_TIME_CRITICAL,
        };
        let level = match role {
            ThreadRole::Audio => THREAD_PRIORITY_TIME_CRITICAL,
            ThreadRole::Video => THREAD_PRIORITY_ABOVE_NORMAL,
        };
        // SAFETY: o pseudo-handle da thread atual é sempre válido e não precisa ser fechado.
        if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), level) } {
            log::debug!("prioridade da thread {role:?} não alterada: {e}");
        }
    }
    #[cfg(not(windows))]
    {
        // Linux e macOS exigem privilégio para subir a prioridade; o agendador deles já favorece
        // threads que acordam, trabalham pouco e dormem.
        let _ = role;
    }
}

/// Aplica a prioridade do processo escolhida em Configurações > Geral. Só tem efeito no Windows.
pub fn apply_process_priority(priority: ProcessPriority) {
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS,
        };
        let class = match priority {
            ProcessPriority::Normal => NORMAL_PRIORITY_CLASS,
            ProcessPriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            ProcessPriority::High => HIGH_PRIORITY_CLASS,
        };
        // SAFETY: o pseudo-handle do processo atual é sempre válido e não precisa ser fechado.
        if let Err(e) = unsafe { SetPriorityClass(GetCurrentProcess(), class) } {
            log::warn!("prioridade do processo não alterada: {e}");
        }
    }
    #[cfg(not(windows))]
    let _ = priority;
}

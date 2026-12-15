//! Tradução de erros técnicos do motor para linguagem simples, com ação sugerida.
//!
//! Dono: subagente "Erros em linguagem simples".

use serde_json::Value;

/// Ação sugerida ao usuário junto de uma mensagem de erro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendlyAction {
    OpenSettings,
    OpenDestinations,
    OpenFolder(String),
    Retry,
}

impl FriendlyAction {
    /// Rótulo do botão exibido no toast.
    pub fn label(&self) -> &'static str {
        match self {
            FriendlyAction::OpenSettings => "Abrir configurações",
            FriendlyAction::OpenDestinations => "Ver destinos",
            FriendlyAction::OpenFolder(_) => "Abrir pasta",
            FriendlyAction::Retry => "Tentar novamente",
        }
    }
}

/// Erro já traduzido para o usuário.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendlyError {
    pub title: String,
    pub detail: String,
    pub action: Option<FriendlyAction>,
}

const FALLBACK_TITLE: &str = "Algo deu errado";
const MAX_RAW_CHARS: usize = 140;

fn err(title: &str, detail: &str, action: Option<FriendlyAction>) -> FriendlyError {
    FriendlyError {
        title: title.to_string(),
        detail: detail.to_string(),
        action,
    }
}

/// Converte uma mensagem técnica crua em um erro amigável em português.
pub fn humanize(raw: &str) -> FriendlyError {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));

    if has(&[
        "método desconhecido",
        "metodo desconhecido",
        "unknown method",
    ]) {
        return err(
            "Erro interno do aplicativo",
            "Uma ação não foi reconhecida pelo aplicativo. Isso é um defeito interno; por favor, informe-o aos desenvolvedores.",
            None,
        );
    }

    // Antes do "FFmpeg não encontrado": "Encoder not found" também contém "not found",
    // mas aqui o FFmpeg existe e rodou; o que falta é o encoder escolhido.
    if has(&[
        "unknown encoder",
        "encoder not found",
        "error selecting an encoder",
    ]) {
        return err(
            "Encoder de vídeo indisponível",
            "O FFmpeg não tem o encoder escolhido. Nas configurações do encoder, escolha \"Automático\".",
            Some(FriendlyAction::OpenSettings),
        );
    }

    let ffmpeg_missing = (has(&["ffmpeg"])
        && has(&[
            "not found",
            "notfound",
            "no such file",
            "não encontrado",
            "nao encontrado",
            "os error 2",
        ]))
        || (has(&["spawn"]) && has(&["notfound", "not found", "os error 2"]));
    if ffmpeg_missing {
        return err(
            "FFmpeg não encontrado",
            "O FFmpeg é necessário para transmitir e gravar. Reinstale o PrismCast ou instale o FFmpeg.",
            Some(FriendlyAction::OpenSettings),
        );
    }

    if has(&[
        "no space left",
        "disk full",
        "espaço insuficiente",
        "espaço em disco",
        "sem espaço",
    ]) {
        return err(
            "Sem espaço em disco",
            "Não há espaço suficiente para gravar. Libere espaço ou escolha outra pasta nas configurações.",
            Some(FriendlyAction::OpenSettings),
        );
    }

    if has(&[
        "permission denied",
        "access is denied",
        "acesso negado",
        "permissão negada",
        "os error 13",
    ]) {
        return err(
            "Sem permissão para gravar",
            "O PrismCast não pode gravar nessa pasta. Escolha outra pasta nas configurações.",
            Some(FriendlyAction::OpenSettings),
        );
    }

    if has(&["twitch"])
        && has(&[
            "login", "entrar", "autoriza", "expir", "recus", "denied", "expired", "token",
        ])
    {
        return err(
            "Login na Twitch não concluído",
            "A autorização da Twitch foi recusada ou expirou. Tente entrar novamente.",
            Some(FriendlyAction::OpenDestinations),
        );
    }

    if has(&[
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "invalid stream key",
        "chave inválida",
    ]) {
        return err(
            "Chave de transmissão recusada",
            "A plataforma recusou a chave de transmissão. Gere uma nova chave no site da plataforma e atualize o destino.",
            Some(FriendlyAction::OpenDestinations),
        );
    }

    if has(&["nenhum destino", "configure e habilite", "no destination"]) {
        return err(
            "Nenhum destino configurado",
            "Configure e habilite pelo menos um destino com chave de transmissão antes de iniciar.",
            Some(FriendlyAction::OpenDestinations),
        );
    }

    if has(&[
        "connection refused",
        "recusou a conexão",
        "conexão recusada",
    ]) {
        return err(
            "Servidor recusou a conexão",
            "O servidor de transmissão não aceitou a conexão. Verifique o endereço RTMP do destino.",
            Some(FriendlyAction::OpenDestinations),
        );
    }

    if has(&[
        "dns",
        "failed to lookup",
        "name or service not known",
        "nodename nor servname",
        "no such host",
    ]) {
        return err(
            "Endereço do servidor não encontrado",
            "Não foi possível localizar o endereço do servidor de transmissão. Confira o endereço RTMP.",
            Some(FriendlyAction::OpenDestinations),
        );
    }

    if has(&[
        "offline",
        "network is unreachable",
        "no route to host",
        "sem conexão",
        "sem internet",
    ]) {
        return err(
            "Sem conexão com a internet",
            "Verifique sua conexão e tente novamente.",
            Some(FriendlyAction::Retry),
        );
    }

    if has(&["timed out", "timeout", "tempo esgotado", "tempo limite"]) {
        return err(
            "Tempo esgotado ao conectar",
            "O servidor não respondeu a tempo. Verifique sua internet e tente novamente.",
            Some(FriendlyAction::Retry),
        );
    }

    if trimmed.is_empty() {
        return err(FALLBACK_TITLE, "Nenhum detalhe foi informado.", None);
    }

    let detail = if trimmed.chars().count() > MAX_RAW_CHARS {
        let mut s: String = trimmed.chars().take(MAX_RAW_CHARS - 3).collect();
        s.push_str("...");
        s
    } else {
        trimmed.to_string()
    };
    err(FALLBACK_TITLE, &detail, None)
}

/// Retorna `Some` com o erro traduzido quando a resposta do motor é `{"ok": false}`.
pub fn check_response(v: &Value) -> Option<FriendlyError> {
    if v.get("ok") != Some(&Value::Bool(false)) {
        return None;
    }
    let raw = v.get("error").and_then(Value::as_str).unwrap_or("");
    Some(humanize(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ffmpeg_missing() {
        let e = humanize("failed to spawn ffmpeg: No such file or directory (os error 2)");
        assert_eq!(e.title, "FFmpeg não encontrado");
        assert_eq!(e.action, Some(FriendlyAction::OpenSettings));
        let e = humanize("spawn ffmpeg: NotFound");
        assert_eq!(e.title, "FFmpeg não encontrado");
    }

    #[test]
    fn missing_encoder_is_not_missing_ffmpeg() {
        let e = humanize(
            "o FFmpeg encerrou com erro durante a gravação: [vost#0:0 @ 0000027ec8e5a280] \
             Unknown encoder 'libx264' | Error selecting an encoder | \
             Error opening output files: Encoder not found",
        );
        assert_eq!(e.title, "Encoder de vídeo indisponível");
        assert_eq!(e.action, Some(FriendlyAction::OpenSettings));
    }

    #[test]
    fn spawn_not_found_without_ffmpeg_word() {
        let e = humanize("spawn failed: NotFound");
        assert_eq!(e.title, "FFmpeg não encontrado");
    }

    #[test]
    fn rtmp_connection_refused() {
        let e = humanize("rtmp connect: Connection refused (os error 111)");
        assert_eq!(e.title, "Servidor recusou a conexão");
        assert_eq!(e.action, Some(FriendlyAction::OpenDestinations));
    }

    #[test]
    fn rtmp_timeout() {
        let e = humanize("rtmp handshake timed out");
        assert_eq!(e.title, "Tempo esgotado ao conectar");
        assert_eq!(e.action, Some(FriendlyAction::Retry));
    }

    #[test]
    fn dns_failure() {
        let e = humanize("failed to lookup address information: Name or service not known");
        assert_eq!(e.title, "Endereço do servidor não encontrado");
        assert_eq!(e.action, Some(FriendlyAction::OpenDestinations));
    }

    #[test]
    fn stream_key_rejected() {
        let e = humanize("server responded 401 Unauthorized");
        assert_eq!(e.title, "Chave de transmissão recusada");
        let e = humanize("HTTP 403 Forbidden");
        assert_eq!(e.title, "Chave de transmissão recusada");
    }

    #[test]
    fn disk_full() {
        let e = humanize("write failed: No space left on device");
        assert_eq!(e.title, "Sem espaço em disco");
        assert_eq!(e.action, Some(FriendlyAction::OpenSettings));
    }

    #[test]
    fn permission_denied_write() {
        let e = humanize("create file: Permission denied (os error 13)");
        assert_eq!(e.title, "Sem permissão para gravar");
        assert_eq!(e.action, Some(FriendlyAction::OpenSettings));
    }

    #[test]
    fn twitch_login_refused_or_expired() {
        let e = humanize("Twitch login expired, try again");
        assert_eq!(e.title, "Login na Twitch não concluído");
        let e = humanize("twitch: autorização recusada pelo usuário");
        assert_eq!(e.title, "Login na Twitch não concluído");
    }

    #[test]
    fn unknown_method_is_internal() {
        let e = humanize("Método desconhecido: foo_bar");
        assert_eq!(e.title, "Erro interno do aplicativo");
        assert_eq!(e.action, None);
        assert!(e.detail.contains("informe"));
    }

    #[test]
    fn network_offline() {
        let e = humanize("connect: Network is unreachable");
        assert_eq!(e.title, "Sem conexão com a internet");
        assert_eq!(e.action, Some(FriendlyAction::Retry));
    }

    #[test]
    fn no_destination_configured() {
        let e = humanize("Configure e habilite pelo menos um destino com chave de transmissão.");
        assert_eq!(e.title, "Nenhum destino configurado");
        assert_eq!(e.action, Some(FriendlyAction::OpenDestinations));
    }

    #[test]
    fn unknown_fallback_is_truncated() {
        let raw = "x".repeat(300);
        let e = humanize(&raw);
        assert_eq!(e.title, "Algo deu errado");
        assert_eq!(e.detail.chars().count(), MAX_RAW_CHARS);
        assert!(e.detail.ends_with("..."));
        assert_eq!(e.action, None);

        let short = humanize("coisa estranha");
        assert_eq!(short.detail, "coisa estranha");
    }

    #[test]
    fn empty_fallback() {
        let e = humanize("   ");
        assert_eq!(e.title, "Algo deu errado");
        assert_eq!(e.detail, "Nenhum detalhe foi informado.");
    }

    #[test]
    fn check_response_detects_failure() {
        assert!(check_response(&json!({ "ok": true })).is_none());
        assert!(check_response(&json!({ "status": {} })).is_none());
        let e = check_response(&json!({ "ok": false, "error": "Método desconhecido: x" })).unwrap();
        assert_eq!(e.title, "Erro interno do aplicativo");
        let e = check_response(&json!({ "ok": false })).unwrap();
        assert_eq!(e.title, "Algo deu errado");
    }
}

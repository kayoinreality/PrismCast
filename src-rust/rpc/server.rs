//! Validação de handshake (CSWSH / token) e servidor WebSocket RPC local.

#[allow(unused_imports)]
use super::*;

// ------------------------------------------------------------------ Validação & Servidor WebSocket RPC

/// Valida handshake HTTP do WebSocket RPC:
/// - Por padrão rejeita QUALQUER cabeçalho `Origin` (bloqueia CSWSH vindo de navegadores).
/// - Opcionalmente permite origens explicitamente configuradas em `allowed_origins` (nunca `*`).
/// - Exige token em `Authorization: Bearer <token>` ou query `?token=<token>` via `ConstantTimeEq`.
pub fn validate_ws_handshake_with_origins(
    req: &Request,
    expected_token: &str,
    allowed_origins: &[String],
) -> Result<(), (http::StatusCode, &'static str)> {
    if let Some(origin_val) = req.headers().get("origin") {
        let origin_str = origin_val.to_str().unwrap_or("").trim();
        let allowed = !origin_str.is_empty()
            && allowed_origins.iter().any(|candidate| {
                let c = candidate.trim();
                !c.is_empty() && c != "*" && c.eq_ignore_ascii_case(origin_str)
            });
        if !allowed {
            return Err((
                http::StatusCode::FORBIDDEN,
                "Origin header forbidden on local RPC",
            ));
        }
    }

    let auth_bearer = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .map(str::trim);

    let query_token: Option<String> = req.uri().query().and_then(|q| {
        Url::parse(&format!("http://localhost/?{q}"))
            .ok()
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == "token")
                    .map(|(_, v)| v.into_owned())
            })
    });

    let candidate = auth_bearer.or(query_token.as_deref());
    if !verify_token_constant_time(expected_token, candidate) {
        return Err((http::StatusCode::UNAUTHORIZED, "Invalid RPC token"));
    }

    Ok(())
}

/// Validação estrita padrão sem lista de origens permitidas.
pub fn validate_ws_handshake(
    req: &Request,
    expected_token: &str,
) -> Result<(), (http::StatusCode, &'static str)> {
    validate_ws_handshake_with_origins(req, expected_token, &[])
}

pub struct RpcServerConfig {
    pub port: u16,
    pub token: String,
}

impl Default for RpcServerConfig {
    fn default() -> Self {
        Self {
            port: RUST_RPC_PORT,
            token: generate_session_token(),
        }
    }
}

pub async fn run_rpc_server(
    engine: Arc<AppEngine>,
    cfg: RpcServerConfig,
    shutdown: CancellationToken,
) -> Result<(), String> {
    let addr = format!("127.0.0.1:{}", cfg.port);
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("Falha ao abrir porta RPC {addr}: {e}"))?;

    let token = Arc::new(cfg.token);

    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => break,
            res = listener.accept() => res,
        };
        let (stream, _) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                log::warn!("[rpc] erro transiente no accept: {err}");
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
        };

        let eng = engine.clone();
        let expected_token = token.clone();
        let conn_cancel = shutdown.clone();
        let allowed_origins = eng.store.snapshot().external_control.allow_browser_origins;

        tokio::spawn(async move {
            let mut ws_cfg = WebSocketConfig::default();
            ws_cfg.max_message_size = Some(MAX_RPC_WS_MESSAGE_BYTES);
            ws_cfg.max_frame_size = Some(MAX_RPC_WS_MESSAGE_BYTES);

            let ws_res = tokio_tungstenite::accept_hdr_async_with_config(
                stream,
                move |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
                    match validate_ws_handshake_with_origins(req, &expected_token, &allowed_origins)
                    {
                        Ok(()) => Ok(res),
                        Err((status, msg)) => Err(http::Response::builder()
                            .status(status)
                            .body(Some(msg.to_string()))
                            .unwrap()),
                    }
                },
                Some(ws_cfg),
            )
            .await;

            let Ok(ws_stream) = ws_res else {
                return;
            };

            eng.rpc_clients.fetch_add(1, Ordering::Relaxed);
            let ext_st = eng.external_control_status().await;
            eng.emit_serializable("external-control:status", &ext_st);

            let (mut ws_write, mut ws_read) = ws_stream.split();
            let (tx, mut rx) = mpsc::channel::<Message>(WS_WRITE_QUEUE_CAP);

            let write_task: JoinHandle<()> = tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    if ws_write.send(msg).await.is_err() {
                        break;
                    }
                }
            });

            let mut evt_rx = eng.subscribe();
            let tx_evt = tx.clone();
            let evt_cancel = conn_cancel.clone();
            let evt_forward = tokio::spawn(async move {
                loop {
                    let item = tokio::select! {
                        _ = evt_cancel.cancelled() => break,
                        r = evt_rx.recv() => r,
                    };
                    match item {
                        Ok(ev) => {
                            if let Ok(raw) = serde_json::to_string(&ev) {
                                // Eventos de telemetria/VU podem usar try_send para não bloquear a fila
                                if ev.event == "audio:levels" || ev.event == "telemetry:stats" {
                                    let _ = tx_evt.try_send(Message::Text(raw.into()));
                                } else if tx_evt.send(Message::Text(raw.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            log::debug!("[rpc] forwarder lagged ({skipped} eventos)");
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            loop {
                let item = tokio::select! {
                    _ = conn_cancel.cancelled() => break,
                    msg = ws_read.next() => msg,
                };
                let Some(Ok(msg)) = item else {
                    break;
                };

                match msg {
                    Message::Text(text) => {
                        let Ok(req) = serde_json::from_str::<RpcRequest>(&text) else {
                            continue;
                        };
                        let eng_call = eng.clone();
                        let tx_reply = tx.clone();
                        tokio::spawn(async move {
                            let req_id = req.id;
                            let response = eng_call.handle_command(&req.method, req.params).await;
                            if let Some(id) = req_id {
                                let reply = json!({
                                    "id": id,
                                    "result": response,
                                });
                                if let Ok(raw) = serde_json::to_string(&reply) {
                                    let _ = tx_reply.send(Message::Text(raw.into())).await;
                                }
                            }
                        });
                    }
                    Message::Binary(bytes) => {
                        eng.handle_binary(&bytes).await;
                    }
                    Message::Ping(payload) => {
                        let _ = tx.try_send(Message::Pong(payload));
                    }
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                    Message::Frame(_) => {}
                }
            }

            evt_forward.abort();
            write_task.abort();
            eng.rpc_clients.fetch_sub(1, Ordering::Relaxed);
            let ext_st = eng.external_control_status().await;
            eng.emit_serializable("external-control:status", &ext_st);
        });
    }

    Ok(())
}

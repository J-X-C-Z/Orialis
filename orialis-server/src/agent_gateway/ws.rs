//! Axum WebSocket endpoint for the Orialis ↔ Hermes Agent Gateway MVP.

use super::{protocol, AgentCommand, EventDisposition, RegistryError};
use crate::{AppError, AppState};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const DEBUG_REPLY_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MESSAGE_REPLY_TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub async fn upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Response {
    let node = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Node "));
    let node_identity = if node {
        match crate::node_control::agent_node_identity(&headers, &state.pool).await {
            Ok(identity) => Some(identity),
            Err(_) => {
                return (StatusCode::UNAUTHORIZED, "valid node credential required").into_response()
            }
        }
    } else {
        if let Err(status) = validate_agent_token(
            &headers,
            state.agent_device_token.as_deref(),
            &state.metadata.environment,
        ) {
            let message = if status == StatusCode::SERVICE_UNAVAILABLE {
                "Agent authentication is not configured on the server"
            } else {
                "valid Agent device token required"
            };
            return (
                status,
                Json(serde_json::json!({
                    "error": { "code": "unauthorized", "message": message }
                })),
            )
                .into_response();
        }
        None
    };
    ws.on_upgrade(move |socket| handle_socket(state, socket, headers, node_identity))
        .into_response()
}

fn validate_agent_token(
    headers: &HeaderMap,
    expected_token: Option<&str>,
    environment: &str,
) -> Result<(), StatusCode> {
    let Some(expected_token) = expected_token else {
        return if environment == "development" {
            Ok(())
        } else {
            Err(StatusCode::SERVICE_UNAVAILABLE)
        };
    };
    let valid = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && token == expected_token
        });
    if valid {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    #[test]
    fn development_allows_connection_without_configured_token() {
        assert_eq!(
            validate_agent_token(&HeaderMap::new(), None, "development"),
            Ok(())
        );
    }

    #[test]
    fn production_requires_server_token_configuration() {
        assert_eq!(
            validate_agent_token(&HeaderMap::new(), None, "production"),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
    }

    #[test]
    fn bearer_token_is_required_and_not_logged_or_returned() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer server-secret".parse().unwrap());
        assert_eq!(
            validate_agent_token(&headers, Some("server-secret"), "production"),
            Ok(())
        );
        headers.insert("authorization", "Bearer wrong-secret".parse().unwrap());
        assert_eq!(
            validate_agent_token(&headers, Some("server-secret"), "production"),
            Err(StatusCode::UNAUTHORIZED)
        );
    }
}

async fn handle_socket(
    state: Arc<AppState>,
    mut socket: WebSocket,
    headers: HeaderMap,
    node_identity: Option<(String, String)>,
) {
    let first_message = match tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => text.to_string(),
        Ok(Some(Ok(_))) => {
            let _ = send_error(
                &mut socket,
                "INVALID_MESSAGE",
                "first WebSocket message must be hello",
            )
            .await;
            return;
        }
        Ok(Some(Err(error))) => {
            tracing::warn!(%error, "Orialis Agent WebSocket failed during hello");
            return;
        }
        Ok(None) | Err(_) => {
            tracing::warn!("Orialis Agent WebSocket hello timed out or closed");
            return;
        }
    };

    let hello = match protocol::parse_message(&first_message) {
        Ok(protocol::GatewayMessage::Hello {
            device_id,
            client,
            plugin_version,
            platform,
            ..
        }) => (device_id, client, plugin_version, platform),
        Ok(_) => {
            let _ = send_error(
                &mut socket,
                "INVALID_MESSAGE",
                "first message must be hello",
            )
            .await;
            return;
        }
        Err(error) => {
            let _ = send_protocol_error(&mut socket, &error).await;
            return;
        }
    };

    if node_identity
        .as_ref()
        .is_some_and(|(_, device)| device != &hello.0)
    {
        let _ = send_error(
            &mut socket,
            "AGENT_DEVICE_REJECTED",
            "device does not match paired credential",
        )
        .await;
        return;
    }
    let user_id = match if let Some((owner, _)) = &node_identity {
        Ok(Some(owner.clone()))
    } else {
        resolve_agent_owner(&state).await
    } {
        Ok(Some(user_id)) => user_id,
        Ok(None) => {
            let _ = send_error(
                &mut socket,
                "AGENT_OWNER_REQUIRED",
                "configure ORIALIS_AGENT_USER_ID when the server has multiple users",
            )
            .await;
            return;
        }
        Err(error) => {
            tracing::error!(%error, "could not resolve the Orialis Agent owner");
            let _ = send_error(
                &mut socket,
                "AGENT_OWNER_INVALID",
                "the configured Orialis Agent owner does not exist",
            )
            .await;
            return;
        }
    };
    if !connection_authorized(&state, &headers, &node_identity, &user_id).await {
        let _ = send_error(
            &mut socket,
            "AGENT_DEVICE_REJECTED",
            "agent authorization expired",
        )
        .await;
        return;
    }
    if let Err(error) =
        register_agent_device(&state, &user_id, &hello.0, &hello.1, &hello.2, &hello.3).await
    {
        tracing::warn!(?error, device_id = %hello.0, "could not register Orialis Agent device");
        let _ = send_error(
            &mut socket,
            "AGENT_DEVICE_REJECTED",
            "agent device is not available",
        )
        .await;
        return;
    }

    let (command_tx, mut command_rx) = mpsc::channel(32);
    let connection_id = Uuid::now_v7().to_string();
    state
        .agent
        .register_connection(
            connection_id.clone(),
            user_id.clone(),
            hello.0.clone(),
            hello.3.clone(),
            command_tx,
        )
        .await;
    let mut ack = super::server_hello_ack();
    if let protocol::GatewayMessage::HelloAck { user_id: owner, .. } = &mut ack {
        *owner = Some(user_id.clone());
    }
    if send_message(&mut socket, &ack).await.is_err() {
        state.agent.remove_connection(&connection_id).await;
        return;
    }
    tracing::info!(device_id = %hello.0, platform = %hello.3, "orialis-hermes-plugin connected");

    let mut maintenance = tokio::time::interval(Duration::from_secs(1));
    maintenance.tick().await;
    loop {
        tokio::select! {
            incoming = socket.next() => {
                if !connection_authorized(&state, &headers, &node_identity, &user_id).await { break; }
                match incoming {
                    Some(Ok(Message::Text(text))) => handle_text(&state, &mut socket, &user_id, &hello.0, text.to_string()).await,
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() { break; }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        tracing::warn!(%error, "Orialis Agent WebSocket connection failed");
                        break;
                    }
                }
            }
            command = command_rx.recv() => {
                if !connection_authorized(&state, &headers, &node_identity, &user_id).await { break; }
                match command {
                    Some(AgentCommand::Send(message)) => {
                        if send_message(&mut socket, &message).await.is_err() { break; }
                    }
                    Some(AgentCommand::Close) | None => break,
                }
            }
            _ = maintenance.tick() => {
                if !connection_authorized(&state, &headers, &node_identity, &user_id).await { break; }
                for (request_id, session_id) in state.agent.expire_approvals(&hello.0).await {
                    let timeout = protocol::GatewayMessage::ApprovalResolve {
                        version: protocol::PROTOCOL_VERSION,
                        event_id: format!("approval-timeout-{}", Uuid::now_v7()),
                        seq: 0,
                        session_id,
                        request_id,
                        decision: protocol::ApprovalDecision::Timeout,
                        reason: Some("approval request timed out".into()),
                    };
                    if let Some(timeout) = state.agent.record_server_event(&hello.0, timeout).await {
                        state.mobile.notify(&user_id, protocol::mobile_event(serde_json::json!({
                            "kind":"agent_gateway_event", "event":timeout,
                        })));
                        if send_message(&mut socket, &timeout).await.is_err() { break; }
                    }
                }
            }
        }
    }

    state.agent.remove_connection(&connection_id).await;
    mark_agent_device_seen(&state, &user_id, &hello.0).await;
    state.mobile.notify(
        &user_id,
        protocol::mobile_event(serde_json::json!({
            "kind": "agent_devices_changed",
            "reason": "disconnected",
            "deviceId": hello.0,
        })),
    );
    tracing::info!(device_id = %hello.0, platform = %hello.3, "Orialis Agent WebSocket connection closed");
}

async fn connection_authorized(
    state: &AppState,
    headers: &HeaderMap,
    node_identity: &Option<(String, String)>,
    user_id: &str,
) -> bool {
    if let Some(expected) = node_identity {
        return crate::node_control::agent_node_identity(headers, &state.pool)
            .await
            .as_ref()
            .ok()
            == Some(expected);
    }
    crate::auth::user_is_active(&state.pool, user_id).await
        && crate::auth::identity_credential_allowed(&state.pool, user_id, "1970-01-01T00:00:00Z")
            .await
}

async fn resolve_agent_owner(state: &AppState) -> Result<Option<String>, sqlx::Error> {
    if let Some(user_id) = state.agent_user_id.as_deref() {
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active')",
        )
        .bind(user_id)
        .fetch_one(&state.pool)
        .await?;
        return Ok((exists != 0).then(|| user_id.to_owned()));
    }
    let users =
        sqlx::query_scalar::<_, String>("SELECT id FROM users ORDER BY created_at,id LIMIT 2")
            .fetch_all(&state.pool)
            .await?;
    Ok((users.len() == 1).then(|| users[0].clone()))
}

async fn register_agent_device(
    state: &AppState,
    user_id: &str,
    device_id: &str,
    client: &str,
    plugin_version: &str,
    platform: &str,
) -> Result<(), AppError> {
    if let Some(existing_user_id) =
        sqlx::query_scalar::<_, String>("SELECT user_id FROM agent_devices WHERE device_id=?")
            .bind(device_id)
            .fetch_optional(&state.pool)
            .await?
    {
        if existing_user_id != user_id {
            return Err(AppError::Unauthorized);
        }
    }
    let timestamp = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO agent_devices
            (device_id,user_id,client,plugin_version,platform,last_seen_at,created_at,updated_at)
         VALUES (?,?,?,?,?,?,?,?)
         ON CONFLICT(device_id) DO UPDATE SET
            client=excluded.client, plugin_version=excluded.plugin_version,
            platform=excluded.platform, last_seen_at=excluded.last_seen_at,
            updated_at=excluded.updated_at, version=agent_devices.version+1",
    )
    .bind(device_id)
    .bind(user_id)
    .bind(client)
    .bind(plugin_version)
    .bind(platform)
    .bind(&timestamp)
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&state.pool)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO agent_preferences
            (user_id,active_device_id,created_at,updated_at)
         VALUES (?,?,?,?)",
    )
    .bind(user_id)
    .bind(device_id)
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&state.pool)
    .await?;
    state.mobile.notify(
        user_id,
        protocol::mobile_event(serde_json::json!({
            "kind": "agent_devices_changed",
            "reason": "connected",
            "deviceId": device_id,
        })),
    );
    Ok(())
}

async fn mark_agent_device_seen(state: &AppState, user_id: &str, device_id: &str) {
    if let Err(error) = sqlx::query(
        "UPDATE agent_devices SET last_seen_at=?,updated_at=? WHERE user_id=? AND device_id=?",
    )
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(user_id)
    .bind(device_id)
    .execute(&state.pool)
    .await
    {
        tracing::warn!(%error, %device_id, "could not update Orialis Agent device heartbeat");
    }
}

async fn handle_text(
    state: &Arc<AppState>,
    socket: &mut WebSocket,
    user_id: &str,
    device_id: &str,
    text: String,
) {
    // Extension frames (delivery/command/artifact/session-control and the
    // legacy typing/stream helpers) are not part of the sequenced event
    // pipeline. Peek the type so they reach mobile instead of UnknownType.
    if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
        if let Some(message_type) = value.get("type").and_then(Value::as_str) {
            if protocol::is_extension_type(message_type)
                && !matches!(message_type, "session.info" | "session.reply")
            {
                handle_extension_frame(state, socket, user_id, text.as_str()).await;
                return;
            }
        }
    }
    match protocol::parse_message(&text) {
        Ok(protocol::GatewayMessage::Ping { .. }) => {
            let _ = send_message(
                socket,
                &protocol::GatewayMessage::Pong {
                    version: protocol::PROTOCOL_VERSION,
                },
            )
            .await;
        }
        Ok(
            message @ (protocol::GatewayMessage::WorkspaceResponse { .. }
            | protocol::GatewayMessage::SessionReply { .. }
            | protocol::GatewayMessage::MemoryResult { .. }),
        ) => {
            state
                .agent
                .resolve_reply_for_device(device_id, message)
                .await;
        }
        Ok(message @ protocol::GatewayMessage::MessageReply { .. }) => {
            let message_id = message.message_id().unwrap().to_owned();
            match accept_message_reply(state, user_id, device_id, message).await {
                Ok(ack) => {
                    // ACK only after the message and queue mutation commit. A
                    // native boundary/file may already have resolved the waiter.
                    let _ = send_message(socket, &ack).await;
                }
                Err(error) => {
                    tracing::warn!(%error, %message_id, "rejected or failed Agent reply persistence");
                    let _ = send_message(socket, &protocol::GatewayMessage::Error {
                        version: protocol::PROTOCOL_VERSION,
                        code: "REPLY_REJECTED".into(),
                        message: "reply could not be committed for this owner, conversation and device".into(),
                        reply_to: Some(message_id),
                    }).await;
                }
            }
        }
        Ok(message @ protocol::GatewayMessage::Error { .. }) => {
            // Unsolicited agent errors are diagnostic events, not replies to a
            // pending request. Only route correlated errors through the reply
            // resolver; otherwise they create misleading `without reply_to`
            // warnings and can interfere with delivery diagnostics.
            if message.reply_to().is_some() {
                state
                    .agent
                    .resolve_reply_for_device(device_id, message)
                    .await;
            } else {
                tracing::warn!(device_id = %device_id, "received unsolicited Orialis Agent error");
            }
        }
        Ok(message @ protocol::GatewayMessage::MessageAck { .. }) => {
            if message.reply_to().is_some() {
                state
                    .agent
                    .resolve_reply_for_device(device_id, message)
                    .await;
            } else {
                tracing::debug!("Orialis Hermes plugin acknowledged receipt");
            }
        }
        Ok(protocol::GatewayMessage::CapabilitiesHello {
            resume_from,
            capabilities,
            ..
        }) => {
            state
                .agent
                .set_peer_capabilities(device_id, capabilities)
                .await;
            let resume_from = resume_from.unwrap_or(0);
            let acknowledgement = state.agent.capabilities_ack(device_id, resume_from).await;
            if send_message(socket, &acknowledgement).await.is_err() {
                return;
            }
            for message in state.agent.replay_after(device_id, resume_from).await {
                if send_message(socket, &message).await.is_err() {
                    return;
                }
            }
        }
        Ok(message) if message.event_metadata().is_some() => {
            let Some((event_id, seq, _)) = message.event_metadata() else {
                return;
            };
            let disposition = state.agent.accept_event(device_id, message.clone()).await;
            match disposition {
                EventDisposition::Accepted => {
                    let raw = serde_json::from_str::<Value>(&text).ok();
                    let kind = raw
                        .as_ref()
                        .and_then(|value| value.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("event");
                    tracing::info!(%device_id, %event_id, seq, kind, "accepted Agent event");
                    if let Some(conversation_id) =
                        serde_json::from_str::<Value>(&text).ok().and_then(|raw| {
                            raw.get("conversation_id")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                    {
                        state
                            .agent
                            .touch_message_activity(device_id, &conversation_id)
                            .await;
                    }
                    if matches!(
                        &message,
                        protocol::GatewayMessage::ApprovalResolve { .. }
                            | protocol::GatewayMessage::ClarifyResolve { .. }
                    ) {
                        state
                            .agent
                            .resolve_reply_for_device(device_id, message.clone())
                            .await;
                    }
                    let _ = send_message(
                        socket,
                        &protocol::agent_ack(event_id, seq, "received", None),
                    )
                    .await;
                    state.mobile.notify(
                        user_id,
                        protocol::mobile_event(serde_json::json!({
                            "kind": "agent_gateway_event",
                            "conversationId": serde_json::from_str::<Value>(&text).ok()
                                .and_then(|raw| raw.get("conversation_id").cloned()),
                            "event": serde_json::to_value(message).unwrap_or(Value::Null),
                        })),
                    );
                }
                EventDisposition::Duplicate => {
                    let _ = send_message(
                        socket,
                        &protocol::agent_ack(event_id, seq, "duplicate", None),
                    )
                    .await;
                }
                EventDisposition::Gap { expected_seq } => {
                    let _ = send_message(
                        socket,
                        &protocol::agent_ack(event_id, seq, "gap", Some(expected_seq)),
                    )
                    .await;
                }
                EventDisposition::UnknownApproval => {
                    let _ =
                        send_message(socket, &protocol::agent_ack(event_id, seq, "unknown", None))
                            .await;
                    let _ = send_error(
                        socket,
                        "UNKNOWN_APPROVAL",
                        "approval request is not pending",
                    )
                    .await;
                }
                EventDisposition::StaleSession => {
                    let _ =
                        send_message(socket, &protocol::agent_ack(event_id, seq, "unknown", None))
                            .await;
                    let _ = send_error(
                        socket,
                        "STALE_SESSION",
                        "event belongs to a retired Agent process session",
                    )
                    .await;
                }
            }
        }
        Ok(protocol::GatewayMessage::AgentAck { .. })
        | Ok(protocol::GatewayMessage::CapabilitiesAck { .. }) => {}
        Ok(_) => {
            let _ = send_error(
                socket,
                "INVALID_MESSAGE",
                "message type is not valid from the plugin",
            )
            .await;
        }
        Err(error) => {
            let _ = send_protocol_error(socket, &error).await;
        }
    }
}

async fn send_message(
    socket: &mut WebSocket,
    message: &protocol::GatewayMessage,
) -> Result<(), ()> {
    let payload = serde_json::to_string(message).map_err(|_| ())?;
    socket
        .send(Message::Text(payload.into()))
        .await
        .map_err(|_| ())
}

/// Handles plugin frames that live outside the sequenced GatewayMessage enum.
/// Delivery frames are acknowledged so the plugin waiter unblocks; every
/// extension frame is mapped onto a mobile `event` the client already renders.
async fn handle_extension_frame(
    state: &Arc<AppState>,
    socket: &mut WebSocket,
    user_id: &str,
    text: &str,
) {
    let frame = match protocol::parse_extension(text) {
        Ok(frame) => frame,
        Err(error) => {
            let _ = send_protocol_error(socket, &error).await;
            return;
        }
    };
    if matches!(
        frame.message_type.as_str(),
        "delivery.send" | "cron.delivery" | "proactive.delivery"
    ) {
        let delivery_id = frame.raw["delivery_id"].as_str().unwrap_or_default();
        let conversation_id = frame.raw["conversation_id"].as_str();
        let ack = protocol::delivery_ack(delivery_id, "received", conversation_id);
        if let Ok(payload) = serde_json::to_string(&ack) {
            let _ = socket.send(Message::Text(payload.into())).await;
        }
    }
    for payload in protocol::extension_mobile_events(&frame) {
        state
            .mobile
            .notify(user_id, protocol::mobile_event(payload));
    }
}

async fn send_protocol_error(
    socket: &mut WebSocket,
    error: &protocol::ProtocolError,
) -> Result<(), ()> {
    send_message(socket, &protocol::error_for(error, None)).await
}

async fn send_error(socket: &mut WebSocket, code: &str, message: &str) -> Result<(), ()> {
    send_message(
        socket,
        &protocol::GatewayMessage::Error {
            version: protocol::PROTOCOL_VERSION,
            code: code.to_owned(),
            message: message.to_owned(),
            reply_to: None,
        },
    )
    .await
}

#[derive(Debug, Deserialize)]
pub struct DebugMessageInput {
    pub conversation_id: String,
    pub content: String,
    pub message_id: Option<String>,
}

pub async fn debug_message(
    State(state): State<Arc<AppState>>,
    Json(input): Json<DebugMessageInput>,
) -> Result<Json<protocol::GatewayMessage>, AppError> {
    if state.metadata.environment != "development" {
        return Err(AppError::NotFound);
    }
    if input.conversation_id.trim().is_empty() {
        return Err(AppError::BadRequest("conversation_id is required".into()));
    }
    if input.content.trim().is_empty() {
        return Err(AppError::BadRequest("content is required".into()));
    }
    let message = protocol::GatewayMessage::MessageSend {
        version: protocol::PROTOCOL_VERSION,
        message_id: input
            .message_id
            .unwrap_or_else(|| format!("msg_{}", Uuid::now_v7())),
        conversation_id: input.conversation_id,
        content: input.content,
        attachments: vec![],
    };
    let receiver = state
        .agent
        .send_request(message)
        .await
        .map_err(|error| match error {
            RegistryError::DuplicateMessage => AppError::Conflict(error.to_string()),
            RegistryError::NoConnection | RegistryError::ConnectionClosed => {
                AppError::ServiceUnavailable(error.to_string())
            }
        })?;
    let reply = tokio::time::timeout(DEBUG_REPLY_TIMEOUT, receiver)
        .await
        .map_err(|_| AppError::ServiceUnavailable("timed out waiting for Hermes reply".into()))?
        .map_err(|_| {
            AppError::ServiceUnavailable("plugin connection closed before replying".into())
        })?;
    Ok(Json(reply))
}

/// Deliver a persisted mobile message to the connected Hermes plugin and save
/// the first valid assistant reply back to the same Orialis conversation.
///
/// This runs in the background after the HTTP request has committed the user
/// message, so a temporarily offline Hermes plugin never loses the mobile
/// message or makes the mobile request wait for the agent runtime.
pub(crate) async fn dispatch_message(
    state: Arc<AppState>,
    user_id: String,
    conversation_id: String,
    message_id: String,
    content: String,
    attachments: Vec<protocol::GatewayAttachment>,
) {
    let Some(attempts) = claim_delivery(&state, &message_id).await else {
        return;
    };
    let request = protocol::GatewayMessage::MessageSend {
        version: protocol::PROTOCOL_VERSION,
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        content,
        attachments,
    };
    let active_device_id =
        match crate::conversation_agent_device(&state.pool, &user_id, &conversation_id).await {
            Ok(Some(device_id)) => Some(device_id),
            Ok(None) => match sqlx::query_scalar::<_, Option<String>>(
                "SELECT active_device_id FROM agent_preferences WHERE user_id=?",
            )
            .bind(&user_id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(device_id) => device_id.flatten(),
                Err(error) => {
                    fail_delivery(&state, &message_id, attempts, error.to_string()).await;
                    return;
                }
            },
            Err(error) => {
                fail_delivery(
                    &state,
                    &message_id,
                    attempts,
                    format!("conversation routing unavailable: {error:?}"),
                )
                .await;
                return;
            }
        };
    let Some(mut active_device_id) = active_device_id else {
        fail_delivery(
            &state,
            &message_id,
            attempts,
            "conversation has no explicit Agent destination".into(),
        )
        .await;
        return;
    };
    if let Err(error) = sqlx::query("UPDATE conversations SET agent_device_id=? WHERE user_id=? AND id=? AND deleted_at IS NULL AND agent_device_id IS NULL")
        .bind(&active_device_id).bind(&user_id).bind(&conversation_id).execute(&state.pool).await
    {
        fail_delivery(&state, &message_id, attempts, error.to_string()).await;
        return;
    }
    match crate::conversation_agent_device(&state.pool, &user_id, &conversation_id).await {
        Ok(Some(device)) => active_device_id = device,
        _ => {
            fail_delivery(
                &state,
                &message_id,
                attempts,
                "conversation destination unavailable".into(),
            )
            .await;
            return;
        }
    }
    // A mobile POST can race the final handshake bookkeeping on a freshly
    // connected Agent. Give that connection a short grace window before
    // rescheduling the durable delivery for a much longer retry interval.
    let mut receiver = None;
    let mut last_error = None;
    for attempt in 0..4 {
        match state
            .agent
            .send_request_for_user(&user_id, Some(&active_device_id), request.clone())
            .await
        {
            Ok(value) => {
                receiver = Some(value);
                break;
            }
            Err(error) => {
                last_error = Some(error);
                if attempt < 3 {
                    tokio::time::sleep(Duration::from_millis(50 * (attempt + 1))).await;
                }
            }
        }
    }
    let Some(receiver) = receiver else {
        let error = last_error.unwrap_or(RegistryError::ConnectionClosed);
        tracing::warn!(%error, %message_id, "could not dispatch mobile message to Hermes");
        fail_delivery(&state, &message_id, attempts, error.to_string()).await;
        return;
    };
    let reply = match wait_for_message_reply(
        &state.agent,
        &message_id,
        receiver,
        DEBUG_REPLY_TIMEOUT,
        MAX_MESSAGE_REPLY_TIMEOUT,
    )
    .await
    {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => {
            tracing::warn!(%message_id, "Hermes disconnected before replying to mobile message");
            state.agent.cancel_request(&message_id).await;
            fail_delivery(
                &state,
                &message_id,
                attempts,
                "agent connection closed".into(),
            )
            .await;
            return;
        }
        Err(_) => {
            tracing::warn!(%message_id, "Hermes reply timed out for mobile message");
            state.agent.cancel_request(&message_id).await;
            fail_delivery(
                &state,
                &message_id,
                attempts,
                "agent reply timed out".into(),
            )
            .await;
            return;
        }
    };
    if let Err(error) = persist_message_reply(&state, &user_id, &active_device_id, &reply).await {
        fail_delivery(&state, &message_id, attempts, error.to_string()).await;
    }
}

/// Stream activity extends the idle window, but cannot keep a request forever.
async fn wait_for_message_reply(
    agent: &super::AgentRegistry,
    message_id: &str,
    mut receiver: tokio::sync::oneshot::Receiver<protocol::GatewayMessage>,
    idle: Duration,
    maximum: Duration,
) -> Result<Result<protocol::GatewayMessage, tokio::sync::oneshot::error::RecvError>, ()> {
    let started = tokio::time::Instant::now();
    let mut remaining_idle = idle;
    loop {
        let remaining_total = maximum.saturating_sub(started.elapsed());
        if remaining_total.is_zero() {
            return Err(());
        }
        tokio::select! {
            result = &mut receiver => return Ok(result),
            _ = tokio::time::sleep(remaining_idle.min(remaining_total)) => {
                let age = agent.message_activity_age(message_id).await.unwrap_or(idle);
                if age >= idle || started.elapsed() >= maximum { return Err(()); }
                remaining_idle = idle - age;
            }
        }
    }
}

/// Durable replies are independent of the transient first-reply waiter. Every
/// additional native boundary or MEDIA item must still prove the same anchor,
/// account, immutable conversation destination and idempotent reply identity.
pub(crate) async fn persist_message_reply(
    state: &AppState,
    user_id: &str,
    device_id: &str,
    message: &protocol::GatewayMessage,
) -> Result<(), sqlx::Error> {
    let protocol::GatewayMessage::MessageReply {
        message_id,
        reply_to,
        conversation_id,
        content,
        attachments,
        ..
    } = message
    else {
        return Err(sqlx::Error::Protocol("not a message reply".into()));
    };
    let attachments_json =
        canonical_reply_attachments(state, user_id, conversation_id, attachments).await?;
    // Acquire the WAL writer before reading authorization so concurrent replies
    // wait instead of failing a deferred read-to-write transaction upgrade.
    let mut transaction = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let authorized: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM messages m JOIN conversations c ON c.user_id=m.user_id AND c.id=m.conversation_id JOIN agent_devices d ON d.user_id=c.user_id AND d.device_id=c.agent_device_id WHERE m.id=? AND m.user_id=? AND m.conversation_id=? AND m.role='user' AND c.deleted_at IS NULL AND c.agent_device_id=?)"
    ).bind(reply_to).bind(user_id).bind(conversation_id).bind(device_id).fetch_one(&mut *transaction).await?;
    if !authorized {
        return Err(sqlx::Error::Protocol(
            "reply anchor or destination mismatch".into(),
        ));
    }
    let inserted = sqlx::query(
        "INSERT INTO messages (id,user_id,conversation_id,role,content,attachments_json,reply_to_message_id) VALUES (?,?,?,'assistant',?,?,?) ON CONFLICT(id) DO NOTHING"
    ).bind(message_id).bind(user_id).bind(conversation_id).bind(content).bind(&attachments_json).bind(reply_to)
        .execute(&mut *transaction).await?.rows_affected() == 1;
    let stored = sqlx::query_as::<_, (String,String,String,String,String,Option<String>,String,i64)>(
        "SELECT user_id,conversation_id,role,content,attachments_json,reply_to_message_id,created_at,version FROM messages WHERE id=?"
    ).bind(message_id).fetch_one(&mut *transaction).await?;
    if stored.0 != user_id
        || stored.1 != *conversation_id
        || stored.2 != "assistant"
        || stored.3 != *content
        || stored.4 != attachments_json
        || stored.5.as_deref() != Some(reply_to)
    {
        return Err(sqlx::Error::Protocol(
            "reply id was already used with different data".into(),
        ));
    }
    sqlx::query(
        "DELETE FROM agent_delivery_queue WHERE message_id=? AND user_id=? AND conversation_id=?",
    )
    .bind(reply_to)
    .bind(user_id)
    .bind(conversation_id)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    if inserted {
        state.mobile.notify(user_id, protocol::mobile_message(serde_json::json!({
            "id": message_id, "conversationId": conversation_id, "role": "assistant", "content": content,
            "attachments": serde_json::from_str::<Value>(&attachments_json).unwrap_or(Value::Null),
            "replyToMessageId": reply_to, "createdAt": stored.6, "version": stored.7,
        })));
    }
    Ok(())
}

pub(crate) async fn accept_message_reply(
    state: &AppState,
    user_id: &str,
    device_id: &str,
    message: protocol::GatewayMessage,
) -> Result<protocol::GatewayMessage, sqlx::Error> {
    let id = message.message_id().unwrap_or_default().to_owned();
    let protocol::GatewayMessage::MessageReply {
        reply_to,
        conversation_id,
        ..
    } = &message
    else {
        return Err(sqlx::Error::Protocol("not a message reply".into()));
    };
    let pending = state
        .agent
        .pending_message_matches(reply_to, device_id, conversation_id)
        .await;
    // The development-only debug endpoint deliberately has no persisted user
    // anchor; keep that isolated contract out of production followup handling.
    if state.metadata.environment == "development" && pending {
        let anchor_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM messages WHERE id=?)")
                .bind(reply_to)
                .fetch_one(&state.pool)
                .await?;
        if !anchor_exists {
            state
                .agent
                .resolve_reply_for_device(device_id, message)
                .await;
            return Ok(protocol::ack(id));
        }
    }
    persist_message_reply(state, user_id, device_id, &message).await?;
    if pending {
        state
            .agent
            .resolve_reply_for_device(device_id, message)
            .await;
    }
    Ok(protocol::ack(id))
}

#[cfg(test)]
mod reply_activity_tests {
    use super::*;

    async fn waiting() -> (
        super::super::AgentRegistry,
        tokio::sync::oneshot::Receiver<protocol::GatewayMessage>,
    ) {
        let agent = super::super::AgentRegistry::default();
        let (tx, mut rx) = mpsc::channel(2);
        agent
            .register_connection(
                "connection".into(),
                "owner".into(),
                "device".into(),
                "test".into(),
                tx,
            )
            .await;
        let receiver = agent
            .send_request_for_user(
                "owner",
                Some("device"),
                protocol::GatewayMessage::MessageSend {
                    version: 1,
                    message_id: "anchor".into(),
                    conversation_id: "chat".into(),
                    content: "test".into(),
                    attachments: vec![],
                },
            )
            .await
            .unwrap();
        rx.recv().await.unwrap();
        // The initial request was actually enqueued before testing its waiter.
        (agent, receiver)
    }

    #[tokio::test]
    async fn active_stream_outlives_idle_window_but_not_absolute_deadline() {
        let (agent, receiver) = waiting().await;
        let active = agent.clone();
        let keepalive = tokio::spawn(async move {
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(15)).await;
                active.touch_message_activity("device", "chat").await;
            }
        });
        let start = tokio::time::Instant::now();
        assert!(wait_for_message_reply(
            &agent,
            "anchor",
            receiver,
            Duration::from_millis(80),
            Duration::from_millis(180)
        )
        .await
        .is_err());
        assert!(start.elapsed() >= Duration::from_millis(160));
        assert!(start.elapsed() < Duration::from_secs(1));
        keepalive.abort();
    }

    #[tokio::test]
    async fn unrelated_device_or_conversation_cannot_extend_idle_timeout() {
        let (agent, receiver) = waiting().await;
        let active = agent.clone();
        let unrelated = tokio::spawn(async move {
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                active.touch_message_activity("other-device", "chat").await;
                active.touch_message_activity("device", "other-chat").await;
            }
        });
        let start = tokio::time::Instant::now();
        assert!(wait_for_message_reply(
            &agent,
            "anchor",
            receiver,
            Duration::from_millis(60),
            Duration::from_millis(300)
        )
        .await
        .is_err());
        assert!(start.elapsed() < Duration::from_millis(250));
        unrelated.abort();
    }
}

async fn claim_delivery(state: &AppState, message_id: &str) -> Option<i64> {
    let current = Utc::now();
    let now = current.to_rfc3339();
    let result = sqlx::query(
        "UPDATE agent_delivery_queue
         SET attempts=attempts+1,next_attempt_at=?,updated_at=?
         WHERE message_id=? AND next_attempt_at<=?",
    )
    .bind(
        (current + ChronoDuration::seconds(MAX_MESSAGE_REPLY_TIMEOUT.as_secs() as i64 + 5))
            .to_rfc3339(),
    )
    .bind(&now)
    .bind(message_id)
    .bind(&now)
    .execute(&state.pool)
    .await
    .ok()?;
    if result.rows_affected() != 1 {
        return None;
    }
    sqlx::query_scalar("SELECT attempts FROM agent_delivery_queue WHERE message_id=?")
        .bind(message_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
}

async fn fail_delivery(state: &AppState, message_id: &str, attempts: i64, error: String) {
    let delay = 2_i64.pow(attempts.clamp(0, 8) as u32).min(300);
    if let Err(database_error) = sqlx::query(
        "UPDATE agent_delivery_queue SET next_attempt_at=?,last_error=?,updated_at=?
         WHERE message_id=?",
    )
    .bind((Utc::now() + ChronoDuration::seconds(delay)).to_rfc3339())
    .bind(error)
    .bind(Utc::now().to_rfc3339())
    .bind(message_id)
    .execute(&state.pool)
    .await
    {
        tracing::error!(%database_error, %message_id, "failed to reschedule agent delivery");
    }
}

pub(crate) async fn dispatch_due_messages(state: Arc<AppState>) {
    let rows = match sqlx::query_as::<_, (String, String, String, String, String, Option<String>, Option<String>)>(
        "SELECT q.user_id,q.conversation_id,q.message_id,m.content,m.attachments_json,m.reply_quote,m.reply_role
         FROM agent_delivery_queue q JOIN messages m ON m.id=q.message_id
         WHERE q.next_attempt_at<=? ORDER BY q.created_at,q.message_id LIMIT 8",
    )
    .bind(Utc::now().to_rfc3339())
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "could not read pending agent deliveries");
            return;
        }
    };
    for (
        user_id,
        conversation_id,
        message_id,
        content,
        attachments_json,
        reply_quote,
        reply_role,
    ) in rows
    {
        let content =
            crate::quoted_agent_content(&content, reply_quote.as_deref(), reply_role.as_deref());
        let attachments = serde_json::from_str::<Vec<crate::Attachment>>(&attachments_json)
            .unwrap_or_default()
            .into_iter()
            .map(|attachment| protocol::GatewayAttachment {
                id: attachment.id,
                name: attachment.name,
                mime_type: attachment.mime_type,
                size: attachment.size,
                download_url: attachment.download_url,
            })
            .collect();
        dispatch_message(
            state.clone(),
            user_id,
            conversation_id,
            message_id,
            content,
            attachments,
        )
        .await;
    }
}

async fn canonical_reply_attachments(
    state: &AppState,
    user_id: &str,
    conversation_id: &str,
    attachments: &[protocol::GatewayAttachment],
) -> Result<String, sqlx::Error> {
    let mut canonical = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let row = sqlx::query_as::<_, (String, String, i64, String)>(
            "SELECT original_name,mime_type,size_bytes,conversation_id
             FROM attachments WHERE id=? AND user_id=?",
        )
        .bind(&attachment.id)
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| sqlx::Error::RowNotFound)?;
        if row.3 != conversation_id {
            return Err(sqlx::Error::RowNotFound);
        }
        canonical.push(serde_json::json!({
            "id": attachment.id,
            "name": row.0,
            "mimeType": row.1,
            "size": row.2,
            "downloadUrl": format!("{}/api/v1/attachments/{}/download", state.public_url.trim_end_matches('/'), attachment.id),
        }));
    }
    serde_json::to_string(&canonical).map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

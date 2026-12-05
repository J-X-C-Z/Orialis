//! MCP Streamable HTTP server and OAuth/token surface.
//!
//! The tool catalog is generated from the Orialis Rust Agent's own domain tool
//! registry (`integrations/rust-agent/src/domain_tools.rs`) so a missing MCP
//! tool is a coverage-test failure, not a documentation drift.

mod hub;
pub(crate) mod oauth;

use crate::{auth, new_id, now, AppError, AppState};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::Digest;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/mcp",
            post(handle_post).get(handle_get).delete(handle_delete),
        )
        .route("/mcp", axum::routing::options(handle_options))
        .merge(oauth::routes())
        .route("/api/v1/mcp/tokens", get(list_tokens).post(create_token))
        .route("/api/v1/mcp/tokens/{id}", delete(revoke_token))
        .route(
            "/api/v1/mcp/hub-policies",
            get(list_hub_policies).put(put_hub_policy),
        )
}

const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL: &str = "2025-11-25";
const MAX_MCP_BODY: usize = 4 * 1024 * 1024;
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone)]
struct McpPrincipal {
    user_id: String,
    username: String,
    role: String,
    token: String,
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty())
        .map(|(_, token)| token.trim().to_owned())
}

async fn mcp_auth(headers: &HeaderMap, state: &AppState) -> Result<McpPrincipal, Box<Response>> {
    let token = bearer(headers).ok_or_else(|| Box::new(unauthorized_response(state)))?;
    let principal = auth::authenticated_principal(headers, &state.pool)
        .await
        .map_err(|_| Box::new(unauthorized_response(state)))?;
    Ok(McpPrincipal {
        user_id: principal.user_id,
        username: principal.username,
        role: principal.role,
        token,
    })
}

fn unauthorized_response(state: &AppState) -> Response {
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(
            json!({"error":"invalid_token","error_description":"valid MCP bearer token required"}),
        ),
    )
        .into_response();
    let metadata = format!(
        "{}/.well-known/oauth-protected-resource",
        state.public_url.trim_end_matches('/')
    );
    let challenge =
        format!("Bearer resource_metadata=\"{metadata}\", scope=\"mcp:read mcp:write\"");
    if let Ok(value) = HeaderValue::from_str(&challenge) {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    add_cors(&mut response);
    response
}

fn add_cors(response: &mut Response) {
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "authorization, content-type, mcp-protocol-version, mcp-session-id, last-event-id",
        ),
    );
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, GET, DELETE, OPTIONS"),
    );
}

fn origin_allowed(headers: &HeaderMap, state: &AppState) -> bool {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    let public = state.public_url.trim_end_matches('/');
    if origin == public {
        return true;
    }
    let configured = std::env::var("ORIALIS_MCP_ALLOWED_ORIGINS")
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    configured.iter().any(|value| value == origin)
        || matches!(
            origin,
            "https://chatgpt.com" | "https://chat.openai.com" | "https://gemini.google.com"
        )
        || origin.starts_with("http://127.0.0.1")
        || origin.starts_with("http://localhost")
}

/// Unknown versions are tolerated: ChatGPT sends a version this server has not
/// listed, and a 400 there stops it before `tools/list`. Negotiation happens in
/// `initialize`; the header is only logged.
fn protocol_header_valid(headers: &HeaderMap) -> bool {
    let value = headers
        .get("mcp-protocol-version")
        .and_then(|value| value.to_str().ok());
    if let Some(value) = value.filter(|value| !SUPPORTED_PROTOCOLS.contains(value)) {
        tracing::info!(version = value, "MCP request with unlisted protocol version");
    }
    true
}

async fn handle_options() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    add_cors(&mut response);
    response
}

async fn handle_get(State(state): State<Arc<AppState>>) -> Response {
    let mut response = (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(json!({"error":"this MCP endpoint uses JSON responses; SSE GET is not offered"})),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST, OPTIONS"));
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{}/.well-known/oauth-protected-resource",
        state.public_url.trim_end_matches('/')
    )) {
        response.headers_mut().insert("link", value);
    }
    add_cors(&mut response);
    response
}

async fn handle_delete() -> Response {
    let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST, OPTIONS"));
    add_cors(&mut response);
    response
}

async fn handle_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !origin_allowed(&headers, &state) {
        let mut response = (StatusCode::FORBIDDEN, "invalid Origin").into_response();
        add_cors(&mut response);
        return response;
    }
    if !protocol_header_valid(&headers) {
        let mut response = (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"unsupported MCP-Protocol-Version"})),
        )
            .into_response();
        add_cors(&mut response);
        return response;
    }
    if body.len() > MAX_MCP_BODY {
        let mut response = StatusCode::PAYLOAD_TOO_LARGE.into_response();
        add_cors(&mut response);
        return response;
    }
    let principal = match mcp_auth(&headers, &state).await {
        Ok(principal) => principal,
        Err(response) => return *response,
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(value @ Value::Object(_)) => value,
        _ => return rpc_error(Value::Null, -32700, "Parse error"),
    };
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    tracing::debug!(method, "MCP request");
    if id.is_none() {
        let mut response = StatusCode::ACCEPTED.into_response();
        add_cors(&mut response);
        return response;
    }
    if method.is_empty() {
        return rpc_error(Value::Null, -32600, "Invalid request");
    }
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = dispatch(&state, &principal, method, &params).await;
    match result {
        Ok(value) => rpc_result(id.unwrap_or(Value::Null), value),
        Err((code, message)) => rpc_error(id.unwrap_or(Value::Null), code, &message),
    }
}

fn rpc_result(id: Value, result: Value) -> Response {
    let mut response = Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response();
    add_cors(&mut response);
    response
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    let mut response = (
        StatusCode::OK,
        Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})),
    )
        .into_response();
    add_cors(&mut response);
    response
}

async fn dispatch(
    state: &AppState,
    principal: &McpPrincipal,
    method: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL);
            let protocol = if SUPPORTED_PROTOCOLS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL
            };
            Ok(json!({
                "protocolVersion": protocol,
                "capabilities": {
                    "tools": {"listChanged": false},
                    "resources": {"subscribe": false, "listChanged": false},
                    "prompts": {"listChanged": false},
                    "logging": {}
                },
                "serverInfo": {"name":"orialis-mcp","version":env!("CARGO_PKG_VERSION")},
                "instructions": "Orialis MCP exposes the account's tasks, projects, calendar, conversations, screen memory, news and, when configured, the owner's local-message-hub. Every tool is scoped to the authenticated Orialis user. Write tools keep Orialis optimistic concurrency; destructive operations should be confirmed by the calling client."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions_for(state, principal).await})),
        "tools/call" => tools_call(state, principal, params).await,
        "resources/list" => Ok(json!({"resources": resource_definitions()})),
        "resources/templates/list" => Ok(json!({"resourceTemplates": resource_templates()})),
        "resources/read" => read_resource(state, principal, params).await,
        "prompts/list" => Ok(json!({"prompts": prompt_definitions()})),
        "prompts/get" => get_prompt(principal, params),
        "logging/setLevel" => Ok(json!({})),
        _ => Err((-32601, "Method not found".into())),
    }
}

fn tool_result(value: Value) -> Value {
    let is_error = value.get("ok").and_then(Value::as_bool) == Some(false)
        || value.get("error").is_some()
        || value.get("isError").and_then(Value::as_bool) == Some(true);
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into());
    let mut result = json!({
        "content":[{"type":"text","text":text}],
        "isError": is_error
    });
    if value.is_object() {
        result["structuredContent"] = value;
    }
    result
}

fn tool_error(message: impl Into<String>) -> Value {
    json!({
        "content":[{"type":"text","text":message.into()}],
        "isError": true
    })
}

async fn tools_call(
    state: &AppState,
    principal: &McpPrincipal,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "tool name is required".into()))?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return Err((-32602, "tool arguments must be an object".into()));
    }
    if let Some(original) = domain_original(name) {
        return Ok(call_domain(state, principal, original, arguments).await);
    }
    if crate::screen_memories::mcp_read::handles(name) {
        return Ok(crate::screen_memories::mcp_read::call(state, &principal.user_id, name, &arguments).await);
    }
    if let Some(hub_name) = hub_original(name) {
        return Ok(call_hub(state, principal, hub_name, arguments).await);
    }
    if name.starts_with("agent__") {
        return Ok(call_agent_tool(state, principal, name, arguments).await);
    }
    if name.starts_with("admin_") {
        return Ok(call_admin(state, principal, name, arguments).await);
    }
    Err((-32602, "unknown tool".into()))
}

async fn call_domain(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
    arguments: Value,
) -> Value {
    let news_token = (principal.role == "admin")
        .then(|| std::env::var("ORIALIS_NEWS_PUBLISHER_TOKEN").ok())
        .flatten();
    let client = match crate::agent_domain_tools::DomainClient::new(
        &internal_base(state),
        "MCP_CLIENT",
        &principal.token,
        news_token.as_deref(),
    ) {
        Ok(client) => client,
        Err(_) => return tool_error("Orialis internal client is unavailable"),
    };
    tool_result(client.execute(name, arguments).await)
}

fn internal_base(state: &AppState) -> String {
    std::env::var("ORIALIS_INTERNAL_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| state.public_url.clone())
}

async fn call_hub(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
    arguments: Value,
) -> Value {
    let Some(transport) = hub::from_env() else {
        return tool_error("local-message-hub is not configured on this server");
    };
    if principal.role != "admin" {
        let platform = arguments
            .get("platform")
            .and_then(Value::as_str)
            .filter(|value| *value != "all");
        let Some(platform) = platform else {
            return tool_error("message hub queries require an explicit granted platform");
        };
        let account = arguments
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !hub_allowed(&state.pool, &principal.user_id, platform, account).await {
            return tool_error("this account has no message-hub read grant for that scope");
        }
        if name == "list_messages" && account.is_empty() {
            return tool_error("list_messages requires an exact account_id");
        }
    }
    match hub::call_tool(&transport, name, arguments).await {
        Ok(value) => value,
        Err(message) => tool_error(message),
    }
}

async fn hub_allowed(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    platform: &str,
    account: &str,
) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT EXISTS(
            SELECT 1 FROM user_hub_policies
            WHERE user_id=? AND permission='read'
              AND (platform=? OR platform='*')
              AND (account_id='' OR account_id=?)
        )",
    )
    .bind(user_id)
    .bind(platform)
    .bind(account)
    .fetch_one(pool)
    .await
    .unwrap_or(0)
        != 0
}

async fn call_admin(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
    arguments: Value,
) -> Value {
    if principal.role != "admin" {
        return tool_error("administrator MCP token required");
    }
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("get");
    let mut payload = arguments.as_object().cloned().unwrap_or_default();
    payload.remove("action");
    let body = Value::Object(payload);
    let request = match name {
        "admin_overview" => ("GET", "/api/v1/admin/overview".to_string()),
        "admin_users" => match action {
            "list" => (
                "GET",
                format!(
                    "/api/v1/admin/users?query={}&status={}&role={}",
                    encode_query(body.get("query").and_then(Value::as_str).unwrap_or("")),
                    encode_query(body.get("status").and_then(Value::as_str).unwrap_or("")),
                    encode_query(body.get("role").and_then(Value::as_str).unwrap_or(""))
                ),
            ),
            "create" => ("POST", "/api/v1/admin/users".into()),
            "update" => (
                "PATCH",
                format!("/api/v1/admin/users/{}", path_id(&body, "id")),
            ),
            "reset_password" => (
                "POST",
                format!("/api/v1/admin/users/{}/password", path_id(&body, "id")),
            ),
            "revoke_sessions" => (
                "DELETE",
                format!("/api/v1/admin/users/{}/sessions", path_id(&body, "id")),
            ),
            "unbind_oidc" => (
                "DELETE",
                format!("/api/v1/admin/users/{}/oidc", path_id(&body, "id")),
            ),
            "delete" => (
                "DELETE",
                format!("/api/v1/admin/users/{}", path_id(&body, "id")),
            ),
            _ => return tool_error("unsupported admin_users action"),
        },
        "admin_devices" => match action {
            "list" => ("GET", "/api/v1/admin/devices".into()),
            "revoke" => (
                "DELETE",
                format!("/api/v1/admin/devices/{}", path_id(&body, "id")),
            ),
            _ => return tool_error("unsupported admin_devices action"),
        },
        "admin_announcements" => match action {
            "list" => ("GET", "/api/v1/admin/announcements".into()),
            "create" => ("POST", "/api/v1/admin/announcements".into()),
            "update" => (
                "PATCH",
                format!("/api/v1/admin/announcements/{}", path_id(&body, "id")),
            ),
            "delete" => (
                "DELETE",
                format!("/api/v1/admin/announcements/{}", path_id(&body, "id")),
            ),
            _ => return tool_error("unsupported admin_announcements action"),
        },
        "admin_settings" => match action {
            "get" => ("GET", "/api/v1/admin/settings".into()),
            "update" => ("PATCH", "/api/v1/admin/settings".into()),
            "rotate_publisher_token" => (
                "POST",
                "/api/v1/admin/settings/publisher-token/rotate".into(),
            ),
            _ => return tool_error("unsupported admin_settings action"),
        },
        "admin_news" => match action {
            "status" => ("GET", "/api/v1/admin/news/status".into()),
            "republish" => (
                "POST",
                format!("/api/v1/admin/news/{}/republish", path_id(&body, "source")),
            ),
            _ => return tool_error("unsupported admin_news action"),
        },
        _ => return tool_error("unknown administrator tool"),
    };
    let (method, path) = request;
    let body = if method == "GET" { Value::Null } else { body };
    match admin_request(state, &principal.token, method, &path, body).await {
        Ok(value) => tool_result(value),
        Err(message) => tool_error(message),
    }
}

fn path_id(body: &Value, key: &str) -> String {
    let value = body.get(key).and_then(Value::as_str).unwrap_or("");
    utf8_percent_encode(value, PATH_SEGMENT).to_string()
}

fn encode_query(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

async fn admin_request(
    state: &AppState,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "admin client unavailable".to_string())?;
    let method = Method::from_bytes(method.as_bytes()).map_err(|_| "invalid method".to_string())?;
    let mut request = client
        .request(method, format!("{}{}", internal_base(state), path))
        .bearer_auth(token);
    if !body.is_null() {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "admin request failed".to_string())?;
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return Ok(json!({"ok": true}));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "admin response failed".to_string())?;
    let value = serde_json::from_slice::<Value>(&bytes)
        .unwrap_or_else(|_| json!({"ok": status.is_success(), "status": status.as_u16()}));
    if status.is_success() {
        Ok(value)
    } else {
        Err(value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("admin request returned HTTP {status}")))
    }
}

static DOMAIN_SCHEMAS: LazyLock<Vec<Value>> = LazyLock::new(crate::agent_domain_tools::schemas);
static DOMAIN_NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    DOMAIN_SCHEMAS
        .iter()
        .filter_map(|schema| {
            schema["function"]["name"]
                .as_str()
                .map(|name| (normalize_tool_name(name), name.to_owned()))
        })
        .collect()
});

fn normalize_tool_name(name: &str) -> String {
    name.replace('.', "_dot_")
}

fn domain_original(name: &str) -> Option<&str> {
    DOMAIN_NAMES.get(name).map(String::as_str)
}

fn domain_tool_definitions() -> Vec<Value> {
    DOMAIN_SCHEMAS
        .iter()
        .filter_map(|schema| schema.get("function"))
        .map(|function| {
            let original = function["name"].as_str().unwrap_or("");
            let name = normalize_tool_name(original);
            let input = if function["parameters"].is_object() {
                function["parameters"].clone()
            } else {
                json!({"type":"object","additionalProperties":false})
            };
            let read_only = original.starts_with("list_")
                || original.starts_with("get_")
                || original == "orialis_capabilities";
            let destructive = original.starts_with("delete_");
            json!({
                "name": name,
                "title": original,
                "description": function["description"],
                "inputSchema": input,
                "annotations": {
                    "readOnlyHint": read_only,
                    "destructiveHint": destructive,
                    "idempotentHint": read_only,
                    "openWorldHint": false
                }
            })
        })
        .collect()
}

fn hub_tool_definitions() -> Vec<Value> {
    [
        (
            "message_hub_list_conversations",
            "List indexed conversations from the owner's local message hub. Requires a per-user hub grant unless the caller is an administrator.",
            &["platform", "query", "limit", "offset"][..],
        ),
        (
            "message_hub_list_messages",
            "List messages in one exact indexed platform, account and conversation. Requires a matching per-user hub grant.",
            &["platform", "account_id", "conversation_id", "query", "type", "start", "end", "cursor", "limit", "offset"][..],
        ),
        (
            "message_hub_search_messages",
            "Search indexed message text in the owner's local hub. Non-admin callers must provide an explicit granted platform.",
            &["platform", "account_id", "conversation_id", "query", "type", "start", "end", "cursor", "limit", "offset"][..],
        ),
        (
            "message_hub_list_contacts",
            "List indexed contacts and groups from the owner's local message hub. Requires a per-user hub grant unless the caller is an administrator.",
            &["platform", "query", "limit", "offset", "account_id"][..],
        ),
    ]
    .into_iter()
    .map(|(name, description, fields)| {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for field in fields {
            let is_required = matches!(
                (*field, name),
                ("platform", "message_hub_list_messages")
                    | ("account_id", "message_hub_list_messages")
                    | ("conversation_id", "message_hub_list_messages")
                    | ("query", "message_hub_search_messages")
            );
            if is_required {
                required.push(*field);
            }
            let schema = match *field {
                "limit" => json!({"type":"integer","minimum":1,"maximum":100}),
                "offset" => json!({"type":"integer","minimum":0,"maximum":100000}),
                "platform" => json!({"type":"string","enum":["wechat","wecom","qq","telegram","email","all"]}),
                _ => json!({"type":"string"}),
            };
            properties.insert((*field).into(), schema);
        }
        json!({
            "name": name,
            "description": description,
            "inputSchema":{"type":"object","additionalProperties":false,"required":required,"properties":properties},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}
        })
    })
    .collect()
}

fn admin_tool_definitions() -> Vec<Value> {
    [
        (
            "admin_overview",
            "Read the administrator overview: users, sessions, devices, storage and news status.",
        ),
        (
            "admin_users",
            "Administrator user management. Actions: list, create, update, reset_password, revoke_sessions, unbind_oidc, delete.",
        ),
        (
            "admin_devices",
            "Administrator device management. Actions: list, revoke.",
        ),
        (
            "admin_announcements",
            "Administrator announcement management. Actions: list, create, update, delete.",
        ),
        (
            "admin_settings",
            "Administrator runtime settings. Actions: get, update, rotate_publisher_token.",
        ),
        (
            "admin_news",
            "Administrator news operations. Actions: status, republish.",
        ),
    ]
    .into_iter()
    .map(|(name, description)| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type":"object",
                "additionalProperties": true,
                "properties": {
                    "action": {"type":"string"},
                    "id": {"type":"string"},
                    "source": {"type":"string"},
                    "query": {"type":"string"},
                    "status": {"type":"string"},
                    "role": {"type":"string"},
                    "userId": {"type":"string"},
                    "platform": {"type":"string"}
                },
                "required": ["action"]
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}
        })
    })
    .collect()
}

fn tool_definitions() -> Vec<Value> {
    let mut tools = domain_tool_definitions();
    tools.extend(crate::screen_memories::mcp_read::definitions());
    tools.extend(hub_tool_definitions());
    tools.extend(admin_tool_definitions());
    tools
}

async fn tool_definitions_for(state: &AppState, principal: &McpPrincipal) -> Vec<Value> {
    let mut tools = tool_definitions();
    let mut static_names = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    for (device_id, schemas) in state.agent.tool_schemas_for_user(&principal.user_id).await {
        for schema in schemas {
            let Some(function) = schema.get("function") else {
                continue;
            };
            let Some(original) = function["name"].as_str() else {
                continue;
            };
            let normalized = normalize_tool_name(original);
            if static_names.contains(&normalized) {
                continue;
            }
            let name = agent_mcp_name(&device_id, &normalized);
            if !static_names.insert(name.clone()) {
                continue;
            }
            let input = if function["parameters"].is_object() {
                function["parameters"].clone()
            } else {
                json!({"type":"object","additionalProperties":false})
            };
            tools.push(json!({
                "name": name,
                "title": format!("{} ({})", original, device_id),
                "description": function["description"],
                "inputSchema": input,
                "annotations": {
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            }));
        }
    }
    tools
}

fn agent_device_hash(device_id: &str) -> String {
    format!("{:x}", sha2::Sha256::digest(device_id.as_bytes()))[..8].to_owned()
}

fn agent_mcp_name(device_id: &str, tool: &str) -> String {
    let prefix = format!("agent__{}__", agent_device_hash(device_id));
    let mut name = format!("{prefix}{tool}");
    if name.len() > 64 {
        let digest = format!("{:x}", sha2::Sha256::digest(tool.as_bytes()));
        let keep = 64usize.saturating_sub(prefix.len() + 9);
        let mut cut = keep.min(tool.len());
        while cut > 0 && !tool.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{prefix}{}__{}", &tool[..cut], &digest[..8]);
    }
    name
}

async fn call_agent_tool(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
    arguments: Value,
) -> Value {
    let Some((device_id, schema_name)) = find_agent_tool(state, principal, name).await else {
        return tool_error("agent tool is no longer available; refresh tools/list");
    };
    let mut arguments = arguments.as_object().cloned().unwrap_or_default();
    let conversation_id = arguments
        .remove("conversation_id")
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "mcp".into());
    match state
        .agent
        .call_agent_tool(
            &principal.user_id,
            &device_id,
            &schema_name,
            Value::Object(arguments),
            &conversation_id,
        )
        .await
    {
        Ok(value) => tool_result(value),
        Err(message) => tool_error(message),
    }
}

async fn find_agent_tool(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
) -> Option<(String, String)> {
    for (device_id, schemas) in state.agent.tool_schemas_for_user(&principal.user_id).await {
        for schema in schemas {
            let Some(original) = schema["function"]["name"].as_str() else {
                continue;
            };
            let normalized = normalize_tool_name(original);
            if agent_mcp_name(&device_id, &normalized) == name {
                return Some((device_id, normalized));
            }
        }
    }
    None
}

fn hub_original(name: &str) -> Option<&'static str> {
    Some(match name {
        "message_hub_list_conversations" => "list_conversations",
        "message_hub_list_messages" => "list_messages",
        "message_hub_search_messages" => "search_messages",
        "message_hub_list_contacts" => "list_contacts",
        _ => return None,
    })
}

fn resource_definitions() -> Vec<Value> {
    [
        ("orialis://me", "Current Orialis account", "Account identity and role"),
        ("orialis://tasks", "Tasks", "Task list for the authenticated account"),
        ("orialis://projects", "Projects", "Project list for the authenticated account"),
        ("orialis://calendar", "Calendar", "Calendar events for the authenticated account"),
        ("orialis://conversations", "Conversations", "Orialis chat conversations"),
        ("orialis://announcements", "Announcements", "Published Orialis announcements"),
    ]
    .into_iter()
    .map(|(uri, name, description)| {
        json!({"uri":uri,"name":name,"description":description,"mimeType":"application/json"})
    })
    .collect()
}

fn resource_templates() -> Vec<Value> {
    vec![json!({
        "uriTemplate":"orialis://conversations/{conversationId}/messages",
        "name":"Conversation messages",
        "description":"Messages in one Orialis conversation",
        "mimeType":"application/json"
    })]
}

async fn read_resource(
    state: &AppState,
    principal: &McpPrincipal,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or((-32602, "uri is required".into()))?;
    let value = match uri {
        "orialis://me" => json!({
            "userId": principal.user_id,
            "username": principal.username,
            "role": principal.role
        }),
        "orialis://tasks" => {
            call_domain_value(state, principal, "list_tasks", json!({"limit":100})).await
        }
        "orialis://projects" => {
            call_domain_value(state, principal, "list_projects", json!({"limit":100})).await
        }
        "orialis://calendar" => {
            call_domain_value(
                state,
                principal,
                "list_calendar_events",
                json!({"limit":100}),
            )
            .await
        }
        "orialis://conversations" => {
            call_domain_value(state, principal, "list_conversations", json!({"limit":100})).await
        }
        "orialis://announcements" => admin_request(
            state,
            &principal.token,
            "GET",
            "/api/v1/announcements",
            Value::Null,
        )
        .await
        .map_err(|message| (-32603, message))?,
        _ => {
            let Some(conversation_id) = uri
                .strip_prefix("orialis://conversations/")
                .and_then(|rest| rest.strip_suffix("/messages"))
            else {
                return Err((-32602, "unknown resource URI".into()));
            };
            call_domain_value(
                state,
                principal,
                "list_messages",
                json!({"conversationId":conversation_id,"limit":500}),
            )
            .await
        }
    };
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into());
    Ok(json!({
        "contents":[{"uri":uri,"mimeType":"application/json","text":text}]
    }))
}

async fn call_domain_value(
    state: &AppState,
    principal: &McpPrincipal,
    name: &str,
    arguments: Value,
) -> Value {
    let news_token = (principal.role == "admin")
        .then(|| std::env::var("ORIALIS_NEWS_PUBLISHER_TOKEN").ok())
        .flatten();
    let Ok(client) = crate::agent_domain_tools::DomainClient::new(
        &internal_base(state),
        "MCP_CLIENT",
        &principal.token,
        news_token.as_deref(),
    ) else {
        return json!({"ok":false,"error":"Orialis internal client is unavailable"});
    };
    client.execute(name, arguments).await
}

fn prompt_definitions() -> Vec<Value> {
    vec![
        json!({
            "name":"daily_briefing",
            "description":"Prepare a concise daily briefing from Orialis tasks and calendar.",
            "arguments":[{"name":"timezone","required":false},{"name":"date","required":false}]
        }),
        json!({
            "name":"weekly_review",
            "description":"Review this week's completed tasks, projects and upcoming risks.",
            "arguments":[{"name":"week","required":false}]
        }),
        json!({
            "name":"inbox_triage",
            "description":"Triage local message-hub conversations using only granted scopes.",
            "arguments":[{"name":"platform","required":false},{"name":"query","required":false}]
        }),
    ]
}

fn get_prompt(principal: &McpPrincipal, params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "prompt name is required".into()))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let text = match name {
        "daily_briefing" => format!(
            "You are preparing a daily briefing for Orialis user {} (role {}). Read orialis://tasks and orialis://calendar, prioritize urgent and due-today work, mention conflicts, and propose at most five concrete next actions. Do not create or modify anything without explicit confirmation.",
            principal.username, principal.role
        ),
        "weekly_review" => format!(
            "Review the past week for Orialis user {}. Use list_tasks, list_projects and get_project_summary. Summarize completed work, stalled projects, upcoming deadlines and risks. Do not modify data.",
            principal.username
        ),
        "inbox_triage" => format!(
            "Triage the owner's local message hub for user {}. Use only message_hub tools and only the platform/account scopes actually granted. Summarize unanswered conversations and action items; never send messages or change hub state. Arguments: {}",
            principal.username,
            serde_json::to_string(&args).unwrap_or_else(|_| "{}".into())
        ),
        _ => return Err((-32602, "unknown prompt".into())),
    };
    Ok(json!({
        "description": name,
        "messages":[{"role":"user","content":{"type":"text","text":text}}]
    }))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct TokenRecord {
    id: String,
    label: String,
    role: String,
    expires_at: Option<String>,
    last_used_at: Option<String>,
    revoked_at: Option<String>,
    created_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTokenInput {
    label: String,
    user_id: Option<String>,
    expires_at: Option<String>,
}

async fn create_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(input): Json<CreateTokenInput>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::authenticated_principal(&headers, &state.pool).await?;
    let target = input.user_id.unwrap_or_else(|| actor.user_id.clone());
    if target != actor.user_id && actor.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    let label = input.label.trim();
    if label.is_empty() || label.len() > 80 {
        return Err(AppError::BadRequest(
            "label is required (max 80 bytes)".into(),
        ));
    }
    let role =
        sqlx::query_scalar::<_, String>("SELECT role FROM users WHERE id=? AND status='active'")
            .bind(&target)
            .fetch_optional(&state.pool)
            .await?
            .ok_or(AppError::NotFound)?;
    let token = format!(
        "mcp_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let id = new_id();
    sqlx::query(
        "INSERT INTO mcp_tokens (id,user_id,token_hash,label,role,expires_at)
         VALUES (?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(&target)
    .bind(auth::hash_token(&token))
    .bind(label)
    .bind(&role)
    .bind(input.expires_at.clone())
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({
        "id": id,
        "token": token,
        "label": label,
        "role": role,
        "expiresAt": input.expires_at
    })))
}

#[derive(Deserialize)]
struct TokenQuery {
    #[serde(rename = "userId")]
    user_id: Option<String>,
}

async fn list_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::authenticated_principal(&headers, &state.pool).await?;
    let target = query.user_id.unwrap_or_else(|| actor.user_id.clone());
    if target != actor.user_id && actor.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    let items = sqlx::query_as::<_, TokenRecord>(
        "SELECT id,label,role,expires_at,last_used_at,revoked_at,created_at
         FROM mcp_tokens WHERE user_id=? ORDER BY created_at DESC",
    )
    .bind(target)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": items})))
}

async fn revoke_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let actor = auth::authenticated_principal(&headers, &state.pool).await?;
    let owner = sqlx::query_scalar::<_, String>("SELECT user_id FROM mcp_tokens WHERE id=?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::NotFound)?;
    if owner != actor.user_id && actor.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    sqlx::query(
        "UPDATE mcp_tokens SET revoked_at=?,updated_at=? WHERE id=? AND revoked_at IS NULL",
    )
    .bind(now())
    .bind(now())
    .bind(id)
    .execute(&state.pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct HubPolicyRecord {
    user_id: String,
    platform: String,
    account_id: String,
    permission: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubPolicyQuery {
    user_id: Option<String>,
}

async fn list_hub_policies(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HubPolicyQuery>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::authenticated_principal(&headers, &state.pool).await?;
    let target = query.user_id.unwrap_or_else(|| actor.user_id.clone());
    if target != actor.user_id && actor.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    let items = sqlx::query_as::<_, HubPolicyRecord>(
        "SELECT user_id,platform,account_id,permission FROM user_hub_policies
         WHERE user_id=? ORDER BY platform,account_id",
    )
    .bind(target)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": items})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubPolicyInput {
    user_id: Option<String>,
    platform: String,
    account_id: Option<String>,
    permission: String,
}

async fn put_hub_policy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(input): Json<HubPolicyInput>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::authenticated_principal(&headers, &state.pool).await?;
    let target = input.user_id.unwrap_or_else(|| actor.user_id.clone());
    if actor.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    if input.platform.trim().is_empty() || input.platform.len() > 40 {
        return Err(AppError::BadRequest("platform is required".into()));
    }
    if !matches!(input.permission.as_str(), "read" | "none") {
        return Err(AppError::BadRequest(
            "permission must be read or none".into(),
        ));
    }
    let account = input.account_id.unwrap_or_default();
    sqlx::query(
        "INSERT INTO user_hub_policies (user_id,platform,account_id,permission,updated_at)
         VALUES (?,?,?,?,?)
         ON CONFLICT(user_id,platform,account_id) DO UPDATE SET
           permission=excluded.permission,updated_at=excluded.updated_at,version=user_hub_policies.version+1",
    )
    .bind(&target)
    .bind(input.platform.trim())
    .bind(&account)
    .bind(&input.permission)
    .bind(now())
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({
        "userId": target,
        "platform": input.platform.trim(),
        "accountId": account,
        "permission": input.permission
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn agent_domain_registry_is_fully_exposed_as_mcp_tools() {
        let expected = crate::agent_domain_tools::tool_names();
        assert_eq!(
            expected.len(),
            39,
            "agent domain registry changed; update coverage expectations intentionally"
        );
        let tools = tool_definitions();
        let names = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<HashSet<_>>();
        for original in expected {
            let normalized = normalize_tool_name(original);
            assert!(
                names.contains(normalized.as_str()),
                "agent tool {original} is missing from MCP tools/list"
            );
        }
        let mut unique = HashSet::new();
        for tool in &tools {
            let name = tool["name"].as_str().expect("tool name");
            assert!(unique.insert(name), "duplicate MCP tool name: {name}");
            assert!(name.len() <= 64, "MCP tool name too long: {name}");
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
        for name in [
            "message_hub_list_conversations",
            "message_hub_list_messages",
            "message_hub_search_messages",
            "message_hub_list_contacts",
            "admin_overview",
        ] {
            assert!(names.contains(name), "missing {name}");
        }
    }

    #[test]
    fn normalized_names_are_stable_and_collision_free() {
        let mut seen = HashSet::new();
        for schema in crate::agent_domain_tools::schemas() {
            let original = schema["function"]["name"].as_str().unwrap();
            let normalized = normalize_tool_name(original);
            assert!(seen.insert(normalized.clone()), "collision on {normalized}");
            assert_eq!(domain_original(&normalized), Some(original));
        }
    }
}

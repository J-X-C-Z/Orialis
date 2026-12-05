//! Minimal OAuth 2.1 authorization server for remote MCP clients.
//!
//! ChatGPT connectors and Gemini CLI can discover this metadata, register a
//! public client, complete PKCE authorization through the Orialis account
//! session (or an existing MCP token) and receive a short-lived MCP bearer.

use super::*;
use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(crate) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server_metadata),
        )
        .route("/api/v1/mcp/oauth/register", post(register_client))
        .route(
            "/api/v1/mcp/oauth/authorize",
            get(authorize_get).post(authorize_post),
        )
        .route("/api/v1/mcp/oauth/token", post(token_endpoint))
}

use axum::routing::{get, post};

fn issuer(state: &AppState) -> String {
    state.public_url.trim_end_matches('/').to_owned()
}

async fn protected_resource_metadata(State(state): State<Arc<AppState>>) -> Json<Value> {
    let base = issuer(&state);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": ["mcp:read", "mcp:write"],
        "bearer_methods_supported": ["header"],
        "resource_documentation": format!("{base}/docs/mcp/README.md")
    }))
}

async fn authorization_server_metadata(State(state): State<Arc<AppState>>) -> Json<Value> {
    let base = issuer(&state);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/api/v1/mcp/oauth/authorize"),
        "token_endpoint": format!("{base}/api/v1/mcp/oauth/token"),
        "registration_endpoint": format!("{base}/api/v1/mcp/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["mcp:read", "mcp:write"],
        "authorization_response_iss_parameter_supported": true
    }))
}

#[derive(Deserialize)]
struct ClientRegistration {
    #[serde(default)]
    client_name: String,
    redirect_uris: Vec<String>,
}

async fn register_client(
    State(state): State<Arc<AppState>>,
    Json(input): Json<ClientRegistration>,
) -> Response {
    if input.redirect_uris.is_empty() || input.redirect_uris.len() > 20 {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect_uris is required",
        );
    }
    for uri in &input.redirect_uris {
        if !valid_redirect_uri(uri) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect URIs must be HTTPS or localhost",
            );
        }
    }
    let client_id = new_id();
    let uris = match serde_json::to_string(&input.redirect_uris) {
        Ok(value) => value,
        Err(_) => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "redirect URIs invalid",
            )
        }
    };
    if sqlx::query(
        "INSERT INTO mcp_oauth_clients (client_id,client_name,redirect_uris_json) VALUES (?,?,?)",
    )
    .bind(&client_id)
    .bind(input.client_name.trim())
    .bind(uris)
    .execute(&state.pool)
    .await
    .is_err()
    {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "client registration failed",
        );
    }
    Json(json!({
        "client_id": client_id,
        "client_id_issued_at": Utc::now().timestamp(),
        "client_name": input.client_name,
        "redirect_uris": input.redirect_uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"]
    }))
    .into_response()
}

fn valid_redirect_uri(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if url.fragment().is_some() || url.username() != "" || url.password().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1")),
        _ => false,
    }
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    state: Option<String>,
    resource: Option<String>,
    scope: Option<String>,
}

async fn authorize_get(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<AuthorizeQuery>,
) -> Response {
    if let Err(message) = validate_authorize(&query) {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &message);
    }
    if auth::authenticated_principal(&headers, &state.pool)
        .await
        .is_ok()
    {
        return issue_authorization(&state, &query, &headers).await;
    }
    Html(authorize_page(&query, "")).into_response()
}

async fn authorize_post(
    State(state): State<Arc<AppState>>,
    Form(form): Form<AuthorizeForm>,
) -> Response {
    let query = AuthorizeQuery {
        response_type: Some(form.response_type),
        client_id: Some(form.client_id),
        redirect_uri: Some(form.redirect_uri),
        code_challenge: Some(form.code_challenge),
        code_challenge_method: Some(form.code_challenge_method),
        state: form.state,
        resource: form.resource,
        scope: form.scope,
    };
    if let Err(message) = validate_authorize(&query) {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &message);
    }
    let token = form.token.trim();
    if token.is_empty() {
        return Html(authorize_page(&query, "请输入 Orialis MCP token。")).into_response();
    }
    let mut headers = HeaderMap::new();
    let mut authorized = false;
    for prefix in ["Bearer ", "Session "] {
        if let Ok(value) = HeaderValue::from_str(&format!("{prefix}{token}")) {
            let mut candidate = headers.clone();
            candidate.insert(header::AUTHORIZATION, value);
            if auth::authenticated_principal(&candidate, &state.pool)
                .await
                .is_ok()
            {
                headers = candidate;
                authorized = true;
                break;
            }
        }
    }
    if !authorized {
        return Html(authorize_page(&query, "token 无效或无权访问此账户。")).into_response();
    }
    issue_authorization(&state, &query, &headers).await
}

fn validate_authorize(query: &AuthorizeQuery) -> Result<(), String> {
    if query.response_type.as_deref() != Some("code") {
        return Err("response_type must be code".into());
    }
    if query.client_id.as_deref().unwrap_or("").is_empty() {
        return Err("client_id is required".into());
    }
    if query.redirect_uri.as_deref().unwrap_or("").is_empty() {
        return Err("redirect_uri is required".into());
    }
    if query.code_challenge_method.as_deref() != Some("S256") {
        return Err("code_challenge_method must be S256".into());
    }
    let challenge = query.code_challenge.as_deref().unwrap_or("");
    if challenge.len() < 43 || challenge.len() > 128 {
        return Err("code_challenge is invalid".into());
    }
    Ok(())
}

async fn issue_authorization(
    state: &AppState,
    query: &AuthorizeQuery,
    headers: &HeaderMap,
) -> Response {
    let Ok(principal) = auth::authenticated_principal(headers, &state.pool).await else {
        return oauth_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "account session required",
        );
    };
    let client_id = query.client_id.as_deref().unwrap_or("");
    let redirect_uri = query.redirect_uri.as_deref().unwrap_or("");
    let Ok(Some(uris_json)) = sqlx::query_scalar::<_, String>(
        "SELECT redirect_uris_json FROM mcp_oauth_clients WHERE client_id=?",
    )
    .bind(client_id)
    .fetch_optional(&state.pool)
    .await
    else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client", "unknown client");
    };
    let Ok(uris) = serde_json::from_str::<Vec<String>>(&uris_json) else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "client metadata invalid",
        );
    };
    if !uris.iter().any(|uri| uri == redirect_uri) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect URI is not registered",
        );
    }
    let code = random_token();
    let expires_at = (Utc::now() + Duration::minutes(5)).to_rfc3339();
    if sqlx::query(
        "INSERT INTO mcp_oauth_codes
         (code_hash,client_id,user_id,redirect_uri,code_challenge,resource,scope,expires_at)
         VALUES (?,?,?,?,?,?,?,?)",
    )
    .bind(auth::hash_token(&code))
    .bind(client_id)
    .bind(&principal.user_id)
    .bind(redirect_uri)
    .bind(query.code_challenge.as_deref().unwrap_or(""))
    .bind(query.resource.as_deref())
    .bind(query.scope.as_deref())
    .bind(expires_at)
    .execute(&state.pool)
    .await
    .is_err()
    {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "could not issue code",
        );
    }
    let Ok(mut target) = url::Url::parse(redirect_uri) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect URI invalid",
        );
    };
    {
        let mut pairs = target.query_pairs_mut();
        pairs.append_pair("code", &code);
        if let Some(value) = query.state.as_deref() {
            pairs.append_pair("state", value);
        }
        pairs.append_pair("iss", &issuer(state));
    }
    Redirect::to(target.as_str()).into_response()
}

#[derive(Deserialize)]
struct AuthorizeForm {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    token: String,
}

fn authorize_page(query: &AuthorizeQuery, error: &str) -> String {
    let hidden = [
        (
            "response_type",
            query.response_type.as_deref().unwrap_or(""),
        ),
        ("client_id", query.client_id.as_deref().unwrap_or("")),
        ("redirect_uri", query.redirect_uri.as_deref().unwrap_or("")),
        (
            "code_challenge",
            query.code_challenge.as_deref().unwrap_or(""),
        ),
        (
            "code_challenge_method",
            query.code_challenge_method.as_deref().unwrap_or(""),
        ),
        ("state", query.state.as_deref().unwrap_or("")),
        ("resource", query.resource.as_deref().unwrap_or("")),
        ("scope", query.scope.as_deref().unwrap_or("")),
    ]
    .iter()
    .map(|(name, value)| {
        format!(
            "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
            escape(name),
            escape(value)
        )
    })
    .collect::<Vec<_>>()
    .join("");
    format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>授权 Orialis MCP</title><style>body{{font-family:system-ui;background:#f7f7f5;margin:0;padding:2rem}}main{{max-width:32rem;margin:auto;background:white;border-radius:1rem;padding:2rem;box-shadow:0 8px 30px #0001}}input{{box-sizing:border-box;width:100%;padding:.8rem;margin:.5rem 0 1rem;border:1px solid #ccc;border-radius:.6rem}}button{{padding:.8rem 1.2rem;border:0;border-radius:.6rem;background:#111;color:#fff;font:inherit}}.error{{color:#a00}}</style><main><h1>授权 Orialis MCP</h1><p>客户端 <code>{}</code> 请求访问你的 Orialis 账户。请粘贴一个 MCP token；没有 token 时先在 Orialis 网页端创建。</p><p class=\"error\">{}</p><form method=\"post\">{}<label>MCP token<input name=\"token\" type=\"password\" autocomplete=\"off\" required></label><button type=\"submit\">授权</button></form></main></html>",
        escape(query.client_id.as_deref().unwrap_or("")),
        escape(error),
        hidden
    )
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[derive(Deserialize)]
struct TokenRequest {
    grant_type: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    code_verifier: Option<String>,
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
}

async fn token_endpoint(
    State(state): State<Arc<AppState>>,
    Form(request): Form<TokenRequest>,
) -> Response {
    match request.grant_type.as_str() {
        "authorization_code" => exchange_code(&state, request).await,
        "refresh_token" => refresh_token(&state, request).await,
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "unsupported grant type",
        ),
    }
}

async fn exchange_code(state: &AppState, request: TokenRequest) -> Response {
    let Some(code) = request.code.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code is required",
        );
    };
    let Some(client_id) = request.client_id.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "client_id is required",
        );
    };
    let Some(redirect_uri) = request.redirect_uri.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "redirect_uri is required",
        );
    };
    let Some(verifier) = request.code_verifier.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "code_verifier is required",
        );
    };
    let row = sqlx::query_as::<
        _,
        (
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
        ),
    >(
        "SELECT client_id,user_id,redirect_uri,code_challenge,resource,scope,expires_at,used_at
         FROM mcp_oauth_codes WHERE code_hash=?",
    )
    .bind(auth::hash_token(code))
    .fetch_optional(&state.pool)
    .await;
    let Ok(Some((
        stored_client,
        user_id,
        stored_redirect,
        challenge,
        resource,
        scope,
        expires_at,
        used_at,
    ))) = row
    else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "authorization code is invalid",
        );
    };
    if used_at.is_some()
        || stored_client != client_id
        || stored_redirect != redirect_uri
        || expires_at <= now()
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "authorization code is expired or already used",
        );
    }
    let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    if computed != challenge {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "PKCE verification failed",
        );
    }
    if request.resource.is_some() && request.resource != resource {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_target",
            "resource does not match authorization request",
        );
    }
    let used =
        sqlx::query("UPDATE mcp_oauth_codes SET used_at=? WHERE code_hash=? AND used_at IS NULL")
            .bind(now())
            .bind(auth::hash_token(code))
            .execute(&state.pool)
            .await;
    if !matches!(used, Ok(result) if result.rows_affected() == 1) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "authorization code was already used",
        );
    }
    issue_tokens(state, &user_id, &stored_client, scope.as_deref()).await
}

async fn refresh_token(state: &AppState, request: TokenRequest) -> Response {
    let Some(raw) = request.refresh_token.as_deref() else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "refresh_token is required",
        );
    };
    let row = sqlx::query_as::<_, (String, String, Option<String>, String, Option<String>)>(
        "SELECT client_id,user_id,scope,expires_at,revoked_at FROM mcp_oauth_refresh WHERE token_hash=?",
    )
    .bind(auth::hash_token(raw))
    .fetch_optional(&state.pool)
    .await;
    let Ok(Some((client_id, user_id, scope, expires_at, revoked_at))) = row else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "refresh token is invalid",
        );
    };
    if revoked_at.is_some() || expires_at <= now() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "refresh token is expired or revoked",
        );
    }
    let _ = sqlx::query("UPDATE mcp_oauth_refresh SET revoked_at=? WHERE token_hash=?")
        .bind(now())
        .bind(auth::hash_token(raw))
        .execute(&state.pool)
        .await;
    issue_tokens(state, &user_id, &client_id, scope.as_deref()).await
}

async fn issue_tokens(
    state: &AppState,
    user_id: &str,
    client_id: &str,
    scope: Option<&str>,
) -> Response {
    let Ok(role) =
        sqlx::query_scalar::<_, String>("SELECT role FROM users WHERE id=? AND status='active'")
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await
    else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "account is unavailable",
        );
    };
    let Some(role) = role else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "account is unavailable",
        );
    };
    let access = random_token();
    let refresh = random_token();
    let access_expires = (Utc::now() + Duration::hours(1)).to_rfc3339();
    let refresh_expires = (Utc::now() + Duration::days(30)).to_rfc3339();
    let result: Result<(), sqlx::Error> = async {
        sqlx::query(
            "INSERT INTO mcp_tokens (id,user_id,token_hash,label,role,expires_at)
             VALUES (?,?,?,?,?,?)",
        )
        .bind(new_id())
        .bind(user_id)
        .bind(auth::hash_token(&access))
        .bind("oauth")
        .bind(&role)
        .bind(&access_expires)
        .execute(&state.pool)
        .await?;
        sqlx::query(
            "INSERT INTO mcp_oauth_refresh (token_hash,client_id,user_id,scope,expires_at)
             VALUES (?,?,?,?,?)",
        )
        .bind(auth::hash_token(&refresh))
        .bind(client_id)
        .bind(user_id)
        .bind(scope)
        .bind(&refresh_expires)
        .execute(&state.pool)
        .await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "token issuance failed",
        );
    }
    let mut response = Json(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": 3600,
        "refresh_token": refresh,
        "scope": scope.unwrap_or("mcp:read mcp:write")
    }))
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    let mut response = (
        status,
        Json(json!({"error": code, "error_description": description})),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

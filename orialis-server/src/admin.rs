//! Administrative HTTP surface for the web console.
//!
//! Every operation is account-scoped by the transport authentication layer and
//! additionally requires an active `admin` role. Mutating operations are
//! audited in the same transaction as their primary effect where practical.

use super::{auth, new_id, now, AppError, AppState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, patch, post},
    Json, Router,
};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::{path::Path as FsPath, sync::Arc};

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/announcements", get(public_announcements))
        .route("/api/v1/admin/overview", get(overview))
        .route("/api/v1/admin/users", get(list_users).post(create_user))
        .route(
            "/api/v1/admin/users/{id}",
            patch(update_user).delete(delete_user),
        )
        .route("/api/v1/admin/users/{id}/password", post(reset_password))
        .route(
            "/api/v1/admin/users/{id}/sessions",
            get(list_user_sessions).delete(revoke_user_sessions),
        )
        .route("/api/v1/admin/users/{id}/oidc", delete(unbind_oidc))
        .route("/api/v1/admin/devices", get(list_devices))
        .route("/api/v1/admin/devices/{id}", delete(revoke_device))
        .route("/api/v1/admin/news/status", get(news_status))
        .route(
            "/api/v1/admin/news/{source}/republish",
            post(republish_news),
        )
        .route(
            "/api/v1/admin/announcements",
            get(list_announcements).post(create_announcement),
        )
        .route(
            "/api/v1/admin/announcements/{id}",
            patch(update_announcement).delete(delete_announcement),
        )
        .route(
            "/api/v1/admin/settings",
            get(get_settings).patch(update_settings),
        )
        .route(
            "/api/v1/admin/settings/publisher-token/rotate",
            post(rotate_publisher_token),
        )
        .route("/api/v1/admin/audit", get(list_audit))
}

async fn audit(
    pool: &SqlitePool,
    actor: &auth::Principal,
    action: &str,
    target_type: &str,
    target_id: &str,
    summary: impl Into<String>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO admin_audit
         (id,at,actor_id,actor_name,action,target_type,target_id,summary)
         VALUES (?,?,?,?,?,?,?,?)",
    )
    .bind(new_id())
    .bind(now())
    .bind(&actor.user_id)
    .bind(&actor.username)
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(summary.into())
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    users: UsersOverview,
    sessions: SessionsOverview,
    devices: DevicesOverview,
    conversations: ConversationsOverview,
    storage: StorageOverview,
    news: NewsOverview,
}

#[derive(Serialize)]
struct UsersOverview {
    total: i64,
    active7d: i64,
    disabled: i64,
}

#[derive(Serialize)]
struct SessionsOverview {
    active: i64,
}

#[derive(Serialize)]
struct DevicesOverview {
    total: i64,
    online: i64,
}

#[derive(Serialize)]
struct ConversationsOverview {
    total: i64,
    messages24h: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageOverview {
    database_bytes: u64,
    uploads_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewsOverview {
    last_published_at: Option<String>,
    last_failure_at: Option<String>,
}

async fn overview(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Overview>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let total = count(&state.pool, "SELECT COUNT(*) FROM users").await?;
    let disabled = count(
        &state.pool,
        "SELECT COUNT(*) FROM users WHERE status='disabled'",
    )
    .await?;
    let since = (Utc::now() - Duration::days(7)).to_rfc3339();
    let active7d = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(DISTINCT user_id) FROM user_sessions
         WHERE revoked_at IS NULL AND expires_at>? AND created_at>=?",
    )
    .bind(now())
    .bind(&since)
    .fetch_one(&state.pool)
    .await?;
    let active_sessions = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM user_sessions WHERE revoked_at IS NULL AND expires_at>?",
    )
    .bind(now())
    .fetch_one(&state.pool)
    .await?;
    let devices_total = count(&state.pool, "SELECT COUNT(*) FROM agent_devices").await?
        + count(
            &state.pool,
            "SELECT COUNT(*) FROM nodes WHERE revoked_at IS NULL",
        )
        .await?;
    let devices_online = state.agent.online_agents_all().await.len() as i64
        + sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM nodes WHERE revoked_at IS NULL AND presence_state='online'",
        )
        .fetch_one(&state.pool)
        .await?;
    let conversations = count(&state.pool, "SELECT COUNT(*) FROM conversations").await?;
    let messages24h =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages WHERE created_at>=?")
            .bind((Utc::now() - Duration::hours(24)).to_rfc3339())
            .fetch_one(&state.pool)
            .await?;
    let database_bytes = database_bytes(&state.pool).await?;
    let uploads_bytes = directory_bytes(state.upload_dir.clone()).await;
    let (last_published_at, last_failure_at) = news_summary(&state.pool).await?;
    Ok(Json(Overview {
        users: UsersOverview {
            total,
            active7d,
            disabled,
        },
        sessions: SessionsOverview {
            active: active_sessions,
        },
        devices: DevicesOverview {
            total: devices_total,
            online: devices_online,
        },
        conversations: ConversationsOverview {
            total: conversations,
            messages24h,
        },
        storage: StorageOverview {
            database_bytes,
            uploads_bytes,
        },
        news: NewsOverview {
            last_published_at,
            last_failure_at,
        },
    }))
}

async fn count(pool: &SqlitePool, query: &str) -> Result<i64, AppError> {
    Ok(sqlx::query_scalar::<_, i64>(query).fetch_one(pool).await?)
}

async fn database_bytes(pool: &SqlitePool) -> Result<u64, AppError> {
    let pages = sqlx::query_scalar::<_, i64>("PRAGMA page_count")
        .fetch_one(pool)
        .await?;
    let page_size = sqlx::query_scalar::<_, i64>("PRAGMA page_size")
        .fetch_one(pool)
        .await?;
    Ok((pages.max(0) as u64).saturating_mul(page_size.max(0) as u64))
}

async fn directory_bytes(root: std::path::PathBuf) -> u64 {
    tokio::task::spawn_blocking(move || dir_size(&root))
        .await
        .unwrap_or(0)
}

fn dir_size(path: &FsPath) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                dir_size(&path)
            } else {
                entry.metadata().map(|meta| meta.len()).unwrap_or(0)
            }
        })
        .sum()
}

async fn news_summary(pool: &SqlitePool) -> Result<(Option<String>, Option<String>), AppError> {
    let published = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(updated_at) FROM news_cache WHERE stale=0",
    )
    .fetch_one(pool)
    .await?;
    let failed = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(finished_at) FROM news_publish_tasks WHERE status='failed'",
    )
    .fetch_one(pool)
    .await?;
    Ok((published, failed))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct AdminUser {
    id: String,
    username: String,
    display_name: Option<String>,
    role: String,
    status: String,
    oidc_bound: bool,
    created_at: String,
    last_seen_at: Option<String>,
    session_count: i64,
    device_count: i64,
    version: i64,
}

#[derive(Deserialize)]
struct UserListQuery {
    query: Option<String>,
    status: Option<String>,
    role: Option<String>,
    limit: Option<i64>,
    after: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserList {
    items: Vec<AdminUser>,
    next_cursor: Option<String>,
    has_more: bool,
}

async fn list_users(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<UserListQuery>,
) -> Result<Json<UserList>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let search = query.query.unwrap_or_default();
    let status = query.status.unwrap_or_default();
    let role = query.role.unwrap_or_default();
    let after = query.after;
    let rows = sqlx::query_as::<_, AdminUser>(
        "SELECT u.id,u.username,u.display_name,u.role,u.status,
                EXISTS(SELECT 1 FROM oidc_identities o WHERE o.user_id=u.id) AS oidc_bound,
                u.created_at,
                (SELECT MAX(s.created_at) FROM user_sessions s
                  WHERE s.user_id=u.id AND s.revoked_at IS NULL AND s.expires_at>?) AS last_seen_at,
                (SELECT COUNT(*) FROM user_sessions s
                  WHERE s.user_id=u.id AND s.revoked_at IS NULL AND s.expires_at>?) AS session_count,
                ((SELECT COUNT(*) FROM agent_devices d WHERE d.user_id=u.id)
                 + (SELECT COUNT(*) FROM nodes n WHERE n.account_id=u.id AND n.revoked_at IS NULL)) AS device_count,
                u.version
         FROM users u
         WHERE (?='' OR lower(u.username) LIKE '%'||lower(?)||'%'
                OR lower(COALESCE(u.display_name,'')) LIKE '%'||lower(?)||'%')
           AND (?='' OR u.status=?)
           AND (?='' OR u.role=?)
           AND (? IS NULL OR (u.created_at,u.id) > (SELECT created_at,id FROM users WHERE id=?))
         ORDER BY u.created_at,u.id
         LIMIT ?",
    )
    .bind(now())
    .bind(now())
    .bind(&search)
    .bind(&search)
    .bind(&search)
    .bind(&status)
    .bind(&status)
    .bind(&role)
    .bind(&role)
    .bind(&after)
    .bind(&after)
    .bind(limit + 1)
    .fetch_all(&state.pool)
    .await?;
    let has_more = rows.len() > limit as usize;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|user| user.id.clone()))
        .flatten();
    Ok(Json(UserList {
        items,
        next_cursor,
        has_more,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateUserInput {
    id: Option<String>,
    username: String,
    display_name: Option<String>,
    password: String,
    role: Option<String>,
}

async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(input): Json<CreateUserInput>,
) -> Result<(StatusCode, Json<AdminUser>), AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    auth::validate_credentials(&input.username, &input.password)?;
    let role = input.role.unwrap_or_else(|| "user".into());
    if !matches!(role.as_str(), "user" | "admin") {
        return Err(AppError::BadRequest("invalid role".into()));
    }
    let id = input.id.unwrap_or_else(new_id);
    let timestamp = now();
    let result = sqlx::query(
        "INSERT INTO users (id,username,password_hash,display_name,role,created_at,updated_at)
         VALUES (?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.username.trim())
    .bind(auth::password_hash_blocking(input.password).await?)
    .bind(
        input
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty()),
    )
    .bind(&role)
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&state.pool)
    .await;
    if let Err(sqlx::Error::Database(error)) = &result {
        if error.is_unique_violation() {
            return Err(AppError::Conflict("username already exists".into()));
        }
    }
    result?;
    audit(
        &state.pool,
        &actor,
        "user.create",
        "user",
        &id,
        format!("created {}", input.username.trim()),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(fetch_user(&state.pool, &id).await?),
    ))
}

async fn fetch_user(pool: &SqlitePool, id: &str) -> Result<AdminUser, AppError> {
    sqlx::query_as::<_, AdminUser>(
        "SELECT u.id,u.username,u.display_name,u.role,u.status,
                EXISTS(SELECT 1 FROM oidc_identities o WHERE o.user_id=u.id) AS oidc_bound,
                u.created_at,
                (SELECT MAX(s.created_at) FROM user_sessions s
                  WHERE s.user_id=u.id AND s.revoked_at IS NULL AND s.expires_at>?) AS last_seen_at,
                (SELECT COUNT(*) FROM user_sessions s
                  WHERE s.user_id=u.id AND s.revoked_at IS NULL AND s.expires_at>?) AS session_count,
                ((SELECT COUNT(*) FROM agent_devices d WHERE d.user_id=u.id)
                 + (SELECT COUNT(*) FROM nodes n WHERE n.account_id=u.id AND n.revoked_at IS NULL)) AS device_count,
                u.version
         FROM users u WHERE u.id=?",
    )
    .bind(now())
    .bind(now())
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateUserInput {
    display_name: Option<String>,
    role: Option<String>,
    status: Option<String>,
    base_version: i64,
}

async fn update_user(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<UpdateUserInput>,
) -> Result<Json<AdminUser>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let current = fetch_user(&state.pool, &id).await?;
    if current.version != input.base_version {
        return Err(AppError::Conflict("user version changed".into()));
    }
    let role = input.role.unwrap_or(current.role.clone());
    let status = input.status.unwrap_or(current.status.clone());
    if !matches!(role.as_str(), "user" | "admin")
        || !matches!(status.as_str(), "active" | "disabled")
    {
        return Err(AppError::BadRequest("invalid role or status".into()));
    }
    if (current.role == "admin" && role != "admin")
        || (current.role == "admin" && status != "active")
    {
        let others = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM users WHERE role='admin' AND status='active' AND id<>?",
        )
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
        if others == 0 {
            return Err(AppError::Conflict(
                "the last active administrator cannot be demoted or disabled".into(),
            ));
        }
    }
    let display_name = input
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let updated = sqlx::query(
        "UPDATE users SET display_name=?,role=?,status=?,updated_at=?,version=version+1
         WHERE id=? AND version=?",
    )
    .bind(display_name)
    .bind(&role)
    .bind(&status)
    .bind(now())
    .bind(&id)
    .bind(input.base_version)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::Conflict("user version changed".into()));
    }
    if status == "disabled" {
        sqlx::query(
            "UPDATE user_sessions SET revoked_at=?,updated_at=? WHERE user_id=? AND revoked_at IS NULL",
        )
        .bind(now())
        .bind(now())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    }
    audit(
        &state.pool,
        &actor,
        "user.update",
        "user",
        &id,
        format!("role={role} status={status}"),
    )
    .await?;
    Ok(Json(fetch_user(&state.pool, &id).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionedDelete {
    base_version: i64,
}

async fn delete_user(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<VersionedDelete>,
) -> Result<StatusCode, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    if actor.user_id == id {
        return Err(AppError::Conflict(
            "you cannot delete your own account".into(),
        ));
    }
    let current = fetch_user(&state.pool, &id).await?;
    if current.version != input.base_version {
        return Err(AppError::Conflict("user version changed".into()));
    }
    if current.role == "admin" {
        let others = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM users WHERE role='admin' AND status='active' AND id<>?",
        )
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
        if others == 0 {
            return Err(AppError::Conflict(
                "the last active administrator cannot be deleted".into(),
            ));
        }
    }
    audit(
        &state.pool,
        &actor,
        "user.delete",
        "user",
        &id,
        format!("deleted {}", current.username),
    )
    .await?;
    sqlx::query("DELETE FROM users WHERE id=? AND version=?")
        .bind(&id)
        .bind(input.base_version)
        .execute(&state.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PasswordInput {
    password: String,
}

async fn reset_password(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PasswordInput>,
) -> Result<StatusCode, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    if !(8..=128).contains(&input.password.chars().count()) {
        return Err(AppError::BadRequest(
            "password must be 8-128 characters".into(),
        ));
    }
    let exists = sqlx::query_scalar::<_, i64>("SELECT EXISTS(SELECT 1 FROM users WHERE id=?)")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    if exists == 0 {
        return Err(AppError::NotFound);
    }
    sqlx::query("UPDATE users SET password_hash=?,updated_at=?,version=version+1 WHERE id=?")
        .bind(auth::password_hash_blocking(input.password).await?)
        .bind(now())
        .bind(&id)
        .execute(&state.pool)
        .await?;
    sqlx::query(
        "UPDATE user_sessions SET revoked_at=?,updated_at=? WHERE user_id=? AND revoked_at IS NULL",
    )
    .bind(now())
    .bind(now())
    .bind(&id)
    .execute(&state.pool)
    .await?;
    audit(
        &state.pool,
        &actor,
        "user.password_reset",
        "user",
        &id,
        "password reset and sessions revoked",
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct AdminSession {
    id: String,
    created_at: String,
    last_seen_at: Option<String>,
    user_agent: Option<String>,
    ip: Option<String>,
}

async fn list_user_sessions(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let items = sqlx::query_as::<_, AdminSession>(
        "SELECT id,created_at,last_seen_at,user_agent,ip FROM user_sessions
         WHERE user_id=? AND revoked_at IS NULL AND expires_at>? ORDER BY created_at DESC LIMIT 200",
    )
    .bind(&id)
    .bind(now())
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": items})))
}

async fn revoke_user_sessions(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let result = sqlx::query(
        "UPDATE user_sessions SET revoked_at=?,updated_at=? WHERE user_id=? AND revoked_at IS NULL",
    )
    .bind(now())
    .bind(now())
    .bind(&id)
    .execute(&state.pool)
    .await?;
    audit(
        &state.pool,
        &actor,
        "user.sessions_revoked",
        "user",
        &id,
        format!("revoked {} sessions", result.rows_affected()),
    )
    .await?;
    Ok(Json(json!({"revoked": result.rows_affected()})))
}

async fn unbind_oidc(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    sqlx::query("DELETE FROM oidc_identities WHERE user_id=?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    audit(
        &state.pool,
        &actor,
        "user.oidc_unbind",
        "user",
        &id,
        "OIDC identity removed",
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDevice {
    id: String,
    user_id: String,
    username: String,
    name: String,
    kind: String,
    platform: String,
    online: bool,
    last_seen_at: Option<String>,
    capabilities: Vec<String>,
}

async fn list_devices(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let mut items = Vec::new();
    let agents = sqlx::query_as::<_, (String, String, String, String, String, String)>(
        "SELECT d.device_id,d.user_id,u.username,d.client,d.platform,d.last_seen_at
         FROM agent_devices d JOIN users u ON u.id=d.user_id ORDER BY d.updated_at DESC",
    )
    .fetch_all(&state.pool)
    .await?;
    for (device_id, user_id, username, client, platform, last_seen_at) in agents {
        let online = state
            .agent
            .online_agents(&user_id)
            .await
            .iter()
            .any(|agent| agent.device_id == device_id);
        items.push(AdminDevice {
            id: device_id,
            user_id,
            username,
            name: client,
            kind: "agent".into(),
            platform,
            online,
            last_seen_at: Some(last_seen_at),
            capabilities: vec![],
        });
    }
    let nodes =
        sqlx::query_as::<_, (String, String, String, String, String, Option<String>, bool)>(
            "SELECT n.device_id,n.account_id,u.username,n.display_name,n.platform,n.last_seen_at,
                n.presence_state='online'
         FROM nodes n JOIN users u ON u.id=n.account_id
         WHERE n.revoked_at IS NULL ORDER BY n.created_at DESC",
        )
        .fetch_all(&state.pool)
        .await?;
    for (device_id, user_id, username, name, platform, last_seen_at, online) in nodes {
        items.push(AdminDevice {
            id: device_id,
            user_id,
            username,
            name,
            kind: "node".into(),
            platform,
            online,
            last_seen_at,
            capabilities: vec![],
        });
    }
    Ok(Json(json!({"items": items})))
}

async fn revoke_device(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let agent = sqlx::query("DELETE FROM agent_devices WHERE device_id=?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    sqlx::query("UPDATE agent_preferences SET active_device_id=NULL WHERE active_device_id=?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    let node = sqlx::query(
        "UPDATE nodes SET revoked_at=?,presence_state='offline',revocation_version=revocation_version+1
         WHERE device_id=? AND revoked_at IS NULL",
    )
    .bind(now())
    .bind(&id)
    .execute(&state.pool)
    .await?;
    if agent.rows_affected() == 0 && node.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    audit(
        &state.pool,
        &actor,
        "device.revoke",
        "device",
        &id,
        "device credentials revoked",
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewsStatus {
    source: String,
    period: String,
    last_published_at: Option<String>,
    last_failure: Option<NewsFailure>,
    item_count: i64,
}

#[derive(Serialize)]
struct NewsFailure {
    at: String,
    message: String,
}

async fn news_status(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Vec<NewsStatus>>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let mut result = Vec::new();
    for (source, pattern, period) in [
        ("aihot", "aihot:%", "realtime"),
        ("github", "github:%", "daily"),
        ("projects", "", "daily"),
    ] {
        let last_published_at = if source == "projects" {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT MAX(updated_at) FROM news_project_reports",
            )
            .fetch_one(&state.pool)
            .await?
        } else {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT MAX(updated_at) FROM news_cache WHERE cache_key LIKE ?",
            )
            .bind(pattern)
            .fetch_one(&state.pool)
            .await?
        };
        let item_count = if source == "projects" {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM news_project_reports")
                .fetch_one(&state.pool)
                .await?
        } else {
            let json = sqlx::query_scalar::<_, Option<String>>(
                "SELECT data_json FROM news_cache WHERE cache_key LIKE ? ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(pattern)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
            json.and_then(|value| serde_json::from_str::<Value>(&value).ok())
                .map(|value| {
                    value
                        .as_array()
                        .map(|items| items.len() as i64)
                        .or_else(|| {
                            value
                                .get("items")
                                .and_then(Value::as_array)
                                .map(|items| items.len() as i64)
                        })
                        .unwrap_or(0)
                })
                .unwrap_or(0)
        };
        let failure = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT finished_at,error FROM news_publish_tasks
             WHERE status='failed' AND source LIKE ? ORDER BY finished_at DESC LIMIT 1",
        )
        .bind(format!("{source}%"))
        .fetch_optional(&state.pool)
        .await?
        .and_then(|(at, error)| {
            at.map(|at| NewsFailure {
                at,
                message: error.unwrap_or_else(|| "publish failed".into()),
            })
        });
        result.push(NewsStatus {
            source: source.into(),
            period: period.into(),
            last_published_at,
            last_failure: failure,
            item_count,
        });
    }
    Ok(Json(result))
}

async fn republish_news(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(source): Path<String>,
) -> Result<Json<Value>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    if !matches!(source.as_str(), "aihot" | "github" | "projects") {
        return Err(AppError::BadRequest("unknown news source".into()));
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO news_republish_requests (id,source,status,requested_by,requested_at)
         VALUES (?,?,'queued',?,?)",
    )
    .bind(&id)
    .bind(&source)
    .bind(&actor.user_id)
    .bind(now())
    .execute(&state.pool)
    .await?;
    if source != "projects" {
        sqlx::query("UPDATE news_cache SET stale=1 WHERE cache_key LIKE ?")
            .bind(format!("{source}:%"))
            .execute(&state.pool)
            .await?;
    }
    audit(
        &state.pool,
        &actor,
        "news.republish",
        "news",
        &source,
        format!("queued republish request {id}"),
    )
    .await?;
    Ok(Json(json!({"taskId": id, "status": "queued"})))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Announcement {
    id: String,
    title: String,
    body: String,
    level: String,
    starts_at: Option<String>,
    ends_at: Option<String>,
    published: bool,
    version: i64,
}

#[derive(Deserialize)]
struct AnnouncementQuery {
    limit: Option<i64>,
    after: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AnnouncementList {
    items: Vec<Announcement>,
    next_cursor: Option<String>,
    has_more: bool,
}

async fn list_announcements(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<AnnouncementQuery>,
) -> Result<Json<AnnouncementList>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let rows = sqlx::query_as::<_, Announcement>(
        "SELECT id,title,body,level,starts_at,ends_at,published,version FROM announcements
         WHERE (? IS NULL OR id>?) ORDER BY id LIMIT ?",
    )
    .bind(&query.after)
    .bind(&query.after)
    .bind(limit + 1)
    .fetch_all(&state.pool)
    .await?;
    let has_more = rows.len() > limit as usize;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|item| item.id.clone()))
        .flatten();
    Ok(Json(AnnouncementList {
        items,
        next_cursor,
        has_more,
    }))
}

async fn public_announcements(State(state): State<Arc<AppState>>) -> Result<Json<Value>, AppError> {
    let timestamp = now();
    let items = sqlx::query_as::<_, Announcement>(
        "SELECT id,title,body,level,starts_at,ends_at,published,version FROM announcements
         WHERE published=1
           AND (starts_at IS NULL OR starts_at<=?)
           AND (ends_at IS NULL OR ends_at>=?)
         ORDER BY updated_at DESC,id",
    )
    .bind(&timestamp)
    .bind(&timestamp)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": items})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnnouncementInput {
    id: Option<String>,
    title: String,
    body: String,
    level: Option<String>,
    starts_at: Option<String>,
    ends_at: Option<String>,
    published: Option<bool>,
}

async fn create_announcement(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(input): Json<AnnouncementInput>,
) -> Result<(StatusCode, Json<Announcement>), AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    validate_announcement(&input)?;
    let id = input.id.unwrap_or_else(new_id);
    let level = input.level.unwrap_or_else(|| "info".into());
    sqlx::query(
        "INSERT INTO announcements (id,title,body,level,starts_at,ends_at,published,created_at,updated_at)
         VALUES (?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.title.trim())
    .bind(input.body.trim())
    .bind(&level)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.published.unwrap_or(false))
    .bind(now())
    .bind(now())
    .execute(&state.pool)
    .await?;
    audit(
        &state.pool,
        &actor,
        "announcement.create",
        "announcement",
        &id,
        format!("created {}", input.title.trim()),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(fetch_announcement(&state.pool, &id).await?),
    ))
}

fn validate_announcement(input: &AnnouncementInput) -> Result<(), AppError> {
    if input.title.trim().is_empty() || input.title.len() > 200 {
        return Err(AppError::BadRequest(
            "title is required (max 200 bytes)".into(),
        ));
    }
    if input.body.trim().is_empty() || input.body.len() > 20_000 {
        return Err(AppError::BadRequest(
            "body is required (max 20000 bytes)".into(),
        ));
    }
    if input
        .level
        .as_deref()
        .is_some_and(|level| !matches!(level, "info" | "warning"))
    {
        return Err(AppError::BadRequest("invalid announcement level".into()));
    }
    if let (Some(starts), Some(ends)) = (&input.starts_at, &input.ends_at) {
        if starts > ends {
            return Err(AppError::BadRequest(
                "startsAt must not be after endsAt".into(),
            ));
        }
    }
    Ok(())
}

async fn fetch_announcement(pool: &SqlitePool, id: &str) -> Result<Announcement, AppError> {
    sqlx::query_as::<_, Announcement>(
        "SELECT id,title,body,level,starts_at,ends_at,published,version FROM announcements WHERE id=?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnnouncementPatch {
    title: Option<String>,
    body: Option<String>,
    level: Option<String>,
    starts_at: Option<String>,
    ends_at: Option<String>,
    published: Option<bool>,
    base_version: i64,
}

async fn update_announcement(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<AnnouncementPatch>,
) -> Result<Json<Announcement>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let current = fetch_announcement(&state.pool, &id).await?;
    if current.version != input.base_version {
        return Err(AppError::Conflict("announcement version changed".into()));
    }
    let title = input.title.unwrap_or(current.title);
    let body = input.body.unwrap_or(current.body);
    let level = input.level.unwrap_or(current.level);
    if title.trim().is_empty() || body.trim().is_empty() {
        return Err(AppError::BadRequest("title and body are required".into()));
    }
    if !matches!(level.as_str(), "info" | "warning") {
        return Err(AppError::BadRequest("invalid announcement level".into()));
    }
    let updated = sqlx::query(
        "UPDATE announcements SET title=?,body=?,level=?,starts_at=?,ends_at=?,published=?,
         updated_at=?,version=version+1 WHERE id=? AND version=?",
    )
    .bind(title.trim())
    .bind(body.trim())
    .bind(&level)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.published.unwrap_or(current.published))
    .bind(now())
    .bind(&id)
    .bind(input.base_version)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::Conflict("announcement version changed".into()));
    }
    audit(
        &state.pool,
        &actor,
        "announcement.update",
        "announcement",
        &id,
        format!("updated {}", title.trim()),
    )
    .await?;
    Ok(Json(fetch_announcement(&state.pool, &id).await?))
}

async fn delete_announcement(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<VersionedDelete>,
) -> Result<StatusCode, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let current = fetch_announcement(&state.pool, &id).await?;
    if current.version != input.base_version {
        return Err(AppError::Conflict("announcement version changed".into()));
    }
    sqlx::query("DELETE FROM announcements WHERE id=? AND version=?")
        .bind(&id)
        .bind(input.base_version)
        .execute(&state.pool)
        .await?;
    audit(
        &state.pool,
        &actor,
        "announcement.delete",
        "announcement",
        &id,
        format!("deleted {}", current.title),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsResponse {
    registration: String,
    oidc: OidcSettings,
    conversation_retention_days: i64,
    attachment_max_mb: i64,
    news: NewsSettings,
    version: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OidcSettings {
    enabled: bool,
    issuer: String,
    client_id: String,
    client_secret_configured: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewsSettings {
    publisher_token_configured: bool,
}

#[derive(sqlx::FromRow)]
struct SettingsRow {
    registration: String,
    oidc_enabled: bool,
    oidc_issuer: String,
    oidc_client_id: String,
    oidc_client_secret: String,
    conversation_retention_days: i64,
    attachment_max_mb: i64,
    publisher_token_hash: String,
    version: i64,
}

async fn settings_row(pool: &SqlitePool) -> Result<SettingsRow, AppError> {
    sqlx::query_as::<_, SettingsRow>(
        "SELECT registration,oidc_enabled,oidc_issuer,oidc_client_id,oidc_client_secret,
                conversation_retention_days,attachment_max_mb,publisher_token_hash,version
         FROM admin_settings WHERE singleton=1",
    )
    .fetch_one(pool)
    .await
    .map_err(AppError::from)
}

fn settings_response(row: SettingsRow) -> SettingsResponse {
    SettingsResponse {
        registration: row.registration,
        oidc: OidcSettings {
            enabled: row.oidc_enabled,
            issuer: row.oidc_issuer,
            client_id: row.oidc_client_id,
            client_secret_configured: !row.oidc_client_secret.is_empty(),
        },
        conversation_retention_days: row.conversation_retention_days,
        attachment_max_mb: row.attachment_max_mb,
        news: NewsSettings {
            publisher_token_configured: !row.publisher_token_hash.is_empty()
                || std::env::var("ORIALIS_NEWS_PUBLISHER_TOKEN")
                    .ok()
                    .is_some_and(|value| !value.is_empty()),
        },
        version: row.version,
    }
}

async fn get_settings(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<SettingsResponse>, AppError> {
    auth::require_admin(&headers, &state).await?;
    Ok(Json(settings_response(settings_row(&state.pool).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    registration: Option<String>,
    oidc: Option<OidcPatch>,
    conversation_retention_days: Option<i64>,
    attachment_max_mb: Option<i64>,
    base_version: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OidcPatch {
    enabled: Option<bool>,
    issuer: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
}

async fn update_settings(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(input): Json<SettingsPatch>,
) -> Result<Json<SettingsResponse>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let current = settings_row(&state.pool).await?;
    if current.version != input.base_version {
        return Err(AppError::Conflict("settings version changed".into()));
    }
    let registration = input.registration.unwrap_or(current.registration);
    if !matches!(registration.as_str(), "open" | "invite" | "closed") {
        return Err(AppError::BadRequest("invalid registration mode".into()));
    }
    let oidc = input.oidc;
    let oidc_enabled = oidc
        .as_ref()
        .and_then(|value| value.enabled)
        .unwrap_or(current.oidc_enabled);
    let oidc_issuer = oidc
        .as_ref()
        .and_then(|value| value.issuer.clone())
        .unwrap_or(current.oidc_issuer);
    let oidc_client_id = oidc
        .as_ref()
        .and_then(|value| value.client_id.clone())
        .unwrap_or(current.oidc_client_id);
    let oidc_secret = oidc
        .as_ref()
        .and_then(|value| value.client_secret.as_deref())
        .filter(|secret| !secret.is_empty())
        .map(str::to_owned)
        .unwrap_or(current.oidc_client_secret);
    let retention = input
        .conversation_retention_days
        .unwrap_or(current.conversation_retention_days);
    let attachment_mb = input.attachment_max_mb.unwrap_or(current.attachment_max_mb);
    if !(1..=3650).contains(&retention) || !(1..=2048).contains(&attachment_mb) {
        return Err(AppError::BadRequest("setting value out of range".into()));
    }
    let updated = sqlx::query(
        "UPDATE admin_settings
         SET registration=?,oidc_enabled=?,oidc_issuer=?,oidc_client_id=?,oidc_client_secret=?,
             conversation_retention_days=?,attachment_max_mb=?,updated_at=?,version=version+1
         WHERE singleton=1 AND version=?",
    )
    .bind(&registration)
    .bind(oidc_enabled)
    .bind(&oidc_issuer)
    .bind(&oidc_client_id)
    .bind(&oidc_secret)
    .bind(retention)
    .bind(attachment_mb)
    .bind(now())
    .bind(input.base_version)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::Conflict("settings version changed".into()));
    }
    audit(
        &state.pool,
        &actor,
        "settings.update",
        "settings",
        "1",
        format!("registration={registration}"),
    )
    .await?;
    Ok(Json(settings_response(settings_row(&state.pool).await?)))
}

async fn rotate_publisher_token(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, AppError> {
    let actor = auth::require_admin(&headers, &state).await?;
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let hint = format!("…{}", &token[token.len().saturating_sub(4)..]);
    sqlx::query(
        "UPDATE admin_settings SET publisher_token_hash=?,publisher_token_hint=?,publisher_user_id=?,updated_at=?,version=version+1 WHERE singleton=1",
    )
    .bind(auth::hash_token(&token))
    .bind(&hint)
    .bind(&actor.user_id)
    .bind(now())
    .execute(&state.pool)
    .await?;
    audit(
        &state.pool,
        &actor,
        "settings.publisher_token_rotate",
        "settings",
        "1",
        "publisher token rotated",
    )
    .await?;
    Ok(Json(json!({"token": token})))
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct AuditEntry {
    id: String,
    at: String,
    actor_id: Option<String>,
    actor_name: String,
    action: String,
    target_type: String,
    target_id: String,
    summary: String,
}

#[derive(Deserialize)]
struct AuditQuery {
    actor: Option<String>,
    action: Option<String>,
    before: Option<String>,
    limit: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditList {
    items: Vec<AuditEntry>,
    next_cursor: Option<String>,
    has_more: bool,
}

async fn list_audit(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<AuditQuery>,
) -> Result<Json<AuditList>, AppError> {
    auth::require_admin(&headers, &state).await?;
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let actor = query.actor.unwrap_or_default();
    let action = query.action.unwrap_or_default();
    let rows = sqlx::query_as::<_, AuditEntry>(
        "SELECT id,at,actor_id,actor_name,action,target_type,target_id,summary FROM admin_audit
         WHERE (?='' OR actor_name=? OR actor_id=?)
           AND (?='' OR action LIKE ?)
           AND (? IS NULL OR (at,id) < (SELECT at,id FROM admin_audit WHERE id=?))
         ORDER BY at DESC,id DESC LIMIT ?",
    )
    .bind(&actor)
    .bind(&actor)
    .bind(&actor)
    .bind(&action)
    .bind(format!("%{action}%"))
    .bind(&query.before)
    .bind(&query.before)
    .bind(limit + 1)
    .fetch_all(&state.pool)
    .await?;
    let has_more = rows.len() > limit as usize;
    let mut items = rows;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = has_more
        .then(|| items.last().map(|item| item.id.clone()))
        .flatten();
    Ok(Json(AuditList {
        items,
        next_cursor,
        has_more,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcement_validation_bounds() {
        let valid = AnnouncementInput {
            id: None,
            title: "维护".into(),
            body: "今晚维护".into(),
            level: Some("warning".into()),
            starts_at: Some("2026-12-04T00:00:00Z".into()),
            ends_at: Some("2026-12-05T00:00:00Z".into()),
            published: Some(true),
        };
        assert!(validate_announcement(&valid).is_ok());
        let mut invalid = valid;
        invalid.level = Some("critical".into());
        assert!(validate_announcement(&invalid).is_err());
    }
}

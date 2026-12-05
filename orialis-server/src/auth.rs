use super::{config, new_id, now, AppError, AppState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::{Duration, Utc};
use scrypt::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Scrypt,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(crate) static AUTH_HASH_ADMISSION: Semaphore = Semaphore::const_new(4);

#[derive(Deserialize)]
pub(crate) struct Credentials {
    username: String,
    password: String,
}

#[derive(Serialize)]
pub(crate) struct SessionResponse {
    #[serde(rename = "userId")]
    user_id: String,
    username: String,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    role: String,
    #[serde(rename = "workspaceId")]
    workspace_id: String,
    #[serde(rename = "accessToken")]
    access_token: String,
    #[serde(rename = "expiresAt")]
    expires_at: String,
}

#[derive(Debug, Clone)]
pub(crate) struct Principal {
    pub(crate) user_id: String,
    pub(crate) username: String,
    pub(crate) display_name: Option<String>,
    pub(crate) role: String,
}

#[derive(sqlx::FromRow)]
struct PrincipalRow {
    id: String,
    username: String,
    display_name: Option<String>,
    role: String,
}

pub(crate) fn hash_token(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

pub(crate) fn validate_credentials(username: &str, password: &str) -> Result<(), AppError> {
    if !(3..=32).contains(&username.chars().count()) {
        return Err(AppError::BadRequest(
            "username must be 3-32 characters".into(),
        ));
    }
    if !(8..=128).contains(&password.chars().count()) {
        return Err(AppError::BadRequest(
            "password must be 8-128 characters".into(),
        ));
    }
    Ok(())
}

pub(crate) fn password_hash(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Scrypt
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| AppError::BadRequest("password could not be hashed".into()))
}

pub(crate) fn verify_password(password: &str, encoded: &str) -> bool {
    PasswordHash::new(encoded)
        .ok()
        .map(|parsed| Scrypt.verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

pub(crate) async fn password_hash_blocking(password: String) -> Result<String, AppError> {
    let permit = AUTH_HASH_ADMISSION
        .try_acquire()
        .map_err(|_| AppError::ServiceUnavailable("authentication capacity is busy".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        password_hash(&password)
    })
    .await
    .map_err(|_| {
        AppError::ServiceUnavailable("authentication work could not be completed".into())
    })?
}

pub(crate) async fn verify_password_blocking(
    password: String,
    encoded: String,
) -> Result<bool, AppError> {
    let permit = AUTH_HASH_ADMISSION
        .try_acquire()
        .map_err(|_| AppError::ServiceUnavailable("authentication capacity is busy".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify_password(&password, &encoded)
    })
    .await
    .map_err(|_| AppError::ServiceUnavailable("authentication work could not be completed".into()))
}

pub(crate) async fn authenticated_user(
    headers: &HeaderMap,
    pool: &SqlitePool,
) -> Result<String, AppError> {
    Ok(authenticated_principal(headers, pool).await?.user_id)
}

pub(crate) async fn authenticated_principal(
    headers: &HeaderMap,
    pool: &SqlitePool,
) -> Result<Principal, AppError> {
    if headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Node "))
    {
        let (owner, _) = crate::node_control::agent_node_identity(headers, pool).await?;
        return load_principal(pool, &owner).await;
    }
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Session "))
        .or_else(|| {
            headers
                .get("cookie")
                .and_then(|value| value.to_str().ok())
                .and_then(|cookie| {
                    cookie
                        .split(';')
                        .find_map(|item| item.trim().strip_prefix("orialis_session="))
                })
        });
    if let Some(token) = token {
        let row = sqlx::query_as::<_, (String, String, Option<String>, String, String)>(
            "SELECT u.id,u.username,u.display_name,u.role,s.created_at
             FROM user_sessions s JOIN users u ON u.id=s.user_id
             WHERE s.token_hash = ? AND s.revoked_at IS NULL AND s.expires_at > ?
               AND u.status = 'active'",
        )
        .bind(hash_token(token))
        .bind(now())
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::Unauthorized)?;
        if !identity_credential_allowed(pool, &row.0, &row.4).await {
            return Err(AppError::Unauthorized);
        }
        return Ok(Principal {
            user_id: row.0,
            username: row.1,
            display_name: row.2,
            role: row.3,
        });
    }
    if let Some(token) = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .and_then(|(scheme, token)| scheme.eq_ignore_ascii_case("bearer").then_some(token))
        .filter(|token| !token.is_empty())
    {
        let principal = sqlx::query_as::<_, PrincipalRow>(
            "SELECT u.id,u.username,u.display_name,u.role
             FROM mcp_tokens t JOIN users u ON u.id=t.user_id
             WHERE t.token_hash=? AND t.revoked_at IS NULL
               AND (t.expires_at IS NULL OR t.expires_at > ?)
               AND u.status='active'",
        )
        .bind(hash_token(token))
        .bind(now())
        .fetch_optional(pool)
        .await?;
        if let Some(principal) = principal {
            if !identity_enabled(pool, &principal.id).await {
                return Err(AppError::Unauthorized);
            }
            sqlx::query("UPDATE mcp_tokens SET last_used_at=? WHERE token_hash=?")
                .bind(now())
                .bind(hash_token(token))
                .execute(pool)
                .await?;
            return Ok(principal.into());
        }
    }
    if let Some(token) = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token)
        .filter(|token| !token.is_empty())
    {
        let bootstrap = std::env::var("ORIALIS_MCP_BOOTSTRAP_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if bootstrap.as_deref() == Some(token) {
            let admin = sqlx::query_as::<_, PrincipalRow>(
                "SELECT id,username,display_name,role FROM users
                 WHERE role='admin' AND status='active' ORDER BY created_at,id LIMIT 1",
            )
            .fetch_optional(pool)
            .await?
            .ok_or(AppError::Unauthorized)?;
            if !identity_enabled(pool, &admin.id).await {
                return Err(AppError::Unauthorized);
            }
            return Ok(admin.into());
        }
    }
    if identity_status_path().is_some() || !config::development_device_auth_enabled() {
        return Err(AppError::Unauthorized);
    }
    let device_id = headers
        .get("x-orialis-device-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(AppError::Unauthorized)?;
    let digest = format!("{:x}", Sha256::digest(device_id.as_bytes()));
    let username = format!("device_{}", &digest[..24]);
    if let Some(user_id) =
        sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE username=? AND status='active'")
            .bind(&username)
            .fetch_optional(pool)
            .await?
    {
        return load_principal(pool, &user_id).await;
    }
    let user_id = new_id();
    sqlx::query(
        "INSERT OR IGNORE INTO users (id,username,password_hash,created_at,updated_at)
         VALUES (?,?,?,?,?)",
    )
    .bind(&user_id)
    .bind(&username)
    .bind("device-auth-only")
    .bind(now())
    .bind(now())
    .execute(pool)
    .await?;
    let user_id = sqlx::query_scalar::<_, String>(
        "SELECT id FROM users WHERE username=? AND status='active'",
    )
    .bind(username)
    .fetch_one(pool)
    .await
    .map_err(AppError::from)?;
    load_principal(pool, &user_id).await
}

async fn load_principal(pool: &SqlitePool, user_id: &str) -> Result<Principal, AppError> {
    sqlx::query_as::<_, PrincipalRow>(
        "SELECT id,username,display_name,role FROM users WHERE id=? AND status='active'",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .map(Principal::from)
    .ok_or(AppError::Unauthorized)
}

impl From<PrincipalRow> for Principal {
    fn from(row: PrincipalRow) -> Self {
        Self {
            user_id: row.id,
            username: row.username,
            display_name: row.display_name,
            role: row.role,
        }
    }
}

pub(crate) async fn require_admin(
    headers: &HeaderMap,
    state: &AppState,
) -> Result<Principal, AppError> {
    let principal = authenticated_principal(headers, &state.pool).await?;
    if principal.role != "admin" {
        return Err(AppError::Forbidden("administrator access required".into()));
    }
    Ok(principal)
}

/// Accept the configured Agent token for HTTP attachment operations. The
/// WebSocket uses the same token, but upload/download also need an owner so
/// an Agent cannot access another user's files.
pub(crate) async fn authenticated_user_or_agent(
    headers: &HeaderMap,
    state: &AppState,
) -> Result<String, AppError> {
    if let Ok(principal) = authenticated_principal(headers, &state.pool).await {
        return Ok(principal.user_id);
    }
    let valid_agent_token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .is_some_and(|(scheme, token)| {
            scheme.eq_ignore_ascii_case("bearer")
                && state.agent_device_token.as_deref() == Some(token)
                && !token.is_empty()
        });
    if !valid_agent_token {
        return Err(AppError::Unauthorized);
    }
    if let Some(user_id) = state.agent_user_id.as_deref() {
        if !user_is_active(&state.pool, user_id).await
            || !identity_credential_allowed(&state.pool, user_id, "1970-01-01T00:00:00Z").await
        {
            return Err(AppError::Unauthorized);
        }
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active')",
        )
        .bind(user_id)
        .fetch_one(&state.pool)
        .await?;
        return (exists != 0)
            .then(|| user_id.to_owned())
            .ok_or(AppError::Unauthorized);
    }
    let users =
        sqlx::query_scalar::<_, String>("SELECT id FROM users ORDER BY created_at,id LIMIT 2")
            .fetch_all(&state.pool)
            .await?;
    if users.len() == 1
        && user_is_active(&state.pool, &users[0]).await
        && identity_credential_allowed(&state.pool, &users[0], "1970-01-01T00:00:00Z").await
    {
        Ok(users[0].clone())
    } else {
        Err(AppError::Unauthorized)
    }
}

pub(crate) async fn register(
    State(state): State<Arc<AppState>>,
    Json(input): Json<Credentials>,
) -> Result<(StatusCode, Json<SessionResponse>), AppError> {
    if identity_status_path().is_some() {
        return Err(AppError::Unauthorized);
    }
    validate_credentials(&input.username, &input.password)?;
    let registration = sqlx::query_scalar::<_, String>(
        "SELECT registration FROM admin_settings WHERE singleton=1",
    )
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or_else(|| "open".into());
    if registration == "closed" {
        return Err(AppError::Forbidden("registration is closed".into()));
    }
    let is_first = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await?
        == 0;
    let role = if is_first { "admin" } else { "user" };
    let id = new_id();
    let timestamp = now();
    let result = sqlx::query(
        "INSERT INTO users (id,username,password_hash,role,created_at,updated_at)
         VALUES (?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.username.trim())
    .bind(password_hash_blocking(input.password.clone()).await?)
    .bind(role)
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
    Ok((
        StatusCode::CREATED,
        Json(create_session(&state.pool, &id).await?),
    ))
}

pub(crate) async fn login(
    State(state): State<Arc<AppState>>,
    Json(input): Json<Credentials>,
) -> Result<Json<SessionResponse>, AppError> {
    if identity_status_path().is_some() {
        return Err(AppError::Unauthorized);
    }
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT id,password_hash FROM users WHERE username = ? AND status='active'",
    )
    .bind(input.username.trim())
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    if !verify_password_blocking(input.password, row.1).await? {
        return Err(AppError::Unauthorized);
    }
    Ok(Json(create_session(&state.pool, &row.0).await?))
}

pub(crate) async fn create_session(
    pool: &SqlitePool,
    user_id: &str,
) -> Result<SessionResponse, AppError> {
    if !identity_enabled(pool, user_id).await {
        return Err(AppError::Unauthorized);
    }
    let row = sqlx::query_as::<_, PrincipalRow>(
        "SELECT id,username,display_name,role FROM users WHERE id=? AND status='active'",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    let workspace_id: String = sqlx::query_scalar("SELECT w.id FROM workspaces w JOIN users u ON u.id=w.owner_user_id WHERE u.id=? AND u.status='active'")
        .bind(user_id).fetch_optional(pool).await?.ok_or(AppError::Unauthorized)?;
    let token = format!("{}{}", Uuid::now_v7().simple(), Uuid::new_v4().simple());
    let expires_at = (Utc::now() + Duration::days(30)).to_rfc3339();
    sqlx::query(
        "INSERT INTO user_sessions
         (id,user_id,token_hash,expires_at,created_at,updated_at)
         VALUES (?,?,?,?,?,?)",
    )
    .bind(new_id())
    .bind(user_id)
    .bind(hash_token(&token))
    .bind(&expires_at)
    .bind(now())
    .bind(now())
    .execute(pool)
    .await?;
    Ok(SessionResponse {
        user_id: user_id.into(),
        username: row.username,
        display_name: row.display_name,
        role: row.role,
        workspace_id,
        access_token: token,
        expires_at,
    })
}

pub(crate) async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Session "))
        .ok_or(AppError::Unauthorized)?;
    sqlx::query("UPDATE user_sessions SET revoked_at=?,updated_at=? WHERE token_hash=?")
        .bind(now())
        .bind(now())
        .bind(hash_token(token))
        .execute(&state.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn current_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let principal = match authenticated_principal(&headers, &state.pool).await {
        Ok(principal) => principal,
        Err(error) => {
            if matches!(&error, AppError::Unauthorized) {
                let user_id = authenticated_user_or_agent(&headers, &state).await?;
                load_principal(&state.pool, &user_id).await?
            } else {
                return Err(error);
            }
        }
    };
    let workspace_id: String = sqlx::query_scalar(
        "SELECT w.id FROM workspaces w JOIN users u ON u.id=w.owner_user_id WHERE u.id=? AND u.status='active'",
    )
    .bind(&principal.user_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    Ok(Json(serde_json::json!({
        "userId": principal.user_id,
        "username": principal.username,
        "displayName": principal.display_name,
        "role": principal.role,
        "workspaceId": workspace_id,
        "status": "active",
    })))
}

/// Recheck long-lived connections before processing or delivering user data.
pub(crate) async fn user_is_active(pool: &SqlitePool, user_id: &str) -> bool {
    identity_enabled(pool, user_id).await
        && sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active')",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await
        .map(|value| value != 0)
        .unwrap_or(false)
}

#[cfg(test)]
mod node_identity_tests {
    use super::*;
    #[tokio::test]
    async fn paired_credentials_bind_two_owners_and_revoke_without_reassignment() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        for (user, device, token) in [("alice", "node-a", "token-a"), ("bob", "node-b", "token-b")]
        {
            sqlx::query("INSERT INTO users(id,username,password_hash) VALUES (?,?, 'test')")
                .bind(user)
                .bind(user)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO nodes(device_id,account_id,display_name,platform,node_version,credential_hash,created_at) VALUES (?,?,?,'linux','1',?,?)")
                .bind(device).bind(user).bind(device).bind(hash_token(token)).bind(now()).execute(&pool).await.unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("authorization", format!("Node {token}").parse().unwrap());
            assert_eq!(authenticated_user(&headers, &pool).await.unwrap(), user);
            assert_eq!(
                crate::node_control::agent_node_identity(&headers, &pool)
                    .await
                    .unwrap(),
                (user.into(), device.into())
            );
        }
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Node token-a".parse().unwrap());
        sqlx::query("UPDATE nodes SET revoked_at=? WHERE device_id='node-a'")
            .bind(now())
            .execute(&pool)
            .await
            .unwrap();
        assert!(authenticated_user(&headers, &pool).await.is_err());
        headers.insert("authorization", "Node token-b".parse().unwrap());
        assert_eq!(authenticated_user(&headers, &pool).await.unwrap(), "bob");
        sqlx::query("UPDATE users SET status='suspended' WHERE id='bob'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(authenticated_user(&headers, &pool).await.is_err());
    }
}

fn identity_status_path() -> Option<String> {
    std::env::var("ORIALIS_IDENTITY_STATUS_FILE")
        .ok()
        .filter(|v| !v.is_empty())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentitySnapshot {
    version: u32,
    issuer: String,
    generated_at: chrono::DateTime<Utc>,
    expires_at: chrono::DateTime<Utc>,
    users: std::collections::HashMap<String, IdentityStatus>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityStatus {
    enabled: bool,
    revoked_before: Option<chrono::DateTime<Utc>>,
}
impl IdentitySnapshot {
    fn current(&self) -> bool {
        let timestamp = Utc::now();
        self.version == 1
            && self.generated_at <= timestamp
            && self.expires_at > timestamp
            && self.expires_at > self.generated_at
    }
    fn allows(&self, issuer: &str, subject: &str, issued_at: Option<&str>) -> bool {
        if !self.current() || self.issuer != issuer {
            return false;
        }
        let Some(status) = self.users.get(subject) else {
            return false;
        };
        if !status.enabled {
            return false;
        }
        match (status.revoked_before, issued_at) {
            (Some(cutoff), Some(issued_at)) => {
                chrono::DateTime::parse_from_rfc3339(issued_at).is_ok_and(|issued| issued > cutoff)
            }
            _ => true,
        }
    }
}

async fn read_identity_snapshot(path: &std::path::Path) -> Option<IdentitySnapshot> {
    if !path.is_absolute() {
        return None;
    }
    if tokio::fs::symlink_metadata(path)
        .await
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    let file = tokio::fs::File::open(path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    if !metadata.is_file() || metadata.len() > 4 * 1024 * 1024 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return None;
        }
    }
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    file.take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

async fn identity_allowed<'c>(
    executor: impl sqlx::Executor<'c, Database = sqlx::Sqlite>,
    user_id: &str,
    issued_at: Option<&str>,
) -> bool {
    let Some(path) = identity_status_path() else {
        return true;
    };
    let Some(snapshot) = read_identity_snapshot(std::path::Path::new(&path)).await else {
        return false;
    };
    let Ok(identities) = sqlx::query_as::<_, (String, String)>(
        "SELECT issuer,subject FROM oidc_identities WHERE user_id=?",
    )
    .bind(user_id)
    .fetch_all(executor)
    .await
    else {
        return false;
    };
    identities
        .iter()
        .any(|(issuer, subject)| snapshot.allows(issuer, subject, issued_at))
}
async fn identity_enabled(pool: &SqlitePool, user_id: &str) -> bool {
    identity_allowed(pool, user_id, None).await
}
pub(crate) async fn identity_credential_allowed(
    pool: &SqlitePool,
    user_id: &str,
    issued_at: &str,
) -> bool {
    identity_allowed(pool, user_id, Some(issued_at)).await
}

/// Use the caller's writer transaction so disable/revoke cannot race the mutation.
pub(crate) async fn identity_credential_allowed_on_connection(
    connection: &mut sqlx::SqliteConnection,
    user_id: &str,
    issued_at: &str,
) -> bool {
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active')",
    )
    .bind(user_id)
    .fetch_one(&mut *connection)
    .await
    .map(|value| value != 0)
    .unwrap_or(false);
    active && identity_allowed(connection, user_id, Some(issued_at)).await
}

#[cfg(test)]
mod identity_status_tests {
    use super::*;
    fn snapshot() -> IdentitySnapshot {
        let timestamp = Utc::now();
        serde_json::from_value(serde_json::json!({
            "version":1,"issuer":"https://auth.jxcz.top",
            "generated_at":timestamp-chrono::Duration::seconds(1),
            "expires_at":timestamp+chrono::Duration::seconds(60),
            "users":{
                "alice":{"enabled":true,"revoked_before":timestamp-chrono::Duration::seconds(10)},
                "bob":{"enabled":false,"revoked_before":null}
            }
        }))
        .unwrap()
    }
    #[test]
    fn identity_snapshot_denies_disabled_unknown_expired_and_revoked_credentials() {
        let mut snapshot = snapshot();
        let timestamp = Utc::now();
        let recent = timestamp.to_rfc3339();
        let old = (timestamp - chrono::Duration::seconds(20)).to_rfc3339();
        assert!(snapshot.allows("https://auth.jxcz.top", "alice", Some(&recent)));
        assert!(!snapshot.allows("https://auth.jxcz.top", "alice", Some(&old)));
        assert!(!snapshot.allows("https://auth.jxcz.top", "bob", Some(&recent)));
        assert!(!snapshot.allows("https://auth.jxcz.top", "unknown", Some(&recent)));
        assert!(!snapshot.allows("https://other.example", "alice", Some(&recent)));
        assert!(snapshot.allows("https://auth.jxcz.top", "alice", None)); // new OIDC login may obtain a new session
        snapshot.expires_at = timestamp - chrono::Duration::seconds(1);
        assert!(!snapshot.allows("https://auth.jxcz.top", "alice", Some(&recent)));
        snapshot.expires_at = timestamp + chrono::Duration::seconds(60);
        snapshot.generated_at = timestamp + chrono::Duration::seconds(1);
        assert!(!snapshot.allows("https://auth.jxcz.top", "alice", Some(&recent)));
    }
}

/// The identity exporter may not have observed a subject created by this login yet.
pub(crate) async fn await_identity_login(pool: &SqlitePool, user_id: &str) -> Result<(), AppError> {
    let Some(path) = identity_status_path() else {
        return Ok(());
    };
    let identities = sqlx::query_as::<_, (String, String)>(
        "SELECT issuer,subject FROM oidc_identities WHERE user_id=?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let snapshot = read_identity_snapshot(std::path::Path::new(&path))
            .await
            .filter(IdentitySnapshot::current)
            .ok_or_else(|| AppError::ServiceUnavailable("identity status unavailable".into()))?;
        let Some((issuer, subject)) = identities
            .iter()
            .find(|(issuer, _)| issuer == &snapshot.issuer)
        else {
            return Err(AppError::Unauthorized);
        };
        if snapshot.users.contains_key(subject) {
            return if snapshot.allows(issuer, subject, None) {
                Ok(())
            } else {
                Err(AppError::Unauthorized)
            };
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(AppError::ServiceUnavailable(
                "identity initialization pending".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

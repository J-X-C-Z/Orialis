use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

// Fixtures share the real process-wide hash admission limit. Serialize fixture
// authentication so unrelated HTTP scenarios do not become overload traffic.
pub(crate) static AUTH_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn isolated_pool() -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    pool
}

async fn http(
    address: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let status = std::str::from_utf8(&response[..split])
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, response[split + 4..].to_vec())
}

fn json(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap()
}

#[tokio::test]
async fn auth_http_contract_sessions_expiry_gate_and_agent_ownership() {
    let _auth_guard = AUTH_TEST_LOCK.lock().await;
    let pool = isolated_pool().await;
    let state = Arc::new(AppState {
        metadata: metadata(VERSION, "test", "http://localhost"),
        pool: pool.clone(),
        agent: AgentRegistry::default(),
        mobile: mobile_realtime::MobileRegistry::default(),
        agent_device_token: Some("test-agent-token".into()),
        agent_user_id: None,
        public_url: "http://localhost".into(),
        upload_dir: PathBuf::from("/tmp"),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, auth_router().with_state(state))
            .await
            .unwrap()
    });

    let (status, body) = http(
        address,
        "POST",
        "/api/v1/auth/register",
        r#"{"username":"auth_user_a","password":"Password-123"}"#,
        &[],
    )
    .await;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let first = json(&body);
    let token_a = first["accessToken"].as_str().unwrap();
    assert!(!first["userId"].as_str().unwrap().is_empty());
    assert!(first["expiresAt"].as_str().is_some());

    let (status, body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("Authorization", &format!("Session {token_a}"))],
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body)["username"], "auth_user_a");

    let (status, body) = http(
        address,
        "POST",
        "/api/v1/auth/login",
        r#"{"username":"auth_user_a","password":"wrong-password"}"#,
        &[],
    )
    .await;
    assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body)["error"]["code"], "unauthorized");

    let (status, body) = http(
        address,
        "POST",
        "/api/v1/auth/login",
        r#"{"username":"auth_user_a","password":"Password-123"}"#,
        &[],
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let token_a2 = json(&body)["accessToken"].as_str().unwrap().to_owned();
    let login = json(&body);
    assert_eq!(login["userId"], first["userId"]);
    assert!(login["expiresAt"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    let (status, body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("Authorization", &format!("Session {token_a2}"))],
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body)["username"], "auth_user_a");
    let (status, _) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[
            ("Authorization", "Session invalid-session"),
            ("Cookie", &format!("orialis_session={token_a}")),
            ("X-Orialis-Device-Id", "device-a"),
        ],
    )
    .await;
    assert_eq!(
        status, 401,
        "an explicit invalid Session must not fall back to a valid cookie"
    );

    let (status, body) = http(
        address,
        "POST",
        "/api/v1/auth/register",
        r#"{"username":"auth_user_b","password":"Password-456"}"#,
        &[],
    )
    .await;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let second = json(&body);
    let token_b = second["accessToken"].as_str().unwrap();
    assert_ne!(first["userId"], second["userId"]);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT user_id FROM user_sessions WHERE token_hash=?")
            .bind(hash_token(token_a))
            .fetch_one(&pool)
            .await
            .unwrap(),
        first["userId"].as_str().unwrap()
    );
    let mut agent_headers = HeaderMap::new();
    agent_headers.insert("authorization", "Bearer test-agent-token".parse().unwrap());
    assert!(matches!(
        authenticated_user_or_agent(
            &agent_headers,
            &state_for_owner(&pool, None, "test-agent-token").await
        )
        .await,
        Err(AppError::Unauthorized)
    ));
    assert_eq!(
        authenticated_user_or_agent(
            &agent_headers,
            &state_for_owner(
                &pool,
                Some(first["userId"].as_str().unwrap()),
                "test-agent-token"
            )
            .await
        )
        .await
        .unwrap(),
        first["userId"].as_str().unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT user_id FROM user_sessions WHERE token_hash=?")
            .bind(hash_token(token_b))
            .fetch_one(&pool)
            .await
            .unwrap(),
        second["userId"].as_str().unwrap()
    );
    let (status, body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("Authorization", &format!("Session {token_b}"))],
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body)["username"], "auth_user_b");
    let nonexistent_owner = "user-does-not-exist";
    assert!(matches!(
        authenticated_user_or_agent(
            &agent_headers,
            &state_for_owner(&pool, Some(nonexistent_owner), "test-agent-token").await
        )
        .await,
        Err(AppError::Unauthorized)
    ));
    let single_user_pool = isolated_pool().await;
    let sole_user_id = "sole-agent-owner";
    sqlx::query(
        "INSERT INTO users (id,username,password_hash,created_at,updated_at) VALUES (?,?,?,?,?)",
    )
    .bind(sole_user_id)
    .bind("sole_agent_owner")
    .bind("unused-test-hash")
    .bind(now())
    .bind(now())
    .execute(&single_user_pool)
    .await
    .unwrap();
    assert_eq!(
        authenticated_user_or_agent(
            &agent_headers,
            &state_for_owner(&single_user_pool, None, "test-agent-token").await
        )
        .await
        .unwrap(),
        sole_user_id
    );
    sqlx::query("UPDATE user_sessions SET expires_at='2000-01-01T00:00:00Z' WHERE token_hash=?")
        .bind(hash_token(&token_a2))
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("Authorization", &format!("Session {token_a2}"))],
    )
    .await;
    assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));

    let (status, body) = http(
        address,
        "POST",
        "/api/v1/auth/logout",
        "",
        &[("Authorization", &format!("Session {token_a}"))],
    )
    .await;
    assert_eq!(status, 204, "{}", String::from_utf8_lossy(&body));
    let (status, body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("Authorization", &format!("Session {token_a}"))],
    )
    .await;
    assert_eq!(status, 401, "{}", String::from_utf8_lossy(&body));
    let (status, _body) = http(
        address,
        "GET",
        "/api/v1/auth/session",
        "",
        &[("X-Orialis-Device-Id", "device-a")],
    )
    .await;
    assert_eq!(
        status, 401,
        "development device auth remains gated off by default"
    );
    server.abort();
}

async fn state_for_owner(pool: &SqlitePool, owner: Option<&str>, token: &str) -> AppState {
    AppState {
        metadata: metadata(VERSION, "test", "http://localhost"),
        pool: pool.clone(),
        agent: AgentRegistry::default(),
        mobile: mobile_realtime::MobileRegistry::default(),
        agent_device_token: Some(token.into()),
        agent_user_id: owner.map(str::to_owned),
        public_url: "http://localhost".into(),
        upload_dir: PathBuf::from("/tmp"),
    }
}

#[tokio::test]
async fn authentication_hash_overload_remains_a_busy_error() {
    let _auth_guard = AUTH_TEST_LOCK.lock().await;
    let _capacity = auth::AUTH_HASH_ADMISSION.acquire_many(4).await.unwrap();
    assert!(
        matches!(auth::password_hash_blocking("Password-123".into()).await,
        Err(AppError::ServiceUnavailable(message)) if message == "authentication capacity is busy")
    );
    assert!(
        matches!(auth::verify_password_blocking("Password-123".into(), "unused".into()).await,
        Err(AppError::ServiceUnavailable(message)) if message == "authentication capacity is busy")
    );
}

#[tokio::test]
async fn personal_space_is_unique_and_disabled_user_loses_session() {
    let pool = isolated_pool().await;
    for user in ["space-a", "space-b"] {
        sqlx::query("INSERT INTO users(id,username,password_hash) VALUES (?,?, 'test')")
            .bind(user)
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
    }
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM workspaces ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(spaces.len(), 2);
    assert_ne!(spaces[0], spaces[1]);
    assert!(
        sqlx::query("INSERT INTO workspaces(id,owner_user_id) VALUES ('duplicate','space-a')")
            .execute(&pool)
            .await
            .is_err()
    );
    let session = auth::create_session(&pool, "space-a").await.unwrap();
    let value = serde_json::to_value(session).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Session {}", value["accessToken"].as_str().unwrap())
            .parse()
            .unwrap(),
    );
    assert_eq!(
        authenticated_user(&headers, &pool).await.unwrap(),
        "space-a"
    );
    sqlx::query("UPDATE users SET status='disabled' WHERE id='space-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(authenticated_user(&headers, &pool).await.is_err());
    assert!(auth::create_session(&pool, "space-a").await.is_err());
}

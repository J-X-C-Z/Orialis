use super::*;
use axum::{
    response::IntoResponse,
    routing::{get, patch, post},
    Json,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct TestServer {
    pool: SqlitePool,
    address: std::net::SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn new() -> Self {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(AppState {
            metadata: metadata(VERSION, "test", format!("http://{address}")),
            pool: pool.clone(),
            agent: AgentRegistry::default(),
            mobile: mobile_realtime::MobileRegistry::default(),
            agent_device_token: None,
            agent_user_id: None,
            public_url: format!("http://{address}"),
            upload_dir: std::env::temp_dir().join(format!("orialis-mcp-{}", new_id())),
        });
        let app = Router::new()
            .merge(auth_router())
            .merge(admin::router())
            .merge(mcp::router())
            .route("/api/v1/tasks", get(list_tasks).post(create_task))
            .route("/api/v1/tasks/{id}", patch(update_task).delete(delete_task))
            .with_state(state);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            pool,
            address,
            task,
        }
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: &str,
        headers: &[(&str, &str)],
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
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

    async fn register(&self, username: &str) -> Value {
        let body = format!(r#"{{"username":"{username}","password":"Password-123"}}"#);
        let (status, body) = self
            .request("POST", "/api/v1/auth/register", &body, &[])
            .await;
        assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }

    async fn rpc(&self, token: &str, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let authorization = format!("Bearer {token}");
        let (status, body) = self
            .request(
                "POST",
                "/mcp",
                &body,
                &[
                    ("Authorization", &authorization),
                    ("Accept", "application/json, text/event-stream"),
                    ("MCP-Protocol-Version", "2025-11-25"),
                ],
            )
            .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock_hub(Json(message): Json<Value>) -> impl IntoResponse {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let result = if message["method"] == "tools/call" {
        json!({
            "content":[{"type":"text","text":"mock hub result"}],
            "structuredContent":{"items":[{"id":"conversation-1"}]},
            "isError": false
        })
    } else {
        json!({
            "protocolVersion":"2025-11-25",
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"mock-hub","version":"1"}
        })
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[tokio::test]
async fn mcp_http_lists_agent_tools_calls_domain_and_hub_and_enforces_auth() {
    let _guard = crate::auth_tests::AUTH_TEST_LOCK.lock().await;
    let server = TestServer::new().await;
    let admin = server.register("mcp_admin").await;
    let session = admin["accessToken"].as_str().unwrap();
    let body = r#"{"label":"test"}"#;
    let authorization = format!("Session {session}");
    let (status, body) = server
        .request(
            "POST",
            "/api/v1/mcp/tokens",
            body,
            &[("Authorization", &authorization)],
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let token: Value = serde_json::from_slice(&body).unwrap();
    let mcp_token = token["token"].as_str().unwrap();

    let unauthorized = server
        .request(
            "POST",
            "/mcp",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &[("Accept", "application/json, text/event-stream")],
        )
        .await;
    assert_eq!(unauthorized.0, 401);

    let initialize = server
        .rpc(
            mcp_token,
            "initialize",
            json!({"protocolVersion":"2025-11-25"}),
        )
        .await;
    assert_eq!(initialize["result"]["protocolVersion"], "2025-11-25");

    let tools = server.rpc(mcp_token, "tools/list", json!({})).await;
    let names = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"list_tasks"));
    assert!(names.contains(&"message_hub_search_messages"));
    assert!(names.contains(&"admin_overview"));
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("message_hub_"))
            .count(),
        4
    );

    let task_body = r#"{"id":"task-mcp","title":"MCP task"}"#;
    let (status, _) = server
        .request(
            "POST",
            "/api/v1/tasks",
            task_body,
            &[("Authorization", &authorization)],
        )
        .await;
    assert_eq!(status, 201);
    let listed = server
        .rpc(
            mcp_token,
            "tools/call",
            json!({"name":"list_tasks","arguments":{"limit":10}}),
        )
        .await;
    assert_eq!(listed["result"]["isError"], false);
    assert_eq!(
        listed["result"]["structuredContent"]["result"]["items"][0]["title"], "MCP task",
        "listed={listed}"
    );

    let resource = server
        .rpc(
            mcp_token,
            "resources/read",
            json!({"uri":"orialis://tasks"}),
        )
        .await;
    assert_eq!(
        resource["result"]["contents"][0]["mimeType"],
        "application/json"
    );

    let hub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_address = hub_listener.local_addr().unwrap();
    let hub_task = tokio::spawn(async move {
        axum::serve(hub_listener, Router::new().route("/mcp", post(mock_hub)))
            .await
            .unwrap()
    });
    std::env::set_var(
        "ORIALIS_MESSAGE_HUB_URL",
        format!("http://{hub_address}/mcp"),
    );
    let hub = server
        .rpc(
            mcp_token,
            "tools/call",
            json!({"name":"message_hub_list_conversations","arguments":{"platform":"wechat"}}),
        )
        .await;
    assert_eq!(hub["result"]["isError"], false);
    assert_eq!(
        hub["result"]["structuredContent"]["items"][0]["id"],
        "conversation-1"
    );

    let admin_overview = server
        .rpc(
            mcp_token,
            "tools/call",
            json!({"name":"admin_overview","arguments":{}}),
        )
        .await;
    assert_eq!(admin_overview["result"]["isError"], false);
    assert_eq!(
        admin_overview["result"]["structuredContent"]["users"]["total"],
        1
    );

    let normal = server.register("mcp_user").await;
    let normal_session = normal["accessToken"].as_str().unwrap();
    let (status, body) = server
        .request(
            "POST",
            "/api/v1/mcp/tokens",
            r#"{"label":"normal"}"#,
            &[("Authorization", &format!("Session {normal_session}"))],
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let normal_token: Value = serde_json::from_slice(&body).unwrap();
    let normal_token = normal_token["token"].as_str().unwrap();
    let denied = server
        .rpc(
            normal_token,
            "tools/call",
            json!({"name":"message_hub_list_conversations","arguments":{"platform":"wechat"}}),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true);
    let (status, _) = server
        .request(
            "PUT",
            "/api/v1/mcp/hub-policies",
            &format!(
                r#"{{"userId":"{}","platform":"wechat","accountId":"","permission":"read"}}"#,
                normal["userId"].as_str().unwrap()
            ),
            &[("Authorization", &authorization)],
        )
        .await;
    assert_eq!(status, 200);
    let allowed = server
        .rpc(
            normal_token,
            "tools/call",
            json!({"name":"message_hub_list_conversations","arguments":{"platform":"wechat"}}),
        )
        .await;
    assert_eq!(allowed["result"]["isError"], false);
    std::env::remove_var("ORIALIS_MESSAGE_HUB_URL");
    hub_task.abort();

    let metadata = server
        .request("GET", "/.well-known/oauth-authorization-server", "", &[])
        .await;
    assert_eq!(metadata.0, 200);
    let metadata: Value = serde_json::from_slice(&metadata.1).unwrap();
    assert_eq!(metadata["code_challenge_methods_supported"][0], "S256");

    let registration =
        r#"{"client_name":"test-client","redirect_uris":["http://localhost:9999/callback"]}"#;
    let (status, body) = server
        .request("POST", "/api/v1/mcp/oauth/register", registration, &[])
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let client: Value = serde_json::from_slice(&body).unwrap();
    assert!(client["client_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
}

/// Sends one raw HTTP request and returns (status, response head, body).
async fn raw_request(
    server: &TestServer,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head.to_owned(), body.to_owned())
}

#[tokio::test]
async fn authorize_page_uses_unified_sign_in_and_confirms_once() {
    let server = TestServer::new().await;
    let redirect = "http://localhost:9999/callback";
    let (_, body) = server
        .request(
            "POST",
            "/api/v1/mcp/oauth/register",
            &format!(r#"{{"client_name":"t","redirect_uris":["{redirect}"]}}"#),
            &[],
        )
        .await;
    let client: Value = serde_json::from_slice(&body).unwrap();
    let client_id = client["client_id"].as_str().unwrap();
    let challenge = "a".repeat(43);
    let query = format!(
        "response_type=code&client_id={client_id}&redirect_uri=http%3A%2F%2Flocalhost%3A9999%2Fcallback&code_challenge={challenge}&code_challenge_method=S256&state=xyz"
    );
    let path = format!("/api/v1/mcp/oauth/authorize?{query}");

    // Signed out: the unified sign-in is offered first, the token form is the fallback.
    let (status, _, page) = raw_request(&server, "GET", &path, &[], "").await;
    assert_eq!(status, 200);
    assert!(page.contains("使用统一账号登录"));
    assert!(page.contains("MCP token"));

    sqlx::query("INSERT INTO users(id,username,password_hash) VALUES ('u1','alice','x')")
        .execute(&server.pool)
        .await
        .unwrap();
    let issue_code = || async {
        let code = "exchange-code-1".to_owned();
        sqlx::query("INSERT INTO oidc_exchanges(code_hash,user_id,expires_at) VALUES (?,?,?)")
            .bind(auth::hash_token(&code))
            .bind("u1")
            .bind((chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339())
            .execute(&server.pool)
            .await
            .unwrap();
        format!("orialis_mcp_exchange={code}")
    };
    let cookie = issue_code().await;

    // Back from sign-in: the page names the account and asks for confirmation; nothing issued yet.
    let (_, _, page) = raw_request(&server, "GET", &path, &[("Cookie", &cookie)], "").await;
    assert!(page.contains("alice"));
    assert!(!page.contains("使用统一账号登录"));
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oidc_exchanges")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 1);

    let form = format!("{query}&token=");
    let origin = format!("http://{}", server.address);
    let form_headers = |cookie: &'static str, origin: &'static str| {
        [
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Cookie", cookie),
            ("Origin", origin),
        ]
    };
    let cookie: &'static str = Box::leak(cookie.into_boxed_str());
    let origin: &'static str = Box::leak(origin.into_boxed_str());

    // A cross-origin confirm is refused and does not burn the code.
    let (status, _, _) = raw_request(
        &server,
        "POST",
        "/api/v1/mcp/oauth/authorize",
        &form_headers(cookie, "https://evil.example"),
        &form,
    )
    .await;
    assert_eq!(status, 403);

    let (status, head, page) = raw_request(
        &server,
        "POST",
        "/api/v1/mcp/oauth/authorize",
        &form_headers(cookie, origin),
        &form,
    )
    .await;
    assert_eq!(status, 200, "{head}");
    assert!(
        page.contains("http://localhost:9999/callback?code="),
        "{page}"
    );
    assert!(page.contains("state=xyz"));
    assert!(page.contains("location.replace"));
    assert!(!page.contains("<form"));
    let granted: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM mcp_oauth_codes WHERE user_id='u1'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
    assert_eq!(granted, 1);

    // The exchange code is single use.
    let (status, _, page) = raw_request(
        &server,
        "POST",
        "/api/v1/mcp/oauth/authorize",
        &form_headers(cookie, origin),
        &form,
    )
    .await;
    assert_eq!(status, 200);
    assert!(page.contains("登录已过期"));
}

#[test]
fn return_target_only_allows_the_authorize_endpoint() {
    use crate::mcp::oauth::return_target;
    let ok = "%2Fapi%2Fv1%2Fmcp%2Foauth%2Fauthorize%3Fa%3D1%26b%3Dx";
    assert_eq!(
        return_target(ok).as_deref(),
        Some("/api/v1/mcp/oauth/authorize?a=1&b=x")
    );
    for bad in [
        "%2F%2Fevil.example%2F",
        "https%3A%2F%2Fevil.example",
        "%2Fapi%2Fv1%2Fmcp%2Foauth%2Fauthorize%3Fa%3D1%0D%0ASet-Cookie%3Ax",
        "%2Fapi%2Fv1%2Fmcp%2Foauth%2Fauthorize%3Fa%3D1%23x",
        "%2Fother",
    ] {
        assert_eq!(return_target(bad), None, "{bad}");
    }
}

async fn mint_mcp_token(server: &TestServer, session: &str) -> String {
    let authorization = format!("Session {session}");
    let (status, body) = server
        .request(
            "POST",
            "/api/v1/mcp/tokens",
            r#"{"label":"screen"}"#,
            &[("Authorization", &authorization)],
        )
        .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let token: Value = serde_json::from_slice(&body).unwrap();
    token["token"].as_str().unwrap().to_owned()
}

async fn seed_screen_memory(server: &TestServer, user: &str, id: &str, at: &str, text: &str) {
    let record = json!({
        "id": id, "createdAt": at, "sourcePackage": "pkg", "sourceLabel": "Browser",
        "visibleText": text, "urls": [], "title": format!("capture {id}"), "notes": ""
    });
    sqlx::query("INSERT INTO screen_memories(user_id,id,record_json,created_at,version,updated_at) VALUES(?,?,?,?,1,?)")
        .bind(user).bind(id).bind(record.to_string()).bind(at).bind(at)
        .execute(&server.pool).await.unwrap();
}

#[tokio::test]
async fn screen_memory_tools_search_read_and_stay_account_scoped() {
    let _guard = crate::auth_tests::AUTH_TEST_LOCK.lock().await;
    let server = TestServer::new().await;
    let alice = server.register("screen_alice").await;
    let bob = server.register("screen_bob").await;
    let alice_id = alice["userId"].as_str().unwrap();
    let bob_id = bob["userId"].as_str().unwrap();
    seed_screen_memory(&server, alice_id, "m1", "2026-12-01T08:00:00Z", "Invoice 4821 due Friday").await;
    seed_screen_memory(&server, alice_id, "m2", "2026-12-03T09:30:00.250Z", "Train ticket to Hangzhou invoice").await;
    seed_screen_memory(&server, bob_id, "m3", "2026-12-03T09:30:00Z", "Bob private invoice").await;
    let token = mint_mcp_token(&server, alice["accessToken"].as_str().unwrap()).await;

    let tools = server.rpc(&token, "tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"search_screen_memories") && names.contains(&"get_screen_memory"));

    let call = |name: &'static str, arguments: Value| {
        let (server, token) = (&server, &token);
        async move {
            server.rpc(token, "tools/call", json!({"name": name, "arguments": arguments})).await["result"].clone()
        }
    };
    let found = call("search_screen_memories", json!({"query": "INVOICE"})).await;
    let ids: Vec<&str> = found["structuredContent"]["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["m2", "m1"], "newest first and never another account's capture");

    let both_words = call("search_screen_memories", json!({"query": "invoice hangzhou"})).await;
    assert_eq!(both_words["structuredContent"]["items"].as_array().unwrap().len(), 1);

    let ranged = call("search_screen_memories", json!({"since": "2026-12-02T00:00:00Z"})).await;
    assert_eq!(ranged["structuredContent"]["items"].as_array().unwrap().len(), 1);
    let bad_time = call("search_screen_memories", json!({"since": "yesterday"})).await;
    assert_eq!(bad_time["isError"], true);

    let read = call("get_screen_memory", json!({"id": "m1"})).await;
    assert_eq!(read["structuredContent"]["visibleText"], "Invoice 4821 due Friday");
    let foreign = call("get_screen_memory", json!({"id": "m3"})).await;
    assert_eq!(foreign["isError"], true);
}

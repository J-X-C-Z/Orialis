use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct TestServer {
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
        let state = Arc::new(AppState {
            metadata: metadata(VERSION, "test", "http://localhost"),
            pool,
            agent: AgentRegistry::default(),
            mobile: mobile_realtime::MobileRegistry::default(),
            agent_device_token: None,
            agent_user_id: None,
            public_url: "http://localhost".into(),
            upload_dir: std::env::temp_dir().join(format!("orialis-admin-{}", new_id())),
        });
        let app = Router::new()
            .merge(auth_router())
            .merge(admin::router())
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { address, task }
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

    async fn admin(
        &self,
        method: &str,
        path: &str,
        body: &str,
        token: &str,
    ) -> (u16, Value) {
        let authorization = format!("Session {token}");
        let (status, body) = self
            .request(method, path, body, &[("Authorization", &authorization)])
            .await;
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap_or(Value::Null)
        };
        (status, value)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn admin_surface_enforces_roles_and_crud_audits() {
    let _guard = crate::auth_tests::AUTH_TEST_LOCK.lock().await;
    let server = TestServer::new().await;
    let first = server.register("admin_one").await;
    assert_eq!(first["role"], "admin");
    let admin_token = first["accessToken"].as_str().unwrap().to_owned();

    let second = server.register("normal_one").await;
    assert_eq!(second["role"], "user");
    let user_token = second["accessToken"].as_str().unwrap().to_owned();

    let (status, session) = server
        .admin("GET", "/api/v1/auth/session", "", &admin_token)
        .await;
    assert_eq!(status, 200);
    assert_eq!(session["role"], "admin");
    assert_eq!(session["displayName"], Value::Null);

    let (status, _) = server
        .admin("GET", "/api/v1/admin/overview", "", &user_token)
        .await;
    assert_eq!(status, 403);
    let (status, overview) = server
        .admin("GET", "/api/v1/admin/overview", "", &admin_token)
        .await;
    assert_eq!(status, 200);
    assert_eq!(overview["users"]["total"], 2);

    let create = r#"{"id":"created-user","username":"third_user","displayName":"Third","password":"Password-456","role":"user"}"#;
    let (status, created) = server
        .admin("POST", "/api/v1/admin/users", create, &admin_token)
        .await;
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["username"], "third_user");
    assert_eq!(created["version"], 1);

    let (status, users) = server
        .admin("GET", "/api/v1/admin/users?query=third", "", &admin_token)
        .await;
    assert_eq!(status, 200);
    assert_eq!(users["items"].as_array().unwrap().len(), 1);

    let patch = r#"{"displayName":"Third Updated","role":"admin","status":"active","baseVersion":1}"#;
    let (status, updated) = server
        .admin(
            "PATCH",
            "/api/v1/admin/users/created-user",
            patch,
            &admin_token,
        )
        .await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["role"], "admin");
    assert_eq!(updated["displayName"], "Third Updated");

    let password = r#"{"password":"Password-789"}"#;
    let (status, _) = server
        .admin(
            "POST",
            "/api/v1/admin/users/created-user/password",
            password,
            &admin_token,
        )
        .await;
    assert_eq!(status, 204);

    let settings = r#"{"registration":"closed","conversationRetentionDays":14,"attachmentMaxMb":32,"baseVersion":1}"#;
    let (status, configured) = server
        .admin("PATCH", "/api/v1/admin/settings", settings, &admin_token)
        .await;
    assert_eq!(status, 200, "{configured}");
    assert_eq!(configured["registration"], "closed");
    assert_eq!(configured["conversationRetentionDays"], 14);
    assert_eq!(configured["version"], 2);
    let (status, _) = server
        .request(
            "POST",
            "/api/v1/auth/register",
            r#"{"username":"blocked_user","password":"Password-123"}"#,
            &[],
        )
        .await;
    assert_eq!(status, 403);

    let announcement = r#"{"id":"notice-1","title":"维护","body":"今晚维护","level":"warning","published":true}"#;
    let (status, created) = server
        .admin(
            "POST",
            "/api/v1/admin/announcements",
            announcement,
            &admin_token,
        )
        .await;
    assert_eq!(status, 201, "{created}");
    let (status, public) = server
        .request("GET", "/api/v1/announcements", "", &[])
        .await;
    assert_eq!(status, 200);
    let public: Value = serde_json::from_slice(&public).unwrap();
    assert_eq!(public["items"].as_array().unwrap().len(), 1);

    let (status, audit) = server
        .admin("GET", "/api/v1/admin/audit", "", &admin_token)
        .await;
    assert_eq!(status, 200);
    assert!(audit["items"].as_array().unwrap().len() >= 3);

    let (status, devices) = server
        .admin("GET", "/api/v1/admin/devices", "", &admin_token)
        .await;
    assert_eq!(status, 200);
    assert!(devices["items"].as_array().unwrap().is_empty());
}

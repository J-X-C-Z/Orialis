use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

// The same loopback HTTP + in-memory SQLite pattern as tasks_tests, with no
// filesystem fixture or production account. Both sessions are synthetic.
struct TestServer {
    address: std::net::SocketAddr,
    pool: SqlitePool,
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
        for user in ["owner", "other"] {
            sqlx::query("INSERT INTO users (id,username,password_hash) VALUES (?,?, 'test')")
                .bind(user)
                .bind(user)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO user_sessions (id,user_id,token_hash,expires_at) VALUES (?,?,?,?)",
            )
            .bind(user)
            .bind(user)
            .bind(hash_token(user))
            .bind((Utc::now() + chrono::Duration::days(1)).to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        }
        let state = Arc::new(AppState {
            metadata: metadata(VERSION, "test", "http://localhost"),
            pool: pool.clone(),
            agent: AgentRegistry::default(),
            mobile: mobile_realtime::MobileRegistry::default(),
            agent_device_token: None,
            agent_user_id: None,
            public_url: "http://localhost".into(),
            upload_dir: env::temp_dir(),
        });
        let app = Router::new()
            .route("/api/v1/projects", get(list_projects).post(create_project))
            .route(
                "/api/v1/projects/{id}",
                patch(update_project).delete(delete_project),
            )
            .route("/api/v1/projects/{id}/summary", get(project_summary))
            .route(
                "/api/v1/projects/{project_id}/milestones",
                get(list_milestones).post(create_milestone),
            )
            .route(
                "/api/v1/projects/{project_id}/milestones/{id}",
                get(get_milestone)
                    .patch(update_milestone)
                    .delete(delete_milestone),
            )
            .route("/api/v1/calendar-events", post(create_event))
            .route("/api/v1/sync/snapshot", get(sync_snapshot))
            .route("/api/v1/sync/events", get(sync_events))
            .route(
                "/api/v1/calendar-events/{id}",
                axum::routing::delete(delete_event),
            )
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            address,
            pool,
            task,
        }
    }

    async fn request(
        &self,
        user: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        key: Option<&str>,
    ) -> (u16, Value) {
        let body = body.map(|value| value.to_string()).unwrap_or_default();
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Session {user}\r\n");
        if !body.is_empty() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            ));
        }
        if let Some(key) = key {
            request.push_str(&format!("Idempotency-Key: {key}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(&body);
        let mut stream = TcpStream::connect(self.address).await.unwrap();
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
        let body = &response[split + 4..];
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into()))
        };
        (status, value)
    }

    async fn expect(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        key: Option<&str>,
        status: u16,
    ) -> Value {
        let (actual, value) = self.request("owner", method, path, body, key).await;
        assert_eq!(actual, status, "{method} {path}: {value}");
        value
    }

    async fn events(
        &self,
    ) -> Vec<(
        i64,
        String,
        String,
        i64,
        i64,
        Option<String>,
        Option<String>,
    )> {
        sqlx::query_as("SELECT cursor,entity_type,operation,entity_version,tombstone,mutation_id,payload_json FROM sync_events ORDER BY cursor")
            .fetch_all(&self.pool).await.unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn project_categories_and_status_round_trip_through_writes_snapshot_and_pull() {
    let server = TestServer::new().await;
    let legacy = server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"name":"Legacy"})),
            None,
            201,
        )
        .await;
    assert_eq!(legacy["category"], "general");
    assert_eq!(legacy["status"], "active");

    for category in [
        "course",
        "transit",
        "leisure",
        "work",
        "health",
        "life",
        "general",
        "future_category-v2",
    ] {
        let project = server.expect(
            "POST", "/api/v1/projects",
            Some(json!({"id":category,"name":category,"category":category,"status":"not_started","color":"#123456"})),
            None, 201,
        ).await;
        assert_eq!(project["category"], category);
        assert_eq!(project["status"], "not_started");
        let path = format!("/api/v1/projects/{category}");
        let patched = server
            .expect(
                "PATCH",
                &path,
                Some(json!({"baseVersion":1,"name":"Legacy client edit"})),
                None,
                200,
            )
            .await;
        assert_eq!(patched["category"], category);
        assert_eq!(patched["status"], "not_started");
        assert_eq!(patched["color"], "#123456");
        let summary = server
            .expect("GET", &format!("{path}/summary"), None, None, 200)
            .await;
        assert_eq!(summary["project"], patched);
    }
    let listed = server
        .expect(
            "GET",
            "/api/v1/projects?status=not_started",
            None,
            None,
            200,
        )
        .await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 8);
    let snapshot = server
        .expect("GET", "/api/v1/sync/snapshot", None, None, 200)
        .await;
    for project in listed["items"].as_array().unwrap() {
        assert!(snapshot["projects"].as_array().unwrap().contains(project));
    }
    let pulled = server
        .expect("GET", "/api/v1/sync/events?after=0", None, None, 200)
        .await;
    assert_eq!(pulled["nextCursor"], snapshot["cursor"]);
    for event in pulled["events"].as_array().unwrap() {
        let payload: Value = serde_json::from_str(event["payloadJson"].as_str().unwrap()).unwrap();
        let id = payload["id"].as_str().unwrap();
        assert_eq!(
            payload["category"],
            if id == legacy["id"].as_str().unwrap() {
                "general"
            } else {
                id
            }
        );
    }

    for (index, status) in ["active", "completed", "archived", "not_started"]
        .iter()
        .enumerate()
    {
        let patched = server
            .expect(
                "PATCH",
                "/api/v1/projects/future_category-v2",
                Some(json!({"baseVersion":index + 2,"status":status})),
                None,
                200,
            )
            .await;
        assert_eq!(patched["status"], *status);
        assert_eq!(patched["category"], "future_category-v2");
    }
    let cursor = server.events().await.last().unwrap().0;
    let changed = server
        .expect(
            "PATCH",
            "/api/v1/projects/future_category-v2",
            Some(json!({"baseVersion":6,"category":"course"})),
            None,
            200,
        )
        .await;
    assert_eq!(changed["category"], "course");
    assert_eq!(changed["color"], "#123456");
    let snapshot = server
        .expect("GET", "/api/v1/sync/snapshot", None, None, 200)
        .await;
    assert!(snapshot["projects"].as_array().unwrap().contains(&changed));
    let pulled = server
        .expect(
            "GET",
            &format!("/api/v1/sync/events?after={cursor}"),
            None,
            None,
            200,
        )
        .await;
    let payload: Value =
        serde_json::from_str(pulled["events"][0]["payloadJson"].as_str().unwrap()).unwrap();
    assert_eq!(payload, changed);
}

#[tokio::test]
async fn invalid_project_categories_return_400_without_writes_or_sync_events() {
    let server = TestServer::new().await;
    server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"id":"valid","name":"Valid","category":"work"})),
            None,
            201,
        )
        .await;
    let events = server.events().await;
    for category in [
        json!(null),
        json!(""),
        json!(" "),
        json!(" work"),
        json!("work "),
        json!("Work"),
        json!("1work"),
        json!("work/health"),
        json!("work\n"),
        json!("课"),
        json!("a".repeat(65)),
        json!(4),
        json!(true),
        json!([]),
        json!({}),
    ] {
        for (method, path, body) in [
            (
                "POST",
                "/api/v1/projects",
                json!({"name":"Invalid","category":category}),
            ),
            (
                "PATCH",
                "/api/v1/projects/valid",
                json!({"baseVersion":1,"category":category}),
            ),
        ] {
            let error = server.expect(method, path, Some(body), None, 400).await;
            assert_eq!(error["error"]["code"], "bad_request");
        }
    }
    for status in ["pending", "NOT_STARTED", ""] {
        server
            .expect(
                "POST",
                "/api/v1/projects",
                Some(json!({"name":"Invalid","status":status})),
                None,
                400,
            )
            .await;
        server
            .expect(
                "PATCH",
                "/api/v1/projects/valid",
                Some(json!({"baseVersion":1,"status":status})),
                None,
                400,
            )
            .await;
    }
    assert_eq!(server.events().await, events);
    let valid = server
        .expect("GET", "/api/v1/projects/valid/summary", None, None, 200)
        .await;
    assert_eq!(valid["project"]["category"], "work");
    assert_eq!(valid["project"]["version"], 1);
}

#[tokio::test]
async fn project_category_migration_preserves_legacy_rows_and_references() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let all = sqlx::migrate!("./migrations");
    let legacy = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter().filter(|m| m.version <= 22).cloned().collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    legacy.run(&pool).await.unwrap();
    sqlx::query("INSERT INTO users (id,username,password_hash) VALUES ('owner','owner','test')")
        .execute(&pool)
        .await
        .unwrap();
    for (id, status) in [
        ("p-active", "active"),
        ("p-completed", "completed"),
        ("p-archived", "archived"),
    ] {
        sqlx::query("INSERT INTO projects (id,user_id,name,goal,description,status,start_date,due,color,next_action_task_id,deleted_at,created_at,updated_at,version,manual_position) VALUES (?,'owner',?,'Goal','Description',?,'2026-01-01','2026-12-01','#123456','linked-task','2026-10-01','2026-01-01','2026-10-01',9,42)")
            .bind(id).bind(id).bind(status).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO tasks (id,user_id,title,project_id,version,manual_position,deleted_at) VALUES ('linked-task','owner','Task','p-active',4,7,'2026-10-01')").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO project_milestones (id,project_id,title,completed,completed_at,position,deleted_at,version) VALUES ('milestone','p-active','Milestone',1,'2026-09-01',3,'2026-10-01',5)").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO news_project_reports (user_id,project_key,project_id,period,report_date,report_json,source,task_id,generated_at,updated_at) VALUES ('owner','key','p-active','daily','2026-10-01','{\"keep\":true}','test','report','2026-10-01','2026-10-01')").execute(&pool).await.unwrap();
    let projects_query = "SELECT json_group_array(json_array(id,user_id,name,goal,description,status,start_date,due,color,next_action_task_id,deleted_at,created_at,updated_at,version,manual_position)) FROM (SELECT * FROM projects ORDER BY id)";
    let before: String = sqlx::query_scalar(projects_query)
        .fetch_one(&pool)
        .await
        .unwrap();
    all.run(&pool).await.unwrap();
    assert_eq!(
        before,
        sqlx::query_scalar::<_, String>(projects_query)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM projects WHERE category='general'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        3
    );
    let task: (String, i64, i64, String) = sqlx::query_as(
        "SELECT project_id,version,manual_position,deleted_at FROM tasks WHERE id='linked-task'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(task, ("p-active".into(), 4, 7, "2026-10-01".into()));
    let milestone: (String, i64, i64, String) = sqlx::query_as("SELECT project_id,version,position,deleted_at FROM project_milestones WHERE id='milestone'").fetch_one(&pool).await.unwrap();
    assert_eq!(milestone, ("p-active".into(), 5, 3, "2026-10-01".into()));
    let report: (String, String) = sqlx::query_as(
        "SELECT project_id,report_json FROM news_project_reports WHERE project_key='key'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(report, ("p-active".into(), "{\"keep\":true}".into()));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap()
        .is_empty());
    sqlx::query("UPDATE projects SET status='not_started' WHERE id='p-active'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        sqlx::query("UPDATE projects SET status='pending' WHERE id='p-active'")
            .execute(&pool)
            .await
            .is_err()
    );
    all.run(&pool).await.unwrap();
}

#[tokio::test]
async fn project_duplicate_id_keeps_its_distinct_event_and_replay_contract() {
    let server = TestServer::new().await;
    let first = server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"id":"project-1","name":" First "})),
            Some("project-a"),
            201,
        )
        .await;
    assert_eq!(first["name"], "First");
    let repeated = server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"id":"project-1","name":"Ignored"})),
            Some("project-b"),
            201,
        )
        .await;
    assert_eq!(first, repeated);
    let events = server.events().await;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].3, 1);
    assert_eq!(events[1].3, 1);
    assert_eq!(events[0].5.as_deref(), Some("project-a"));
    assert_eq!(events[1].5.as_deref(), Some("project-b"));
    assert_eq!(events[0].6, events[1].6);
    let error = server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"name":"Replay"})),
            Some("project-a"),
            409,
        )
        .await;
    assert_eq!(
        error["error"]["message"],
        "Idempotency-Key was already used"
    );
    assert_eq!(server.events().await, events);
    assert_eq!(
        server
            .request(
                "other",
                "POST",
                "/api/v1/projects",
                Some(json!({"id":"project-1","name":"Foreign"})),
                None
            )
            .await
            .0,
        404
    );
    assert_eq!(
        server
            .request("invalid", "GET", "/api/v1/projects", None, None)
            .await
            .0,
        401
    );
    assert_eq!(server.events().await, events);

    // Calendar deliberately differs: a fresh key with the same ID returns 200
    // and creates no event. This extraction must not unify these contracts.
    let calendar = json!({"id":"calendar-1","title":"Meeting","startAt":"2026-10-09T09:00:00Z","endAt":"2026-10-09T10:00:00Z"});
    let first = server
        .expect(
            "POST",
            "/api/v1/calendar-events",
            Some(calendar.clone()),
            Some("calendar-a"),
            201,
        )
        .await;
    let events = server.events().await;
    assert_eq!(
        server
            .expect(
                "POST",
                "/api/v1/calendar-events",
                Some(calendar),
                Some("calendar-b"),
                200
            )
            .await,
        first
    );
    assert_eq!(server.events().await, events);
    server
        .expect(
            "DELETE",
            "/api/v1/calendar-events/calendar-1",
            None,
            None,
            415,
        )
        .await;
    server
        .expect(
            "DELETE",
            "/api/v1/calendar-events/calendar-1",
            Some(json!({"baseVersion":0})),
            None,
            409,
        )
        .await;
    server
        .expect(
            "DELETE",
            "/api/v1/calendar-events/calendar-1",
            Some(json!({"baseVersion":1})),
            None,
            204,
        )
        .await;
}

#[tokio::test]
async fn project_and_milestone_patches_pagination_and_summary_keep_their_contract() {
    let server = TestServer::new().await;
    for id in ["project-b", "project-a"] {
        server
            .expect(
                "POST",
                "/api/v1/projects",
                Some(json!({"id":id,"name":id,"goal":"Keep","due":"2026-12-01"})),
                None,
                201,
            )
            .await;
    }
    sqlx::query("UPDATE projects SET created_at='2026-10-09T00:00:00Z'")
        .execute(&server.pool)
        .await
        .unwrap();
    let first = server
        .expect("GET", "/api/v1/projects?limit=1", None, None, 200)
        .await;
    assert_eq!(first["items"][0]["id"], "project-a");
    assert_eq!(first["hasMore"], true);
    let next = format!(
        "/api/v1/projects?limit=1&after={}",
        first["nextCursor"].as_str().unwrap()
    );
    let last = server.expect("GET", &next, None, None, 200).await;
    assert_eq!(last["items"][0]["id"], "project-b");
    assert_eq!(last["hasMore"], false);
    assert!(last["nextCursor"].is_null());
    for path in [
        "/api/v1/projects?limit=0",
        "/api/v1/projects?status=unknown",
        "/api/v1/projects?after=invalid",
    ] {
        server.expect("GET", path, None, None, 400).await;
    }
    let project = server
        .expect(
            "PATCH",
            "/api/v1/projects/project-a",
            Some(json!({"baseVersion":1,"due":null})),
            Some("project-patch"),
            200,
        )
        .await;
    assert_eq!(project["goal"], "Keep");
    assert!(project["due"].is_null());
    assert_eq!(project["version"], 2);
    let events = server.events().await;
    for (body, status) in [
        (json!({"baseVersion":1}), 409),
        (json!({"baseVersion":2,"name":null}), 400),
        (json!({"baseVersion":2,"due":"invalid"}), 400),
    ] {
        server
            .expect(
                "PATCH",
                "/api/v1/projects/project-a",
                Some(body),
                None,
                status,
            )
            .await;
    }
    assert_eq!(server.events().await, events);
    let path = "/api/v1/projects/project-a/milestones";
    let a = server
        .expect(
            "POST",
            path,
            Some(json!({"title":" A ","due":"2026-12-01","position":4})),
            None,
            201,
        )
        .await;
    let b = server
        .expect(
            "POST",
            path,
            Some(json!({"title":"B","position":4})),
            None,
            201,
        )
        .await;
    assert_eq!(a["title"], "A");
    assert_eq!(a["userId"], "owner");
    let first = server
        .expect("GET", &format!("{path}?limit=1"), None, None, 200)
        .await;
    let last = server
        .expect(
            "GET",
            &format!(
                "{path}?limit=1&after={}",
                first["nextCursor"].as_str().unwrap()
            ),
            None,
            None,
            200,
        )
        .await;
    let mut ids = [a["id"].as_str().unwrap(), b["id"].as_str().unwrap()];
    ids.sort();
    assert_eq!(first["items"][0]["id"], ids[0]);
    assert_eq!(last["items"][0]["id"], ids[1]);
    assert_eq!(last["hasMore"], false);
    let item = format!("{path}/{}", a["id"].as_str().unwrap());
    let completed = server
        .expect(
            "PATCH",
            &item,
            Some(json!({"baseVersion":1,"due":null,"completed":true})),
            Some("milestone-patch"),
            200,
        )
        .await;
    assert_eq!(completed["title"], "A");
    assert_eq!(completed["position"], 4);
    assert!(completed["due"].is_null());
    assert!(completed["completedAt"].is_string());
    assert_eq!(completed["version"], 2);
    let unchanged = server
        .expect("PATCH", &item, Some(json!({"baseVersion":2})), None, 200)
        .await;
    assert_eq!(unchanged["completedAt"], completed["completedAt"]);
    let events = server.events().await;
    server
        .expect("PATCH", &item, Some(json!({"baseVersion":2})), None, 409)
        .await;
    server
        .expect(
            "PATCH",
            &item,
            Some(json!({"baseVersion":3,"title":null})),
            None,
            400,
        )
        .await;
    server
        .expect(
            "PATCH",
            &item,
            Some(json!({"baseVersion":3,"position":-1})),
            None,
            400,
        )
        .await;
    server
        .expect("GET", &format!("{path}?after=invalid"), None, None, 400)
        .await;
    assert_eq!(
        server.request("other", "GET", &item, None, None).await.0,
        404
    );
    assert_eq!(
        server.request("other", "DELETE", &item, None, None).await.0,
        404
    );
    assert_eq!(server.events().await, events);
    sqlx::query("INSERT INTO tasks (id,user_id,title,project_id,completed,completed_at,due) VALUES ('task-done','owner','Done','project-a',1,'2026-10-09T00:00:00Z',NULL),('task-next','owner','Next','project-a',0,NULL,'2026-10-10')").execute(&server.pool).await.unwrap();
    let summary = server
        .expect("GET", "/api/v1/projects/project-a/summary", None, None, 200)
        .await;
    assert_eq!(summary["totalTasks"], 2);
    assert_eq!(summary["completedTasks"], 1);
    assert_eq!(summary["totalMilestones"], 2);
    assert_eq!(summary["completedMilestones"], 1);
    assert_eq!(summary["progress"], 50.0);
    assert_eq!(summary["nextAction"]["id"], "task-next");
    let reopened = server
        .expect(
            "PATCH",
            &item,
            Some(json!({"baseVersion":3,"completed":false})),
            None,
            200,
        )
        .await;
    assert!(reopened["completedAt"].is_null());
    // Milestone DELETE has no versioned body extractor, unlike Calendar.
    server
        .expect("DELETE", &item, None, Some("milestone-delete"), 204)
        .await;
    server.expect("GET", &item, None, None, 404).await;
    let deleted = server.events().await.pop().unwrap();
    assert_eq!(
        (deleted.1.as_str(), deleted.2.as_str(), deleted.3, deleted.4),
        ("project_milestone", "delete", 5, 1)
    );
    assert_eq!(deleted.5.as_deref(), Some("milestone-delete"));
    assert!(deleted.6.is_none());
}

#[tokio::test]
async fn project_delete_rolls_back_after_child_events_then_preserves_tombstone_order() {
    let server = TestServer::new().await;
    server
        .expect(
            "POST",
            "/api/v1/projects",
            Some(json!({"id":"cascade","name":"Cascade"})),
            None,
            201,
        )
        .await;
    for title in ["A", "B"] {
        server
            .expect(
                "POST",
                "/api/v1/projects/cascade/milestones",
                Some(json!({"title":title})),
                None,
                201,
            )
            .await;
    }
    sqlx::query("INSERT INTO tasks (id,user_id,title,project_id) VALUES ('keep-task','owner','Keep','cascade')").execute(&server.pool).await.unwrap();
    let before_events = server.events().await;
    let before_project: (i64, String, Option<String>) =
        sqlx::query_as("SELECT version,updated_at,deleted_at FROM projects WHERE id='cascade'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
    let before_children: Vec<(String, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id,version,updated_at,deleted_at FROM project_milestones ORDER BY id",
    )
    .fetch_all(&server.pool)
    .await
    .unwrap();
    // Fire only at the parent's event INSERT, after the parent and both child
    // row updates and both child events. A pre-write rejection cannot pass.
    sqlx::query("CREATE TRIGGER fail_parent_delete BEFORE INSERT ON sync_events
        WHEN NEW.entity_type='project' AND NEW.operation='delete'
        AND (SELECT COUNT(*) FROM projects WHERE id='cascade' AND deleted_at IS NOT NULL AND version=2)=1
        AND (SELECT COUNT(*) FROM project_milestones WHERE project_id='cascade' AND deleted_at IS NOT NULL AND version=2)=2
        AND (SELECT COUNT(*) FROM sync_events WHERE entity_type='project_milestone' AND operation='delete')=2
        BEGIN SELECT RAISE(ABORT, 'injected after child writes'); END")
        .execute(&server.pool).await.unwrap();
    let error = server
        .expect(
            "DELETE",
            "/api/v1/projects/cascade",
            None,
            Some("cascade-delete"),
            500,
        )
        .await;
    assert_eq!(error["error"]["code"], "database_error");
    let after_project: (i64, String, Option<String>) =
        sqlx::query_as("SELECT version,updated_at,deleted_at FROM projects WHERE id='cascade'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
    let after_children: Vec<(String, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id,version,updated_at,deleted_at FROM project_milestones ORDER BY id",
    )
    .fetch_all(&server.pool)
    .await
    .unwrap();
    assert_eq!(after_project, before_project);
    assert_eq!(after_children, before_children);
    assert_eq!(server.events().await, before_events);
    sqlx::query("DROP TRIGGER fail_parent_delete")
        .execute(&server.pool)
        .await
        .unwrap();
    // Failed mutation IDs are reusable; Project DELETE also needs no body.
    server
        .expect(
            "DELETE",
            "/api/v1/projects/cascade",
            None,
            Some("cascade-delete"),
            204,
        )
        .await;
    let parent: (i64, String, Option<String>) =
        sqlx::query_as("SELECT version,updated_at,deleted_at FROM projects WHERE id='cascade'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
    let children: Vec<(String, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id,version,updated_at,deleted_at FROM project_milestones ORDER BY id",
    )
    .fetch_all(&server.pool)
    .await
    .unwrap();
    assert_eq!(parent.0, 2);
    assert_eq!(parent.2.as_deref(), Some(parent.1.as_str()));
    assert_eq!(children.len(), before_children.len());
    for (child, before) in children.iter().zip(&before_children) {
        assert_eq!(child.0, before.0);
        assert_eq!(child.1, before.1 + 1);
        assert_eq!(child.2, parent.1);
        assert_eq!(child.3, parent.2);
    }
    let events = server.events().await;
    let deleted = &events[before_events.len()..];
    assert_eq!(deleted.len(), 3);
    for event in &deleted[..2] {
        assert_eq!(
            (event.1.as_str(), event.2.as_str(), event.3, event.4),
            ("project_milestone", "delete", 2, 1)
        );
        assert!(event.5.is_none());
        assert!(event.6.is_none());
    }
    assert_eq!(
        (
            deleted[2].1.as_str(),
            deleted[2].2.as_str(),
            deleted[2].3,
            deleted[2].4
        ),
        ("project", "delete", 2, 1)
    );
    assert_eq!(deleted[2].5.as_deref(), Some("cascade-delete"));
    assert!(deleted[2].6.is_none());
    let task: (i64, Option<String>) =
        sqlx::query_as("SELECT version,deleted_at FROM tasks WHERE id='keep-task'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
    assert_eq!(task, (1, None));
    server
        .expect("GET", "/api/v1/projects/cascade/summary", None, None, 404)
        .await;
    server
        .expect(
            "GET",
            "/api/v1/projects/cascade/milestones",
            None,
            None,
            404,
        )
        .await;
}

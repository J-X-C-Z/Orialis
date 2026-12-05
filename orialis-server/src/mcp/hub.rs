//! Minimal MCP client for the owner's local-message-hub.
//!
//! The hub is never exposed directly to remote models. Orialis authenticates
//! the MCP caller, checks the per-user hub policy and then performs one bounded
//! read-only hub tool call.

use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
};

const PROTOCOL: &str = "2025-11-25";
const MAX_HUB_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) enum HubTransport {
    Http { url: String, token: Option<String> },
    Stdio { command: String, args: Vec<String> },
}

pub(crate) fn from_env() -> Option<HubTransport> {
    if let Ok(url) = std::env::var("ORIALIS_MESSAGE_HUB_URL") {
        let url = url.trim().to_owned();
        if !url.is_empty() {
            return Some(HubTransport::Http {
                url,
                token: std::env::var("ORIALIS_MESSAGE_HUB_TOKEN")
                    .ok()
                    .filter(|value| !value.trim().is_empty()),
            });
        }
    }
    let command = std::env::var("ORIALIS_MESSAGE_HUB_COMMAND")
        .ok()?
        .trim()
        .to_owned();
    if command.is_empty() {
        return None;
    }
    let args = std::env::var("ORIALIS_MESSAGE_HUB_ARGS_JSON")
        .ok()
        .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
        .unwrap_or_default();
    Some(HubTransport::Stdio { command, args })
}

pub(crate) async fn call_tool(
    transport: &HubTransport,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    if !matches!(
        name,
        "list_conversations" | "list_messages" | "search_messages" | "list_contacts"
    ) {
        return Err("unsupported local-message-hub tool".into());
    }
    match transport {
        HubTransport::Http { url, token } => {
            http_call(url, token.as_deref(), name, arguments).await
        }
        HubTransport::Stdio { command, args } => stdio_call(command, args, name, arguments).await,
    }
}

async fn http_call(
    url: &str,
    token: Option<&str>,
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "message hub client unavailable".to_string())?;
    let initialize = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{
            "protocolVersion":PROTOCOL,
            "capabilities":{},
            "clientInfo":{"name":"orialis-server","version":env!("CARGO_PKG_VERSION")}
        }
    });
    request_http(&client, url, token, &initialize).await?;
    let initialized = json!({
        "jsonrpc":"2.0","method":"notifications/initialized","params":{}
    });
    let _ = request_http(&client, url, token, &initialized).await;
    let call = json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":name,"arguments":arguments}
    });
    let response = request_http(&client, url, token, &call).await?;
    jsonrpc_result(response)
}

async fn request_http(
    client: &reqwest::Client,
    url: &str,
    token: Option<&str>,
    body: &Value,
) -> Result<Value, String> {
    let mut request = client
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("mcp-protocol-version", PROTOCOL)
        .json(body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "message hub request failed".to_string())?;
    if !response.status().is_success() {
        return Err(format!("message hub returned HTTP {}", response.status()));
    }
    if response.status() == reqwest::StatusCode::ACCEPTED {
        return Ok(Value::Null);
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "message hub response failed".to_string())?;
    if bytes.len() > MAX_HUB_BYTES {
        return Err("message hub response exceeds 2 MiB".into());
    }
    if content_type.contains("text/event-stream") {
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Some(data) = line.strip_prefix("data:") {
                if let Ok(value) = serde_json::from_str::<Value>(data.trim()) {
                    if value.get("result").is_some() || value.get("error").is_some() {
                        return Ok(value);
                    }
                }
            }
        }
        return Err("message hub closed the SSE stream without a result".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "message hub returned invalid JSON".into())
}

async fn stdio_call(
    command: &str,
    args: &[String],
    name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let mut child = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "message hub process could not start".to_string())?;
    let result = bounded_stdio(&mut child, name, arguments).await;
    let _ = child.kill().await;
    result
}

async fn bounded_stdio(child: &mut Child, name: &str, arguments: Value) -> Result<Value, String> {
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "message hub stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "message hub stdout unavailable".to_string())?;
    let mut lines = BufReader::new(stdout).lines();
    let initialize = json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{
            "protocolVersion":PROTOCOL,
            "capabilities":{},
            "clientInfo":{"name":"orialis-server","version":env!("CARGO_PKG_VERSION")}
        }
    });
    write_line(&mut stdin, &initialize).await?;
    let init = read_json_line(&mut lines).await?;
    if init.get("error").is_some() {
        return Err("message hub initialization failed".into());
    }
    let initialized = json!({
        "jsonrpc":"2.0","method":"notifications/initialized","params":{}
    });
    write_line(&mut stdin, &initialized).await?;
    let call = json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":name,"arguments":arguments}
    });
    write_line(&mut stdin, &call).await?;
    let response = read_json_line(&mut lines).await?;
    jsonrpc_result(response)
}

async fn write_line(stdin: &mut tokio::process::ChildStdin, value: &Value) -> Result<(), String> {
    let mut line =
        serde_json::to_vec(value).map_err(|_| "message hub request invalid".to_string())?;
    line.push(b'\n');
    stdin
        .write_all(&line)
        .await
        .map_err(|_| "message hub write failed".to_string())?;
    stdin
        .flush()
        .await
        .map_err(|_| "message hub flush failed".to_string())
}

async fn read_json_line(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) -> Result<Value, String> {
    for _ in 0..32 {
        let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
            .await
            .map_err(|_| "message hub timed out".to_string())?
            .map_err(|_| "message hub read failed".to_string())?
            .ok_or_else(|| "message hub closed its stdout".to_string())?;
        if line.len() > MAX_HUB_BYTES {
            return Err("message hub line exceeds 2 MiB".into());
        }
        if let Ok(value) = serde_json::from_str::<Value>(&line) {
            return Ok(value);
        }
    }
    Err("message hub returned no JSON-RPC response".into())
}

fn jsonrpc_result(response: Value) -> Result<Value, String> {
    if let Some(error) = response.get("error") {
        return Err(format!(
            "message hub error: {}",
            error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("request failed")
        ));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| "message hub response has no result".into())
}

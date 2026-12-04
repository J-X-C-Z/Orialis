//! Stdio-to-Streamable-HTTP bridge for local MCP clients.
//!
//! Configure `ORIALIS_MCP_URL` (default `http://127.0.0.1:18443/mcp`) and
//! `ORIALIS_MCP_TOKEN`. The bridge keeps credentials out of argv and writes
//! only JSON-RPC responses to stdout.

use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main]
async fn main() {
    let url =
        std::env::var("ORIALIS_MCP_URL").unwrap_or_else(|_| "http://127.0.0.1:18443/mcp".into());
    let token = std::env::var("ORIALIS_MCP_TOKEN").unwrap_or_default();
    if token.trim().is_empty() {
        eprintln!("ORIALIS_MCP_TOKEN is required");
        std::process::exit(2);
    }
    let protocol = std::env::var("ORIALIS_MCP_PROTOCOL").unwrap_or_else(|_| "2025-11-25".into());
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            eprintln!("could not create MCP HTTP client");
            std::process::exit(1);
        }
    };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => {
                write_json(
                    &mut stdout,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
                )
                .await;
                continue;
            }
        };
        let id = request.get("id").cloned();
        let response = client
            .post(&url)
            .bearer_auth(&token)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .header("mcp-protocol-version", &protocol)
            .json(&request)
            .send()
            .await;
        match response {
            Ok(response) if response.status() == reqwest::StatusCode::ACCEPTED => {}
            Ok(response) if response.status().is_success() => {
                let bytes = match response.bytes().await {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        if let Some(id) = id {
                            write_json(
                                &mut stdout,
                                &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"MCP response read failed"}}),
                            )
                            .await;
                        }
                        continue;
                    }
                };
                if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                    write_json(&mut stdout, &value).await;
                } else if let Some(id) = id {
                    write_json(
                        &mut stdout,
                        &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"MCP returned invalid JSON"}}),
                    )
                    .await;
                }
            }
            Ok(response) => {
                if let Some(id) = id {
                    write_json(
                        &mut stdout,
                        &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":format!("MCP HTTP {}", response.status())}}),
                    )
                    .await;
                } else {
                    eprintln!("MCP HTTP {}", response.status());
                }
            }
            Err(_) => {
                if let Some(id) = id {
                    write_json(
                        &mut stdout,
                        &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"MCP HTTP request failed"}}),
                    )
                    .await;
                } else {
                    eprintln!("MCP HTTP request failed");
                }
            }
        }
    }
}

async fn write_json(stdout: &mut tokio::io::Stdout, value: &Value) {
    if let Ok(mut line) = serde_json::to_vec(value) {
        line.push(b'\n');
        let _ = stdout.write_all(&line).await;
        let _ = stdout.flush().await;
    }
}

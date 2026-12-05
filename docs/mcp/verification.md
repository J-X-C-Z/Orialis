# MCP verification record

Run date: 2026-12-04 (America/Los_Angeles).

## Automated

```sh
cargo test -p orialis-server mcp -- --test-threads=1
cargo test -p orialis-server admin_tests -- --test-threads=1
cargo test --manifest-path integrations/rust-agent/Cargo.toml --quiet
```

The MCP tests cover:

- `initialize` negotiation and unauthenticated `401`.
- `tools/list` containing all 39 Agent domain tools, 4 message-hub tools and
  admin tools.
- `tools/call list_tasks` over the real internal Orialis HTTP API.
- `resources/read orialis://tasks`.
- A mock local-message-hub HTTP MCP server, including `tools/call`.
- Admin MCP call (`admin_overview`) through the internal admin API.
- OAuth authorization-server metadata and dynamic client registration.
- Registry coverage: every `domain_tools::tool_names()` entry has an MCP tool;
  duplicate or invalid tool names fail the test.

The Rust Agent crate builds with the new `tool.list` / `tool.call` host bridge.

Final local gates:

- `cargo test -p orialis-server -- --test-threads=1`: 191 passed, 0 failed,
  2 ignored.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`:
  passed.
- `cargo check --manifest-path integrations/rust-agent/Cargo.toml`: passed.

## Not verified here

- A real Windows `local-message-hub` archive. The test container cannot reach
  the owner's Windows machine. See [message-hub.md](message-hub.md) for the
  exact owner-side steps.
- A live ChatGPT or Gemini account. The server metadata/OAuth flow is tested
  locally; the actual third-party connector requires the owner's public HTTPS
  deployment and account authorization.
- The official MCP Inspector UI. The same initialize/list/call flows are
  exercised by the integration test and the stdio bridge.

## Real binary smoke test (2026-12-04)

A disposable SQLite server was started on `127.0.0.1:19443`, the first account
was registered as admin, and an MCP token was issued. Observed:

- `/api/health` returned `{"ok":true,...}`.
- `POST /mcp initialize` negotiated `2025-11-25` and returned
  `serverInfo.name = "orialis-mcp"`.
- `tools/list` returned 49 tools: 39 Agent domain tools, 4 message-hub tools,
  6 admin tools.
- `tools/call list_tasks` returned the task created through the normal Orialis
  HTTP API (`MCP E2E task`), with `isError=false`.
- `target/debug/orialis-mcp-stdio` forwarded two newline-delimited requests and
  produced two JSON-RPC responses with the same 49-tool list.
- OAuth dynamic registration, authorization-code + PKCE exchange and refresh
  token issuance completed; the redirect included `iss`.

## Manual smoke test

```sh
curl -sS http://127.0.0.1:18443/mcp \
  -H "Authorization: Bearer $ORIALIS_MCP_TOKEN" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'

curl -sS http://127.0.0.1:18443/mcp \
  -H "Authorization: Bearer $ORIALIS_MCP_TOKEN" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2025-11-25' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_tasks","arguments":{"limit":10}}}'
```

# Orialis MCP server

Orialis exposes one MCP endpoint at `/mcp` using **Streamable HTTP** (JSON
responses) and a small stdio bridge named `orialis-mcp-stdio`. The server is
part of `orialis-server`; it is not a separate Python service.

## What is exposed

- **39 Orialis domain tools** generated from the same registry the Rust Agent
  uses (`integrations/rust-agent/src/domain_tools.rs`): tasks, projects,
  milestones, schedules, conversations, messages, capabilities and news.
- **Message-hub tools** for the owner's local WeChat/WeCom/QQ/Telegram/email
  archive: `message_hub_list_conversations`, `message_hub_list_messages`,
  `message_hub_search_messages`, `message_hub_list_contacts`.
- **Administrator tools** for an admin-scoped token: overview, users, devices,
  announcements, settings and news operations.
- **Live Agent tools**: when the user's Rust Agent is online, its current tool
  schemas are merged into `tools/list` as `agent__<device-hash>__<tool>`.
  Calls are forwarded over the authenticated Agent Gateway, so local file,
  browser, vision, cron and delegation tools keep the Agent's own approvals and
  host policy.
- **Resources** `orialis://me`, `orialis://tasks`, `orialis://projects`,
  `orialis://calendar`, `orialis://conversations`,
  `orialis://announcements`, and
  `orialis://conversations/{conversationId}/messages`.
- **Prompts** `daily_briefing`, `weekly_review` and `inbox_triage`.

## Authentication

Every `/mcp` request needs `Authorization: Bearer <MCP token>`. Tokens are
stored only as SHA-256 hashes and are bound to one Orialis user. A token created
for an admin account has admin tools; a normal token cannot call `admin_*`.

Create a token after logging in with a Session token:

```sh
curl -sS https://orialis.example.com/api/v1/mcp/tokens \
  -H "Authorization: Session $ORIALIS_SESSION" \
  -H 'Content-Type: application/json' \
  -d '{"label":"chatgpt"}'
```

The response contains `token` exactly once. Store it in the client secret
store; it cannot be read back later.

For first bootstrapping you may set `ORIALIS_MCP_BOOTSTRAP_TOKEN` on the server.
It is accepted only as an admin bearer and should be removed after a real token
exists.

### OAuth 2.1 for ChatGPT

The server also implements the MCP OAuth discovery flow so ChatGPT's remote
connector can create an OAuth client. Available discovery documents:

- `GET /.well-known/oauth-protected-resource`
- `GET /.well-known/oauth-authorization-server`
- `POST /api/v1/mcp/oauth/register` (dynamic client registration, public PKCE)
- `GET|POST /api/v1/mcp/oauth/authorize`
- `POST /api/v1/mcp/oauth/token`

The authorization page accepts either an existing Orialis web session cookie or
a pasted MCP token, then redirects with an authorization code. Access tokens
expire after one hour and can be refreshed.

## Environment

| Variable | Purpose |
| --- | --- |
| `ORIALIS_PUBLIC_URL` | Public HTTPS origin used in OAuth metadata and the internal API client. Must be reachable by the server for tool calls. |
| `ORIALIS_INTERNAL_URL` | Optional loopback/internal origin for domain tool calls. Defaults to `ORIALIS_PUBLIC_URL`. |
| `ORIALIS_MCP_BOOTSTRAP_TOKEN` | Optional one-time admin bearer for initial setup. |
| `ORIALIS_MCP_ALLOWED_ORIGINS` | Comma-separated extra browser origins allowed on `/mcp`. |
| `ORIALIS_MESSAGE_HUB_URL` / `ORIALIS_MESSAGE_HUB_TOKEN` | HTTP MCP transport for a message hub that speaks Streamable HTTP. |
| `ORIALIS_MESSAGE_HUB_COMMAND` / `ORIALIS_MESSAGE_HUB_ARGS_JSON` | Stdio MCP transport, for example an SSH wrapper for the Windows hub. |

Do not expose `/mcp` without TLS. The server still requires a bearer token, but
OAuth redirects and tokens must not travel over plaintext.

## Local-message-hub

See [message-hub.md](message-hub.md). Orialis never exposes the hub directly.
An admin grants a user read access in `user_hub_policies`; non-admin callers
must name an explicit platform and account scope.

## Stdio bridge

```sh
export ORIALIS_MCP_URL=https://orialis.example.com/mcp
export ORIALIS_MCP_TOKEN='mcp_…'
orialis-mcp-stdio
```

The bridge writes only JSON-RPC messages to stdout and logs to stderr. It is
useful for clients that only support stdio (including some Gemini CLI setups).

## Safety model

- All tool calls run as the authenticated Orialis account. There is no account
  override argument.
- Domain writes use the same optimistic `baseVersion` checks as the mobile and
  Agent clients.
- Admin tools require both an admin account token and the normal admin API
  permission checks.
- Agent-host tools keep the Agent's approval policy; the MCP caller cannot grant
  itself file, terminal, browser or cron permissions.
- Message-hub access is default-deny for non-admins and can be restricted to a
  platform/account pair.

## Verification

```sh
cargo test -p orialis-server mcp -- --test-threads=1
cargo test --manifest-path integrations/rust-agent/Cargo.toml --quiet
```

The tests cover tool-registry coverage, Streamable HTTP initialize/list/call,
resources, OAuth metadata/DCR, message-hub mock calls, admin calls and user
isolation. See [verification.md](verification.md).

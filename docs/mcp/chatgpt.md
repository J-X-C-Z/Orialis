# ChatGPT / OpenAI remote MCP

Orialis supports both ChatGPT remote connectors and the Responses API MCP tool.
Use a public HTTPS origin such as `https://orialis.example.com`; `/mcp` is the
only endpoint you need.

## Option A: ChatGPT custom connector (OAuth)

1. Deploy Orialis with `ORIALIS_PUBLIC_URL=https://orialis.example.com` and a
   valid TLS certificate.
2. In ChatGPT, open **Settings → Connectors → Create** (developer mode may be
   required by your account).
3. MCP server URL: `https://orialis.example.com/mcp`.
4. Authentication: **OAuth**. ChatGPT discovers:
   - `https://orialis.example.com/.well-known/oauth-protected-resource`
   - `https://orialis.example.com/.well-known/oauth-authorization-server`
   - dynamic registration at `/api/v1/mcp/oauth/register`
5. The browser opens `/api/v1/mcp/oauth/authorize`. Log in to Orialis (or paste
   an MCP token created in the web console) and approve. The consent page shows
   the requesting client ID.
6. Ask ChatGPT to list tasks or search WeChat conversations. Only tools the
   connector supports/approves are callable.

If your ChatGPT plan does not offer dynamic client registration, pre-register a
public client with:

```sh
curl -sS https://orialis.example.com/api/v1/mcp/oauth/register \
  -H 'Content-Type: application/json' \
  -d '{"client_name":"ChatGPT","redirect_uris":["https://chatgpt.com/aip/oauth/callback"]}'
```

and enter the returned `client_id` in the connector's advanced OAuth settings.
The authorization server only accepts the exact registered redirect URI.

## Option B: Responses API MCP tool

The Responses API accepts a remote MCP server URL, an authorization token, and
optional headers. A minimal request:

```sh
curl https://api.openai.com/v1/responses \
  -H "Authorization: Bearer $OPENAI_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "model": "gpt-5",
    "input": "List my open tasks and summarize today'\''s calendar.",
    "tools": [{
      "type": "mcp",
      "server_label": "orialis",
      "server_url": "https://orialis.example.com/mcp",
      "authorization": "'"$ORIALIS_MCP_TOKEN"'",
      "require_approval": "always"
    }]
  }'
```

`authorization` is an OAuth access token or a pre-issued Orialis MCP bearer.
For a header-based setup, use:

```json
{
  "type": "mcp",
  "server_label": "orialis",
  "server_url": "https://orialis.example.com/mcp",
  "headers": {
    "Authorization": "Bearer mcp_…"
  },
  "require_approval": "always",
  "allowed_tools": [
    "list_tasks",
    "list_projects",
    "list_calendar_events",
    "create_task",
    "update_task"
  ]
}
```

OpenAI's MCP client sends `Authorization: Bearer …` on every request and expects
Streamable HTTP. Orialis returns plain JSON responses and also advertises OAuth
metadata, so both the connector and the API path work.

## Recommended approval policy

- Read tools (`list_*`, `get_*`, `orialis_capabilities`, message-hub reads) may
  use `require_approval: "never"` for a trusted personal workspace.
- Write tools (`create_*`, `update_*`, `delete_*`, `news.publish`,
  `admin_*`) should stay on `require_approval: "always"` or an explicit
  allowlist. Orialis still enforces versions and account ownership, but a
  human confirmation is the intended second layer.
- Use `allowed_tools` to omit destructive tools from a connector that only
  needs to answer questions.

## Limits

- ChatGPT needs a publicly reachable HTTPS URL. A LAN-only
  `http://127.0.0.1:18443` works for local MCP clients, not ChatGPT.
- The connector caches the tool list. Refresh the connector after adding a new
  Agent device or upgrading Orialis.
- Agent-host tools appear as `agent__<hash>__<tool>` only while that Agent is
  online. A disconnected Agent is a tool error, not a fallback to host access.

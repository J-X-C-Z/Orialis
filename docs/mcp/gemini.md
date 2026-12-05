# Gemini MCP configuration

Orialis is a Streamable HTTP MCP server with Bearer authentication. Gemini CLI
supports this transport directly. Gemini API clients can use the same endpoint
and Authorization header through their MCP connector support.

## Gemini CLI (recommended)

Edit `~/.gemini/settings.json` (or the project `.gemini/settings.json`):

```json
{
  "mcpServers": {
    "orialis": {
      "httpUrl": "https://orialis.example.com/mcp",
      "headers": {
        "Authorization": "Bearer mcp_REPLACE_WITH_TOKEN"
      },
      "timeout": 120000,
      "trust": false
    }
  }
}
```

For a local server:

```json
{
  "mcpServers": {
    "orialis-local": {
      "httpUrl": "http://127.0.0.1:18443/mcp",
      "headers": {
        "Authorization": "Bearer mcp_REPLACE_WITH_TOKEN"
      },
      "timeout": 120000
    }
  }
}
```

`trust: false` keeps Gemini CLI's tool confirmation prompts. Do not set
`trust: true` for a server whose token can modify tasks or call administrator
tools.

Gemini CLI can also use OAuth discovery instead of a static header:

```json
{
  "mcpServers": {
    "orialis": {
      "httpUrl": "https://orialis.example.com/mcp"
    }
  }
}
```

Then run `/mcp auth orialis`. The CLI discovers the protected-resource metadata,
registers a public PKCE client, opens the Orialis authorization page and stores
the tokens in `~/.gemini/mcp-oauth-tokens.json`.

Restart Gemini CLI after changing settings, then:

```text
/mcp
```

You should see tools including `list_tasks`, `create_task`,
`message_hub_search_messages`, and (for an admin token) `admin_overview`.

## Stdio bridge

If your Gemini CLI version or wrapper only supports stdio:

```json
{
  "mcpServers": {
    "orialis": {
      "command": "/opt/orialis/bin/orialis-mcp-stdio",
      "env": {
        "ORIALIS_MCP_URL": "https://orialis.example.com/mcp",
        "ORIALIS_MCP_TOKEN": "$ORIALIS_MCP_TOKEN"
      },
      "timeout": 120000,
      "trust": false
    }
  }
}
```

The bridge forwards newline-delimited JSON-RPC to `/mcp` and writes responses to
stdout. It never writes logs to stdout.

## Gemini API / SDK

Gemini API MCP support uses the same remote MCP requirements as Gemini CLI:
Streamable HTTP, a public HTTPS URL (or loopback for local development), and a
Bearer/OAuth token. Configure:

- name/label: `orialis`
- URL: `https://orialis.example.com/mcp`
- header: `Authorization: Bearer mcp_…`
- approval policy: manual/always for write tools

The exact Python/JS field name depends on the installed `google-genai` SDK
version; the transport and auth contract above is stable. If your SDK only
accepts a URL and OAuth, use the `/mcp auth` flow; if it accepts custom headers,
use the static token form.

## Compatibility checklist

- Transport: `POST /mcp` with `application/json` responses. `GET /mcp` returns
  `405` because this server does not offer a standalone SSE stream.
- Protocol versions: `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`.
  Send `MCP-Protocol-Version: 2025-11-25` after initialization.
- Tool names: ASCII, <= 64 bytes, dots normalized to `_dot_`.
- Resources: `resources/list`, `resources/templates/list`, `resources/read`.
- Prompts: `prompts/list`, `prompts/get`.
- Auth: `Authorization: Bearer …`; 401 includes `WWW-Authenticate` with
  `resource_metadata` for OAuth discovery.

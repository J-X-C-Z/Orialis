# Orialis MCP capability matrix

Source of truth: `integrations/rust-agent/src/bin/orialis_agent.rs` plus the
agent protocol helpers it wires together.

## Agent tool registry

Every tool the Orialis Rust Agent can call must also be discoverable through
`tools/list`. The `agent_domain_tools` test parses `orialis_agent.rs` for
registered `ToolExecutor` construction sites and asserts that every runtime
schema is exposed by the MCP router. Adding a new executor without an MCP
handler fails coverage.

| Agent source | Runtime capability | MCP exposure | Read/write | Notes |
| --- | --- | --- | --- | --- |
| `domain_tools::DomainClient` | 39 Orialis HTTP domain tools (`tool_names()`) | `orialis_domain_call` | Mixed | Exact tool name is passed as `tool`; the server restricts calls to the authenticated user's data. |
| `WebTools` | `web_search`, `web_extract` | `orialis_domain_call` (through `DomainClient`) / server-owned HTTP facade | Read | Web extraction has no account scope; search keys are configured host-side. |
| `LocalTools` | File read/write/search, v4a patch, skills, terminal, Python | `orialis_agent_control` with `action: local` | Mixed | Local tools remain host-configured; MCP callers cannot discover host paths or grant themselves file permissions. |
| `BrowserTools` | Restricted local render | `orialis_agent_control` with `action: browser` | Read/write | Same approval policy as agent. |
| `McpTools` | Remote MCP server discovery | `orialis_agent_control` with `action: mcp` | Mixed | Only configured remote servers; credentials stay server-side. |
| `DelegationRuntime` | `delegate_task` | `orialis_agent_control` with `action: delegation` | Write | Inherited tool allowlist is unchanged. |
| `CronTools` | `cronjob_manage` | `orialis_agent_control` with `action: cron` | Write | One-use approvals preserved. |
| `Interactions` | clarify/approval request and resolve | `orialis_agent_control` with `action: interactions` | Write | The same one-time approval records are used; no "always" bypass from MCP. |
| `VisionTools` | `vision_analyze` | `orialis_agent_control` with `action: vision` | Read | Model credentials are host-configured. |
| `SessionContext` | `session_search` | `orialis_agent_control` with `action: session_search` | Read | Returns account-bound retained history only. |
| Agent Gateway | session controls, streaming, typing, tool progress, approvals, deliveries | `orialis_agent_gateway` | Mixed | `session.info`, `/new`, `/stop`, `delivery.send` and lifecycle events. |
| Screen memory | `memory.analyze` / `memory.result` | `orialis_agent_gateway` with `gateway: memory.analyze` | Write | Same account and conversation verification. |
| Workspace | `workspace.request` | `orialis_agent_gateway` with `gateway: workspace.request` | Read/write | Trusted client identity from server state, never user arguments. |

The matrix intentionally does not duplicate the 39 schema names. The coverage
test reads them from the embedded `upstream_contract.json`, so this document
does not become a second source of truth.

## Message hub

`local-message-hub` is reached from Orialis, not directly by MCP clients. The
user-specific hub policy in `mcp_user_hubs` decides whether a user may query a
given platform/account scope.

| Hub tool | MCP exposure | Read/write |
| --- | --- | --- |
| `list_conversations` | `message_hub_query` | Read |
| `list_messages` | `message_hub_query` | Read |
| `search_messages` | `message_hub_query` | Read |
| `list_contacts` | `message_hub_query` | Read |

## Admin surface

MCP admin operations intentionally require an admin-scoped MCP token and map to
the HTTP admin API. Ordinary user MCP tokens cannot manage other users.

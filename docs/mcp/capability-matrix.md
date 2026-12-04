# Orialis MCP capability matrix

The source of truth for Orialis domain tools is the Rust Agent registry:
`integrations/rust-agent/src/domain_tools.rs` and its
`upstream_contract.json`. `orialis-server` compiles that same file through a
`#[path]` module and generates MCP schemas from it, so adding or renaming an
Agent domain tool without exposing it fails the coverage test.

## Static tools

| Capability | MCP tools | Read/write | Backing implementation |
| --- | --- | --- | --- |
| Account discovery | `orialis_capabilities` | Read | Agent `DomainClient` |
| Tasks | `list_tasks`, `create_task`, `update_task`, `delete_task`, `create_tasks` | Mixed | Same Orialis HTTP routes as the Agent |
| Projects | `list_projects`, `create_project`, `update_project`, `delete_project`, `get_project_summary`, `create_projects` | Mixed | Same Orialis HTTP routes |
| Milestones | `list_milestones`, `create_milestone`, `get_milestone`, `update_milestone`, `delete_milestone`, `create_milestones` | Mixed | Same Orialis HTTP routes |
| Schedules | `list_schedules`, `get_schedule`, `create_schedule`, `update_schedule`, `delete_schedule`, `create_schedules` | Mixed | Same Orialis HTTP routes |
| Calendar events | `list_calendar_events`, `get_calendar_event`, `create_calendar_event`, `update_calendar_event`, `delete_calendar_event`, `create_calendar_events` | Mixed | Same Orialis HTTP routes |
| Conversations | `list_conversations`, `create_conversation`, `update_conversation`, `delete_conversation`, `create_conversations` | Mixed | Same Orialis HTTP routes |
| Messages | `list_messages`, `create_message`, `create_messages` | Mixed | Same Orialis HTTP routes |
| News | `news.publish` (normalized `news_dot_publish`) | Write | Publisher token, admin only by default |
| Message hub | `message_hub_list_conversations`, `message_hub_list_messages`, `message_hub_search_messages`, `message_hub_list_contacts` | Read | `local-message-hub` MCP stdio/HTTP |
| Admin | `admin_overview`, `admin_users`, `admin_devices`, `admin_announcements`, `admin_settings`, `admin_news` | Mixed | Internal `/api/v1/admin/*`, admin token only |

The 39 exact Agent names are not copied into this document. The test
`mcp::tests::agent_domain_registry_is_fully_exposed_as_mcp_tools` reads them
from `upstream_contract.json` and compares them to `tools/list`.

## Live Agent tools

When a Rust Agent is online, `tools/list` also includes every tool schema the
Agent currently advertises. Domain tools are skipped because they are already
served directly; host tools (file, local, browser, web, vision, session search,
cron, delegation and MCP bridge tools) are exposed as:

```
agent__<8-hex-device-hash>__<normalized-tool-name>
```

The name is deterministic and capped at 64 bytes. A call is forwarded through
the authenticated Agent Gateway `tool.call` frame and executed by the Agent's
own `Core::execute_host_tool`, so the Agent's approval/policy checks still
apply. A disconnected Agent's tools disappear from the next `tools/list` and a
stale call returns a tool error.

This is the automatic coverage path for new Agent executors: the Agent returns
`Core::tool_schemas()` and the MCP server merges the result. No second
hand-written tool table is maintained.

## Resources and prompts

| MCP resource | Account scope |
| --- | --- |
| `orialis://me` | authenticated user id, username, role |
| `orialis://tasks` | `list_tasks` |
| `orialis://projects` | `list_projects` |
| `orialis://calendar` | `list_calendar_events` |
| `orialis://conversations` | `list_conversations` |
| `orialis://conversations/{id}/messages` | `list_messages` |
| `orialis://announcements` | published announcements |

Prompts: `daily_briefing`, `weekly_review`, `inbox_triage`.

## Write safety

Domain writes use the same optimistic `baseVersion` contract as the Agent.
Agent-host writes are executed by the Agent, preserving its one-use approvals.
Admin tools require an admin account token and reject non-admin callers before
touching the admin API. A client-side approval policy (ChatGPT
`require_approval`, Gemini CLI `trust: false`) is recommended for all writes.

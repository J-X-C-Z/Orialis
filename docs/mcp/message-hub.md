# Local message hub integration

The owner's `local-message-hub` is a separate Rust binary/tool that indexes
WeChat, WeCom, QQ, Telegram and email archives. It is **not** part of Orialis
and should not be exposed to the public internet.

Orialis reaches it through one of two MCP transports.

## Option 1: stdio over SSH (recommended for Windows)

The hub provides a stdio MCP command:

```sh
local-message-hub-rs mcp \
  --snapshot /absolute/index.sqlite3 \
  --grants /absolute/private/grants.json \
  --plugin-id orialis-server
```

On the Orialis server, install an SSH alias in the service account's
`~/.ssh/config`, for example:

```sshconfig
Host windows-mcp
  HostName 100.x.y.z
  User owner
  IdentityFile /etc/orialis-agent/ssh/id_ed25519
  StrictHostKeyChecking yes
```

Then configure:

```sh
ORIALIS_MESSAGE_HUB_COMMAND=ssh
ORIALIS_MESSAGE_HUB_ARGS_JSON='["-T","windows-mcp","C:\\Users\\Owner\\.local\\bin\\local-message-hub-mcp.cmd"]'
```

Each MCP call starts a bounded stdio session, performs
`initialize → notifications/initialized → tools/call`, and kills the child.
Use a dedicated hub grant; never reuse a desktop-client token.

The hub's tool surface is read-only:

- `list_conversations`
- `list_messages`
- `search_messages`
- `list_contacts`

## Option 2: Streamable HTTP

If the hub is started with `serve-mcp-http` on a private interface:

```sh
ORIALIS_MESSAGE_HUB_URL=http://127.0.0.1:8765/mcp
ORIALIS_MESSAGE_HUB_TOKEN=...
```

Only expose it on loopback or a private tunnel. The hub's HTTP subset may not
implement tools on every release; stdio is the complete surface.

## Per-user grants

Hub access is default-deny for non-admin accounts. An administrator grants a
user read access to a platform/account pair:

```sh
curl -sS https://orialis.example.com/api/v1/mcp/hub-policies \
  -H "Authorization: Session $ADMIN_SESSION" \
  -H 'Content-Type: application/json' \
  -d '{
    "userId": "USER_ID",
    "platform": "wechat",
    "accountId": "wxid_owner",
    "permission": "read"
  }'
```

`accountId` may be omitted/empty to grant the whole platform. An empty platform
is invalid. Non-admin MCP calls must include an explicit `platform` (not
`"all"`); `list_messages` also requires the exact `account_id`. The MCP server
checks the grant before starting a hub process.

## What the owner still must do for real-device testing

1. Start the hub on the Windows machine with a private snapshot and a
   scoped-tool grant.
2. Put the Windows SSH alias/private key in place for the Orialis service
   account.
3. Set `ORIALIS_MESSAGE_HUB_COMMAND`/`ARGS_JSON` and restart Orialis.
4. Grant the target Orialis user a platform/account read policy.
5. Run a real `message_hub_list_conversations` call and verify the archive is
   fresh and the returned account is the intended one.

The repository tests use a mock HTTP hub. A real Windows hub is not reachable
from the Linux CI container, so no real-archive result is claimed here.

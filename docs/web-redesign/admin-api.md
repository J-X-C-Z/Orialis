# 网页端管理后台：接口清单

状态：**草案，界面已按此清单用 mock 实现**（`web/scripts/mock-api.mjs`）。服务端的多用户与管理员模型由 `feat/mcp-server` 分支负责，本文件只描述网页端需要的接口形状；字段名可在服务端实现时调整，调整后同步修改 `web/src/admin.ts` 即可。

## 现状（截至 2026-12-04 的 main）

- `users` 表只有 `id / username / password_hash / display_name / created_at / updated_at / version`，**没有角色、禁用状态或管理员概念**。
- 所有业务接口都按 `user_id` 隔离；不存在跨用户的列表或管理接口。
- 运行配置全部来自环境变量（`ORIALIS_ENV / HOST / PORT / PUBLIC_URL / DATABASE_URL / UPLOAD_DIR / AGENT_*` 等），没有运行期可写的配置。
- 可以直接复用的公开接口：`GET /api/v1/health`、`GET /api/v1/meta`、`GET /api/v1/capabilities`。
- 资讯发布接口（`/api/v1/news/publish/*`）使用独立的 publisher token，不走用户会话。

## 约定

- 全部挂在 `/api/v1/admin/*` 下，使用现有 `Authorization: Session <token>`；非管理员一律返回 `403`。
- 列表沿用现有分页：`?limit=&after=` → `{ items, nextCursor, hasMore }`。
- 修改沿用 `baseVersion` 乐观锁，冲突返回 `409`。
- 每个写操作写一条审计记录（见第 7 节）。

## 1. 身份与入口

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/auth/session` | **扩展**现有响应，增加 `role: "user" \| "admin"`、`displayName`。网页端据此显示「管理」入口；不返回 `role` 时视为普通用户。 |

## 2. 概览

| 方法 | 路径 | 返回 |
| --- | --- | --- |
| GET | `/health`、`/meta` | 现有接口，直接调用。 |
| GET | `/admin/overview` | `{ users: { total, active7d, disabled }, sessions: { active }, devices: { total, online }, conversations: { total, messages24h }, storage: { databaseBytes, uploadsBytes }, news: { lastPublishedAt, lastFailureAt \| null } }` |

## 3. 用户

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/admin/users?query=&status=active\|disabled&role=` | 列表：`{ id, username, displayName, role, status, oidcBound, createdAt, lastSeenAt, sessionCount, deviceCount, version }` |
| POST | `/admin/users` | 创建：`{ id?, username, displayName?, password, role }` |
| PATCH | `/admin/users/{id}` | 修改 `displayName / role / status`，带 `baseVersion`。不能把最后一个管理员降级或禁用（`409`/`422`）。 |
| POST | `/admin/users/{id}/password` | 管理员重置密码：`{ password }`；同时撤销该用户全部会话。 |
| GET | `/admin/users/{id}/sessions` | 会话列表：`{ id, createdAt, lastSeenAt, userAgent, ip }` |
| DELETE | `/admin/users/{id}/sessions` | 撤销该用户全部会话（强制下线）。 |
| DELETE | `/admin/users/{id}/oidc` | 解除统一账号绑定。 |
| DELETE | `/admin/users/{id}` | 删除用户及其数据（带 `baseVersion`，界面二次确认需输入用户名）。 |

## 4. 设备（Agent / 节点）

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/admin/devices` | 跨用户的设备列表：`{ id, userId, username, name, kind: "agent" \| "node", platform, online, lastSeenAt, capabilities[] }` |
| DELETE | `/admin/devices/{id}` | 吊销设备凭据，设备需要重新配对。 |

## 5. 内容

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/admin/news/status` | 各资讯源最近一次发布：`[{ source: "aihot" \| "github" \| "projects", period, lastPublishedAt, lastFailure: { at, message } \| null, itemCount }]` |
| POST | `/admin/news/{source}/republish` | 触发重新发布（异步，返回任务 ID）。 |
| GET | `/admin/announcements` / POST / PATCH `/{id}` / DELETE `/{id}` | 公告：`{ id, title, body, level: "info" \| "warning", startsAt, endsAt, published, version }`。客户端读取接口另议（如 `GET /announcements`）。 |

## 6. 配置

运行期可写的配置。环境变量仍作为启动默认值；数据库里的值覆盖它们。敏感值只写不读（读取时返回 `configured: true`）。

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/admin/settings` | `{ registration: "open" \| "invite" \| "closed", oidc: { enabled, issuer, clientId, clientSecretConfigured }, conversationRetentionDays, attachmentMaxMb, news: { publisherTokenConfigured }, version }` |
| PATCH | `/admin/settings` | 局部修改，带 `baseVersion`。`oidc.clientSecret`、`news.publisherToken` 只写。 |
| POST | `/admin/settings/publisher-token/rotate` | 生成新 publisher token，**只在本次响应返回一次**。 |

## 7. 审计日志

| 方法 | 路径 | 返回 |
| --- | --- | --- |
| GET | `/admin/audit?actor=&action=&before=` | `{ id, at, actorId, actorName, action, targetType, targetId, summary }`，分页。 |

## 网页端如何切换到真实接口

`web/src/admin.ts` 只通过上面的路径调用 `request/list`；mock 服务（`npm run mock`）实现了同样的路径。服务端接口就绪后不需要改网页端调用代码，只需按实际字段修正类型。`/auth/session` 未返回 `role: "admin"` 时，管理入口自动隐藏。

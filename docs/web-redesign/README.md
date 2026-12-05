# 网页端改版（2026-12）

改版对象是 `web/`：浏览器里使用真实账户数据的 Orialis 客户端，调用 `orialis-server` 的 `/api/v1`。`website/` 是官网原型，`packages/lumina_*` 是设计令牌和组件库，都没有改动。

范围：只针对桌面浏览器优化（手机由 App 覆盖，窄窗口只保证能用）。所有原有页面、交互和接口调用都保留；新增深色模式和管理后台。

## 视觉方向

- **夜色侧栏，纸面白天**：左侧导航沿用应用图标的深夜底色，内容区是 Lumina 的 `paper`。颜色全部来自 `packages/lumina_tokens/lumina.v1.json`（`color` / `brand`），深色模式使用同一文件里的 dark 色板。
- **光环只用在一处**：品牌渐变（ice → lilac → sun）只出现在 Logo 和「今天」页的 24 小时日晷上。日晷把当天的日程画成环上的弧线（重要日程用 sun 色，重叠的日程自动外移一圈），指针标出现在时刻，全天日程是外圈的虚线。
- 其余部分保持安静：一个强调色、按层级区分的圆角（面板 24 / 卡片 16 / 控件 12）、线性图标替换原来的字符图标，数字使用 Onest 等宽数字（随包打包，不依赖外部字体服务）。
- 深色模式：默认跟随系统，侧栏底部可切换「跟随系统 / 浅色 / 深色」，选择保存在本机。

## 截图

由 `web/scripts/mock-api.mjs` 提供的模拟数据，1440×900，浏览器时区 America/Los_Angeles。旧版没有深色模式，所以只有浅色截图。

| 页面 | 改版前 | 改版后（浅色） | 改版后（深色） |
| --- | --- | --- | --- |
| 登录 | [before/login.png](before/login.png) | [after/login-light.png](after/login-light.png) | [after/login-dark.png](after/login-dark.png) |
| 今天 | [before/today.png](before/today.png) | [after/today-light.png](after/today-light.png) | [after/today-dark.png](after/today-dark.png) |
| 日程（周） | [before/calendar.png](before/calendar.png) | [after/calendar-light.png](after/calendar-light.png) | [after/calendar-dark.png](after/calendar-dark.png) |
| 日程（月） | [before/calendar-month.png](before/calendar-month.png) | [after/calendar-month-light.png](after/calendar-month-light.png) | [after/calendar-month-dark.png](after/calendar-month-dark.png) |
| 新建日程 | [before/event-dialog.png](before/event-dialog.png) | [after/event-dialog-light.png](after/event-dialog-light.png) | [after/event-dialog-dark.png](after/event-dialog-dark.png) |
| 任务 | [before/tasks.png](before/tasks.png) | [after/tasks-light.png](after/tasks-light.png) | [after/tasks-dark.png](after/tasks-dark.png) |
| 新建任务 | [before/task-dialog.png](before/task-dialog.png) | [after/task-dialog-light.png](after/task-dialog-light.png) | [after/task-dialog-dark.png](after/task-dialog-dark.png) |
| 项目 | [before/projects.png](before/projects.png) | [after/projects-light.png](after/projects-light.png) | [after/projects-dark.png](after/projects-dark.png) |
| 聊天 | [before/chat.png](before/chat.png) | [after/chat-light.png](after/chat-light.png) | [after/chat-dark.png](after/chat-dark.png) |
| 管理后台 · 概览 | 新增 | [after/admin-light.png](after/admin-light.png) | [after/admin-dark.png](after/admin-dark.png) |
| 管理后台 · 用户 | 新增 | [after/admin-users-light.png](after/admin-users-light.png) | [after/admin-users-dark.png](after/admin-users-dark.png) |
| 管理后台 · 配置 | 新增 | [after/admin-settings-light.png](after/admin-settings-light.png) | [after/admin-settings-dark.png](after/admin-settings-dark.png) |

## 管理后台

`/auth/session` 返回 `role: "admin"` 时，侧栏出现「管理后台」，分为概览、用户、设备、内容（资讯发布 / 公告）、配置、审计日志。目前服务端还没有管理员模型和 `/admin/*` 接口（由 `feat/mcp-server` 负责），界面按 [admin-api.md](admin-api.md) 的接口清单对着 mock 实现。概览里的 `/health`、`/meta` 已经是真实接口。

## 本地预览

```sh
cd web
npm run mock     # 终端 1：模拟 API，监听 127.0.0.1:18443（开发代理的默认目标）
npm run dev      # 终端 2：http://127.0.0.1:4177
```

mock 接受任意会话令牌；在浏览器控制台执行 `sessionStorage.setItem("orialis.session", "demo")` 后刷新即可进入。`MOCK_ROLE=user npm run mock` 可以查看非管理员视图。

// Admin console. Endpoints follow docs/web-redesign/admin-api.md; until the
// server ships them, `npm run mock` serves the same paths.
import { list, request } from "./api";
import { dialog, errorText, escape as e, notify, submitting } from "./ui";
import { icon } from "./icons";

interface AdminUser {
  id: string;
  username: string;
  displayName: string | null;
  role: "user" | "admin";
  status: "active" | "disabled";
  oidcBound: boolean;
  createdAt: string;
  lastSeenAt: string | null;
  sessionCount: number;
  deviceCount: number;
  version: number;
}
interface AdminDevice {
  id: string;
  userId: string;
  username: string;
  name: string;
  kind: "agent" | "node";
  platform: string;
  online: boolean;
  lastSeenAt: string | null;
  capabilities: string[];
}
interface Overview {
  users: { total: number; active7d: number; disabled: number };
  sessions: { active: number };
  devices: { total: number; online: number };
  conversations: { total: number; messages24h: number };
  storage: { databaseBytes: number; uploadsBytes: number };
  news: { lastPublishedAt: string | null; lastFailureAt: string | null };
}
interface NewsStatus {
  source: string;
  period: string;
  lastPublishedAt: string | null;
  lastFailure: { at: string; message: string } | null;
  itemCount: number;
}
interface Announcement {
  id: string;
  title: string;
  body: string;
  level: "info" | "warning";
  startsAt: string | null;
  endsAt: string | null;
  published: boolean;
  version: number;
}
interface Settings {
  registration: "open" | "invite" | "closed";
  oidc: { enabled: boolean; issuer: string; clientId: string; clientSecretConfigured: boolean };
  conversationRetentionDays: number;
  attachmentMaxMb: number;
  news: { publisherTokenConfigured: boolean };
  version: number;
}
interface AuditEntry {
  id: string;
  at: string;
  actorName: string;
  action: string;
  targetType: string;
  targetId: string;
  summary: string;
}

type Section = "overview" | "users" | "devices" | "content" | "settings" | "audit";
const sections: Array<[Section, string]> = [
  ["overview", "概览"],
  ["users", "用户"],
  ["devices", "设备"],
  ["content", "内容"],
  ["settings", "配置"],
  ["audit", "审计日志"],
];
let section: Section = "overview";

const when = (value: string | null | undefined) =>
  value
    ? new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false }).format(new Date(value))
    : "—";
const bytes = (value: number) => {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let n = value, i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return `${n.toFixed(n >= 10 || i === 0 ? 0 : 1)} ${units[i]}`;
};
const alert = '<p class="error" role="alert" aria-live="polite"></p>';
const formActions = (label: string) =>
  `<div class="actions wide"><button class="primary" type="submit">${label}</button><button class="secondary" type="button" data-cancel>取消</button></div>`;

function modalForm(title: string, body: string, submit: (form: HTMLFormElement, modal: HTMLDialogElement) => Promise<void>) {
  const modal = dialog(title, `<form class="form-grid">${alert}${body}</form>`);
  const form = modal.querySelector("form")!;
  modal.querySelector("[data-cancel]")?.addEventListener("click", () => modal.close());
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void submitting(form, () => submit(form, modal));
  });
  return modal;
}
const value = (form: HTMLFormElement, name: string) => String(new FormData(form).get(name) ?? "").trim();

export async function renderAdmin(
  root: HTMLElement,
  options: { onRefresh?: (refresh: () => Promise<void>) => void } = {},
): Promise<void> {
  root.innerHTML = `<div class="admin"><nav class="admin-tabs" aria-label="管理分区">${sections
    .map(([id, label]) => `<button type="button" data-section="${id}" aria-current="${section === id ? "page" : "false"}">${label}</button>`)
    .join("")}</nav>${alert}<div class="admin-body" data-admin-body><p class="loading">正在读取…</p></div></div>`;
  const body = root.querySelector<HTMLElement>("[data-admin-body]")!;
  const errorNode = root.querySelector<HTMLElement>(".admin > [role=alert]")!;
  const draw = async () => {
    errorNode.textContent = "";
    root.querySelectorAll<HTMLButtonElement>("[data-section]").forEach((b) =>
      b.setAttribute("aria-current", b.dataset.section === section ? "page" : "false"));
    try {
      await ({ overview, users, devices, content, settings, audit } as Record<Section, (n: HTMLElement, r: () => Promise<void>) => Promise<void>>)[section](body, draw);
    } catch (error) {
      body.innerHTML = `<div class="empty error-state"><p>${e(errorText(error))}</p><p class="muted small">管理接口由服务端提供；接口清单见 docs/web-redesign/admin-api.md。</p><button class="secondary" type="button" data-retry>重试</button></div>`;
      body.querySelector<HTMLButtonElement>("[data-retry]")!.onclick = () => void draw();
    }
  };
  root.querySelectorAll<HTMLButtonElement>("[data-section]").forEach((button) =>
    button.addEventListener("click", () => {
      section = button.dataset.section as Section;
      body.innerHTML = '<p class="loading">正在读取…</p>';
      void draw();
    }));
  options.onRefresh?.(draw);
  await draw();
}

async function overview(node: HTMLElement) {
  const [health, meta, data] = await Promise.all([
    request<{ ok: boolean; version: string; environment: string }>("/health"),
    request<Record<string, unknown>>("/meta").catch(() => ({} as Record<string, unknown>)),
    request<Overview>("/admin/overview"),
  ]);
  const row = (label: string, main: string, sub = "") =>
    `<div class="stat"><dt>${label}</dt><dd><strong>${main}</strong>${sub ? `<span>${sub}</span>` : ""}</dd></div>`;
  node.innerHTML = `<section class="admin-status ${health.ok ? "ok" : "down"}"><span class="status-dot" aria-hidden="true"></span><div><strong>${health.ok ? "服务运行正常" : "服务异常"}</strong><p class="muted small">版本 ${e(health.version)}，环境 ${e(health.environment)}${meta.apiVersion ? `，API ${e(meta.apiVersion)}` : ""}</p></div></section>
  <dl class="stat-grid">
    ${row("用户", String(data.users.total), `7 天内活跃 ${data.users.active7d}，停用 ${data.users.disabled}`)}
    ${row("在线会话", String(data.sessions.active))}
    ${row("设备", `${data.devices.online} / ${data.devices.total}`, "在线 / 全部")}
    ${row("会话与消息", String(data.conversations.total), `24 小时内 ${data.conversations.messages24h} 条消息`)}
    ${row("存储", bytes(data.storage.databaseBytes + data.storage.uploadsBytes), `数据库 ${bytes(data.storage.databaseBytes)}，附件 ${bytes(data.storage.uploadsBytes)}`)}
    ${row("资讯发布", when(data.news.lastPublishedAt), data.news.lastFailureAt ? `最近失败 ${when(data.news.lastFailureAt)}` : "近期无失败")}
  </dl>`;
}

async function users(node: HTMLElement, redraw: () => Promise<void>) {
  const items = await list<AdminUser>("/admin/users");
  let query = "";
  node.innerHTML = `<div class="toolbar"><label class="search-label">${icon("search", 16)}<span class="visually-hidden">搜索用户</span><input type="search" data-user-query placeholder="搜索用户名或显示名称"></label><button class="primary" type="button" data-new-user>${icon("plus", 18)}新建用户</button></div><div class="table-wrap"><table class="data-table"><thead><tr><th>用户</th><th>角色</th><th>状态</th><th>统一账号</th><th>会话 / 设备</th><th>最近活动</th><th><span class="visually-hidden">操作</span></th></tr></thead><tbody data-rows></tbody></table></div>`;
  const rows = node.querySelector<HTMLElement>("[data-rows]")!;
  const draw = () => {
    const visible = items.filter((u) => `${u.username} ${u.displayName ?? ""}`.toLowerCase().includes(query));
    rows.innerHTML = visible.map((u) => `<tr data-user="${e(u.id)}"><td><strong>${e(u.displayName || u.username)}</strong><span class="muted small">@${e(u.username)}</span></td><td>${u.role === "admin" ? '<span class="pill accent">管理员</span>' : "普通用户"}</td><td>${u.status === "active" ? '<span class="pill ok">正常</span>' : '<span class="pill overdue">已停用</span>'}</td><td>${u.oidcBound ? "已绑定" : '<span class="muted">未绑定</span>'}</td><td class="num">${u.sessionCount} / ${u.deviceCount}</td><td class="num">${when(u.lastSeenAt)}</td><td class="row-actions"><button class="secondary" type="button" data-user-edit>编辑</button><details class="menu"><summary class="secondary" aria-label="更多操作">更多</summary><div class="menu-list"><button type="button" data-user-password>重置密码</button><button type="button" data-user-signout>强制下线</button>${u.oidcBound ? '<button type="button" data-user-unbind>解除统一账号</button>' : ""}<button type="button" class="danger-text" data-user-delete>删除用户</button></div></details></td></tr>`).join("") || '<tr><td colspan="7" class="empty">没有匹配的用户。</td></tr>';
  };
  draw();
  node.querySelector<HTMLInputElement>("[data-user-query]")!.oninput = (event) => {
    query = (event.target as HTMLInputElement).value.trim().toLowerCase();
    draw();
  };
  node.querySelector<HTMLButtonElement>("[data-new-user]")!.onclick = () => {
    const id = crypto.randomUUID();
    modalForm("新建用户", `<label class="field">用户名<input name="username" required autocomplete="off"></label><label class="field">显示名称<input name="displayName"></label><label class="field">初始密码<input name="password" type="password" required minlength="8" autocomplete="new-password"></label><label class="field">角色<select name="role"><option value="user">普通用户</option><option value="admin">管理员</option></select></label>${formActions("创建用户")}`, async (form, modal) => {
      await request("/admin/users", "POST", { id, username: value(form, "username"), displayName: value(form, "displayName") || null, password: value(form, "password"), role: value(form, "role") });
      modal.close();
      notify("用户已创建。");
      await redraw();
    });
  };
  rows.addEventListener("click", (event) => {
    const target = event.target as HTMLElement;
    const user = items.find((u) => u.id === target.closest<HTMLElement>("[data-user]")?.dataset.user);
    if (!user || !target.closest("button")) return;
    const path = `/admin/users/${encodeURIComponent(user.id)}`;
    const run = async (fn: () => Promise<unknown>, done: string) => {
      try { await fn(); notify(done); await redraw(); } catch (error) { notify(errorText(error)); }
    };
    if (target.closest("[data-user-edit]"))
      modalForm(`编辑 ${user.username}`, `<label class="field">显示名称<input name="displayName" value="${e(user.displayName)}"></label><label class="field">角色<select name="role"><option value="user"${user.role === "user" ? " selected" : ""}>普通用户</option><option value="admin"${user.role === "admin" ? " selected" : ""}>管理员</option></select></label><label class="field">状态<select name="status"><option value="active"${user.status === "active" ? " selected" : ""}>正常</option><option value="disabled"${user.status === "disabled" ? " selected" : ""}>停用（无法登录）</option></select></label>${formActions("保存修改")}`, async (form, modal) => {
        await request(path, "PATCH", { displayName: value(form, "displayName") || null, role: value(form, "role"), status: value(form, "status"), baseVersion: user.version });
        modal.close();
        notify("用户已更新。");
        await redraw();
      });
    else if (target.closest("[data-user-password]"))
      modalForm(`重置 ${user.username} 的密码`, `<p class="muted small wide">重置后该用户的所有会话都会被撤销，需要重新登录。</p><label class="field">新密码<input name="password" type="password" required minlength="8" autocomplete="new-password"></label>${formActions("重置密码")}`, async (form, modal) => {
        await request(`${path}/password`, "POST", { password: value(form, "password") });
        modal.close();
        notify("密码已重置。");
        await redraw();
      });
    else if (target.closest("[data-user-signout]")) {
      if (confirm(`让 ${user.username} 的 ${user.sessionCount} 个会话全部下线？`)) void run(() => request(`${path}/sessions`, "DELETE"), "已强制下线。");
    } else if (target.closest("[data-user-unbind]")) {
      if (confirm(`解除 ${user.username} 的统一账号绑定？`)) void run(() => request(`${path}/oidc`, "DELETE"), "已解除绑定。");
    } else if (target.closest("[data-user-delete]"))
      modalForm(`删除 ${user.username}`, `<p class="wide">删除后，该用户的日程、任务、项目、会话和设备授权都会被永久删除，无法恢复。</p><label class="field wide">输入用户名 <strong>${e(user.username)}</strong> 确认<input name="confirm" required autocomplete="off"></label><div class="actions wide"><button class="danger" type="submit">永久删除</button><button class="secondary" type="button" data-cancel>取消</button></div>`, async (form, modal) => {
        if (value(form, "confirm") !== user.username) throw new Error("输入的用户名不一致。");
        await request(path, "DELETE", { baseVersion: user.version });
        modal.close();
        notify("用户已删除。");
        await redraw();
      });
  });
}

async function devices(node: HTMLElement, redraw: () => Promise<void>) {
  const items = await list<AdminDevice>("/admin/devices");
  node.innerHTML = `<div class="table-wrap"><table class="data-table"><thead><tr><th>设备</th><th>类型</th><th>所属用户</th><th>状态</th><th>能力</th><th>最近在线</th><th><span class="visually-hidden">操作</span></th></tr></thead><tbody>${items.map((d) => `<tr><td><strong>${e(d.name)}</strong><span class="muted small">${e(d.platform)}</span></td><td>${d.kind === "agent" ? "Agent" : "节点"}</td><td>@${e(d.username)}</td><td>${d.online ? '<span class="pill ok">在线</span>' : '<span class="pill">离线</span>'}</td><td class="tags">${d.capabilities.map((c) => `<span class="tag">${e(c)}</span>`).join("")}</td><td class="num">${when(d.lastSeenAt)}</td><td class="row-actions"><button class="secondary" type="button" data-revoke="${e(d.id)}">吊销</button></td></tr>`).join("") || '<tr><td colspan="7" class="empty">还没有设备连接。</td></tr>'}</tbody></table></div>`;
  node.querySelectorAll<HTMLButtonElement>("[data-revoke]").forEach((button) => (button.onclick = async () => {
    const device = items.find((d) => d.id === button.dataset.revoke)!;
    if (!confirm(`吊销“${device.name}”？设备需要重新配对才能连接。`)) return;
    button.disabled = true;
    try {
      await request(`/admin/devices/${encodeURIComponent(device.id)}`, "DELETE");
      notify("设备已吊销。");
      await redraw();
    } catch (error) { button.disabled = false; notify(errorText(error)); }
  }));
}

async function content(node: HTMLElement, redraw: () => Promise<void>) {
  const [news, notices] = await Promise.all([
    request<NewsStatus[]>("/admin/news/status"),
    list<Announcement>("/admin/announcements"),
  ]);
  const sourceName: Record<string, string> = { aihot: "AI 热点", github: "GitHub 趋势", projects: "项目动态" };
  node.innerHTML = `<section class="admin-section"><header class="section-head"><h2>资讯发布</h2></header><div class="table-wrap"><table class="data-table"><thead><tr><th>来源</th><th>周期</th><th>最近发布</th><th>条目</th><th>最近失败</th><th><span class="visually-hidden">操作</span></th></tr></thead><tbody>${news.map((n) => `<tr><td><strong>${e(sourceName[n.source] ?? n.source)}</strong></td><td>${e(n.period)}</td><td class="num">${when(n.lastPublishedAt)}</td><td class="num">${n.itemCount}</td><td>${n.lastFailure ? `<span class="pill overdue">${when(n.lastFailure.at)}</span><span class="muted small">${e(n.lastFailure.message)}</span>` : '<span class="muted">无</span>'}</td><td class="row-actions"><button class="secondary" type="button" data-republish="${e(n.source)}">${icon("refresh", 16)}重新发布</button></td></tr>`).join("")}</tbody></table></div></section>
  <section class="admin-section"><header class="section-head"><h2>公告</h2><button class="primary" type="button" data-new-notice>${icon("plus", 18)}新建公告</button></header><div class="notice-list">${notices.map((n) => `<article class="notice-card ${n.level}"><div><strong>${e(n.title)}</strong>${n.published ? '<span class="pill ok">已发布</span>' : '<span class="pill">草稿</span>'}<p>${e(n.body)}</p><p class="muted small">${n.startsAt || n.endsAt ? `${when(n.startsAt)} 至 ${when(n.endsAt)}` : "长期有效"}</p></div><div class="actions"><button class="secondary" type="button" data-edit-notice="${e(n.id)}">编辑</button><button class="secondary" type="button" data-delete-notice="${e(n.id)}">删除</button></div></article>`).join("") || '<p class="empty">还没有公告。</p>'}</div></section>`;
  node.querySelectorAll<HTMLButtonElement>("[data-republish]").forEach((button) => (button.onclick = async () => {
    button.disabled = true;
    try {
      await request(`/admin/news/${encodeURIComponent(button.dataset.republish!)}/republish`, "POST", {});
      notify("已开始重新发布。");
    } catch (error) { notify(errorText(error)); } finally { button.disabled = false; }
  }));
  const local = (iso: string | null) => (iso ? new Date(new Date(iso).getTime() - new Date(iso).getTimezoneOffset() * 60000).toISOString().slice(0, 16) : "");
  const editor = (notice?: Announcement) => {
    const id = notice?.id ?? crypto.randomUUID();
    modalForm(notice ? "编辑公告" : "新建公告", `<label class="field wide">标题<input name="title" required value="${e(notice?.title)}"></label><label class="field wide">内容<textarea name="body" rows="4" required>${e(notice?.body)}</textarea></label><label class="field">级别<select name="level"><option value="info">普通</option><option value="warning"${notice?.level === "warning" ? " selected" : ""}>重要</option></select></label><label class="field check"><input type="checkbox" name="published"${notice?.published ? " checked" : ""}>立即发布</label><label class="field">开始时间<input type="datetime-local" name="startsAt" value="${local(notice?.startsAt ?? null)}"></label><label class="field">结束时间<input type="datetime-local" name="endsAt" value="${local(notice?.endsAt ?? null)}"></label>${formActions(notice ? "保存修改" : "创建公告")}`, async (form, modal) => {
      const iso = (name: string) => (value(form, name) ? new Date(value(form, name)).toISOString() : null);
      const payload = { title: value(form, "title"), body: value(form, "body"), level: value(form, "level"), published: new FormData(form).has("published"), startsAt: iso("startsAt"), endsAt: iso("endsAt") };
      if (notice) await request(`/admin/announcements/${encodeURIComponent(id)}`, "PATCH", { ...payload, baseVersion: notice.version });
      else await request("/admin/announcements", "POST", { id, ...payload });
      modal.close();
      notify(notice ? "公告已更新。" : "公告已创建。");
      await redraw();
    });
  };
  node.querySelector<HTMLButtonElement>("[data-new-notice]")!.onclick = () => editor();
  node.querySelectorAll<HTMLButtonElement>("[data-edit-notice]").forEach((b) => (b.onclick = () => editor(notices.find((n) => n.id === b.dataset.editNotice))));
  node.querySelectorAll<HTMLButtonElement>("[data-delete-notice]").forEach((b) => (b.onclick = async () => {
    const notice = notices.find((n) => n.id === b.dataset.deleteNotice)!;
    if (!confirm(`删除公告“${notice.title}”？`)) return;
    try {
      await request(`/admin/announcements/${encodeURIComponent(notice.id)}`, "DELETE", { baseVersion: notice.version });
      notify("公告已删除。");
      await redraw();
    } catch (error) { notify(errorText(error)); }
  }));
}

async function settings(node: HTMLElement, redraw: () => Promise<void>) {
  const s = await request<Settings>("/admin/settings");
  node.innerHTML = `<form class="settings-form" data-settings>${alert}
  <fieldset><legend>注册与登录</legend><div class="form-grid">
    <label class="field">新用户注册<select name="registration"><option value="open"${s.registration === "open" ? " selected" : ""}>开放注册</option><option value="invite"${s.registration === "invite" ? " selected" : ""}>仅限邀请</option><option value="closed"${s.registration === "closed" ? " selected" : ""}>关闭注册</option></select></label>
    <label class="field check"><input type="checkbox" name="oidcEnabled"${s.oidc.enabled ? " checked" : ""}>启用统一账号登录（OIDC）</label>
    <label class="field">Issuer<input name="issuer" value="${e(s.oidc.issuer)}" placeholder="https://id.example.com"></label>
    <label class="field">Client ID<input name="clientId" value="${e(s.oidc.clientId)}"></label>
    <label class="field">Client secret<input name="clientSecret" type="password" autocomplete="off" placeholder="${s.oidc.clientSecretConfigured ? "已设置，留空则不修改" : "未设置"}"></label>
  </div></fieldset>
  <fieldset><legend>数据保留</legend><div class="form-grid">
    <label class="field">会话未活动自动删除（天）<input name="retention" type="number" min="1" max="3650" value="${s.conversationRetentionDays}" required></label>
    <label class="field">单个附件上限（MB）<input name="attachmentMaxMb" type="number" min="1" max="2048" value="${s.attachmentMaxMb}" required></label>
  </div></fieldset>
  <fieldset><legend>资讯发布</legend><div class="form-grid">
    <p class="muted small">发布脚本使用 publisher token 写入资讯。轮换后旧 token 立即失效。</p>
    <p>${s.news.publisherTokenConfigured ? '<span class="pill ok">已配置</span>' : '<span class="pill overdue">未配置</span>'} <button class="secondary" type="button" data-rotate>轮换 token</button></p>
  </div></fieldset>
  <div class="actions"><button class="primary" type="submit">保存配置</button></div></form>`;
  const form = node.querySelector<HTMLFormElement>("[data-settings]")!;
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void submitting(form, async () => {
      const secret = value(form, "clientSecret");
      await request("/admin/settings", "PATCH", {
        registration: value(form, "registration"),
        oidc: { enabled: new FormData(form).has("oidcEnabled"), issuer: value(form, "issuer"), clientId: value(form, "clientId"), ...(secret ? { clientSecret: secret } : {}) },
        conversationRetentionDays: Number(value(form, "retention")),
        attachmentMaxMb: Number(value(form, "attachmentMaxMb")),
        baseVersion: s.version,
      });
      notify("配置已保存。");
      await redraw();
    });
  });
  node.querySelector<HTMLButtonElement>("[data-rotate]")!.onclick = async () => {
    if (!confirm("轮换 publisher token？旧 token 会立即失效，需要同步更新发布脚本。")) return;
    try {
      const { token } = await request<{ token: string }>("/admin/settings/publisher-token/rotate", "POST", {});
      dialog("新的 publisher token", `<p>这个 token 只显示一次，请立即复制到发布脚本的配置中。</p><input class="token-field" readonly value="${e(token)}" aria-label="publisher token">`);
    } catch (error) { notify(errorText(error)); }
  };
}

async function audit(node: HTMLElement) {
  const items = await list<AuditEntry>("/admin/audit");
  node.innerHTML = `<div class="table-wrap"><table class="data-table"><thead><tr><th>时间</th><th>操作人</th><th>操作</th><th>对象</th><th>说明</th></tr></thead><tbody>${items.map((a) => `<tr><td class="num">${when(a.at)}</td><td>${e(a.actorName)}</td><td><code>${e(a.action)}</code></td><td>${e(a.targetType)}</td><td>${e(a.summary)}</td></tr>`).join("") || '<tr><td colspan="5" class="empty">暂无记录。</td></tr>'}</tbody></table></div>`;
}

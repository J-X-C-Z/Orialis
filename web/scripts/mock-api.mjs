// Local-only mock of the Orialis /api/v1 endpoints used by the web client.
// For UI work and screenshots when no real server is running:
//   node scripts/mock-api.mjs            # listens on 127.0.0.1:18443 (the dev proxy default)
// Any non-empty session token is accepted. Data lives in memory only.
import { createServer } from "node:http";
import { randomUUID } from "node:crypto";

const port = Number(process.env.MOCK_PORT || 18443);
const pad = (n) => String(n).padStart(2, "0");
const now = new Date();
const dayKey = (offset) => {
  const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
};
const at = (offset, hour, minute = 0) =>
  new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset, hour, minute).toISOString();

let version = 1;
const entity = (fields) => ({ id: randomUUID(), version: version++, ...fields });
const schedule = (title, offset, start, end, extra = {}) => entity({
  title, description: null, location: null, allDay: false, important: false, reminderMinutes: 15,
  startAt: at(offset, ...start), endAt: at(offset, ...end), ...extra,
});

const projects = [
  entity({ name: "Orialis 2.0 发布", goal: "年底前发布多设备同步与 Agent 中枢", description: "协调服务端、移动端和网页端的发布节奏。", status: "active", due: dayKey(26), color: "#3978D0", startDate: dayKey(-40) }),
  entity({ name: "家庭旅行：京都", goal: "订好住宿和三天行程", description: null, status: "active", due: dayKey(48), color: "#C79B56", startDate: dayKey(-5) }),
  entity({ name: "读书计划", goal: "每月两本", description: "以纸质书为主，记录摘录。", status: "completed", due: dayKey(-3), color: "#82A68D", startDate: dayKey(-90) }),
];
const [launch, trip] = projects;
const task = (title, extra = {}) => entity({ title, notes: null, completed: false, due: null, dueTime: null, important: null, urgent: null, projectId: null, ...extra });
const tasks = [
  task("确认消息中枢部署配置", { due: dayKey(-1), dueTime: "18:00", important: true, urgent: true, projectId: launch.id }),
  task("回复设计评审意见", { due: dayKey(0), dueTime: "16:30", important: true, projectId: launch.id, notes: "重点看移动端日程页" }),
  task("预订京都町屋民宿", { due: dayKey(0), urgent: true, projectId: trip.id }),
  task("整理 Agent 基准测试结果", { due: dayKey(3), important: true, projectId: launch.id }),
  task("给妈妈打电话", { due: dayKey(1), dueTime: "20:00" }),
  task("换护照照片", { due: dayKey(9), projectId: trip.id }),
  task("清理旧设备授权"),
  task("读完《置身事内》", { completed: true, due: dayKey(-4) }),
  task("更新发布说明草稿", { completed: true, due: dayKey(-2), projectId: launch.id }),
];
const schedules = [
  schedule("晨跑", 0, [7, 0], [7, 45], { location: "滨江步道" }),
  schedule("产品周会", 0, [10, 0], [11, 0], { important: true, location: "会议室 3 / 线上" }),
  schedule("午餐 · 和 Lin", 0, [12, 15], [13, 15], { location: "山葵小馆" }),
  schedule("深度工作：同步协议", 0, [14, 0], [16, 0], { description: "关闭通知" }),
  schedule("瑜伽课", 0, [19, 30], [20, 30]),
  schedule("设计评审", 1, [15, 0], [16, 0], { important: true }),
  schedule("牙医复诊", 2, [9, 30], [10, 15], { location: "仁和口腔" }),
  schedule("发布演练", 3, [14, 0], [17, 0], { important: true }),
  schedule("周末市集", 5, [10, 0], [12, 0]),
  entity({ title: "上海出差", description: null, location: "上海", allDay: true, important: false, reminderMinutes: null, startAt: at(-1, 0), endAt: at(1, 0) }),
  schedule("家庭聚餐", -2, [18, 30], [20, 30]),
  schedule("季度复盘", 9, [9, 0], [11, 30], { important: true }),
];
const conversations = [
  entity({ title: "日常助手", isDefault: true }),
  entity({ title: "京都行程规划", isDefault: false }),
  entity({ title: "发布清单", isDefault: false }),
];
const messages = new Map(conversations.map((c) => [c.id, []]));
const say = (conversation, role, content, minutesAgo) =>
  messages.get(conversation.id).push({ id: randomUUID(), conversationId: conversation.id, role, content, createdAt: new Date(Date.now() - minutesAgo * 60000).toISOString() });
say(conversations[0], "user", "明天上午还有空吗？想约牙医。", 42);
say(conversations[0], "assistant", "明天上午 9:00–12:00 没有安排。下午 3 点有设计评审，建议把牙医约在 9:30 左右，留出路上的时间。", 41);
say(conversations[0], "user", "好，帮我记一个提醒：出门前带上医保卡。", 40);
say(conversations[0], "assistant", "已记下。我会在明早 8:45 提醒你带医保卡。", 39);
say(conversations[1], "user", "第一天想去伏见稻荷，人少一点的时间是？", 300);
say(conversations[1], "assistant", "清晨 7 点前或傍晚 5 点后人最少。建议第一天早起，结束后去东福寺赏枫。", 299);

const ago = (minutes) => new Date(Date.now() - minutes * 60000).toISOString();
const users = [
  entity({ username: "jxcz", displayName: "主人", role: "admin", status: "active", oidcBound: true, createdAt: ago(60 * 24 * 200), lastSeenAt: ago(2), sessionCount: 3, deviceCount: 4 }),
  entity({ username: "lin", displayName: "Lin", role: "user", status: "active", oidcBound: true, createdAt: ago(60 * 24 * 40), lastSeenAt: ago(60 * 5), sessionCount: 1, deviceCount: 2 }),
  entity({ username: "mom", displayName: "妈妈", role: "user", status: "active", oidcBound: false, createdAt: ago(60 * 24 * 30), lastSeenAt: ago(60 * 26), sessionCount: 1, deviceCount: 1 }),
  entity({ username: "test-bot", displayName: null, role: "user", status: "disabled", oidcBound: false, createdAt: ago(60 * 24 * 12), lastSeenAt: null, sessionCount: 0, deviceCount: 0 }),
];
const device = (name, username, kind, platform, online, minutes, capabilities) =>
  ({ id: randomUUID(), userId: users.find((u) => u.username === username).id, username, name, kind, platform, online, lastSeenAt: ago(minutes), capabilities });
const devices = [
  device("书房 Mac mini", "jxcz", "agent", "macOS 16", true, 0, ["hermes", "screen-memory", "shell"]),
  device("Pixel 10", "jxcz", "node", "Android 17", true, 3, ["location", "notifications"]),
  device("办公室 ThinkPad", "jxcz", "agent", "Windows 11", false, 60 * 14, ["hermes", "shell"]),
  device("iPad", "lin", "node", "iPadOS 26", false, 60 * 30, ["notifications"]),
  device("Lin 的笔记本", "lin", "agent", "Ubuntu 26.04", true, 1, ["hermes"]),
];
const announcements = [
  entity({ title: "12 月 8 日凌晨维护", body: "服务端升级到 2.0，预计中断 20 分钟。", level: "warning", startsAt: at(2, 0), endsAt: at(4, 0), published: true }),
  entity({ title: "新的网页端", body: "网页端已改版，支持深色模式。", level: "info", startsAt: null, endsAt: null, published: false }),
];
let settings = { registration: "invite", oidc: { enabled: true, issuer: "https://id.example.com", clientId: "orialis-web", clientSecretConfigured: true }, conversationRetentionDays: 7, attachmentMaxMb: 50, news: { publisherTokenConfigured: true }, version: 3 };
const audit = [
  ["user.update", "user", "将 test-bot 设为停用"],
  ["settings.update", "settings", "注册方式改为仅限邀请"],
  ["device.revoke", "device", "吊销 旧 iPhone"],
  ["news.republish", "news", "重新发布 GitHub 趋势"],
  ["user.create", "user", "创建用户 mom"],
].map(([action, targetType, summary], i) => ({ id: randomUUID(), at: ago(60 * (i * 9 + 1)), actorId: users[0].id, actorName: "主人", action, targetType, targetId: randomUUID(), summary }));
function admin(req, res, parts, body) {
  const [, area, id, sub] = parts;
  if (area === "overview") return send(res, 200, { users: { total: users.length, active7d: 3, disabled: users.filter((u) => u.status === "disabled").length }, sessions: { active: 5 }, devices: { total: devices.length, online: devices.filter((d) => d.online).length }, conversations: { total: conversations.length, messages24h: 38 }, storage: { databaseBytes: 48_300_000, uploadsBytes: 1_240_000_000 }, news: { lastPublishedAt: ago(35), lastFailureAt: ago(60 * 20) } });
  if (area === "users") {
    if (!id) {
      if (req.method === "GET") return send(res, 200, page(users));
      const user = entity({ username: body.username, displayName: body.displayName, role: body.role, status: "active", oidcBound: false, createdAt: new Date().toISOString(), lastSeenAt: null, sessionCount: 0, deviceCount: 0 });
      users.push(user);
      return send(res, 201, user);
    }
    const index = users.findIndex((u) => u.id === id);
    if (index < 0) return send(res, 404, { error: "not found" });
    if (sub === "sessions") { users[index].sessionCount = 0; return send(res, 204); }
    if (sub === "oidc") { users[index].oidcBound = false; return send(res, 204); }
    if (sub === "password") { users[index].sessionCount = 0; return send(res, 204); }
    if (req.method === "DELETE") { users.splice(index, 1); return send(res, 204); }
    const { baseVersion, ...patch } = body;
    users[index] = { ...users[index], ...patch, version: version++ };
    return send(res, 200, users[index]);
  }
  if (area === "devices") {
    if (!id) return send(res, 200, page(devices));
    devices.splice(devices.findIndex((d) => d.id === id), 1);
    return send(res, 204);
  }
  if (area === "news") {
    if (id === "status") return send(res, 200, [
      { source: "aihot", period: "每小时", lastPublishedAt: ago(35), lastFailure: null, itemCount: 42 },
      { source: "github", period: "每日", lastPublishedAt: ago(60 * 9), lastFailure: { at: ago(60 * 20), message: "GitHub API 速率限制（403）" }, itemCount: 25 },
      { source: "projects", period: "每日", lastPublishedAt: ago(60 * 11), lastFailure: null, itemCount: 8 },
    ]);
    return send(res, 202, { taskId: randomUUID() });
  }
  if (area === "announcements") {
    if (!id) {
      if (req.method === "GET") return send(res, 200, page(announcements));
      const item = { ...body, id: body.id || randomUUID(), version: version++ };
      announcements.push(item);
      return send(res, 201, item);
    }
    const index = announcements.findIndex((a) => a.id === id);
    if (req.method === "DELETE") { announcements.splice(index, 1); return send(res, 204); }
    const { baseVersion, ...patch } = body;
    announcements[index] = { ...announcements[index], ...patch, version: version++ };
    return send(res, 200, announcements[index]);
  }
  if (area === "settings") {
    if (id === "publisher-token") return send(res, 200, { token: "opt_" + randomUUID().replaceAll("-", "") });
    if (req.method === "GET") return send(res, 200, settings);
    const { baseVersion, oidc, ...patch } = body;
    const { clientSecret, ...oidcRest } = oidc ?? {};
    settings = { ...settings, ...patch, oidc: { ...settings.oidc, ...oidcRest, clientSecretConfigured: settings.oidc.clientSecretConfigured || Boolean(clientSecret) }, version: version++ };
    return send(res, 200, settings);
  }
  if (area === "audit") return send(res, 200, page(audit));
  return send(res, 404, { error: "not found" });
}

const collections = { schedules, tasks, projects };
function send(res, status, body) {
  res.writeHead(status, body === undefined ? {} : { "Content-Type": "application/json" });
  res.end(body === undefined ? undefined : JSON.stringify(body));
}
const page = (items) => ({ items, nextCursor: null, hasMore: false });
async function readBody(req) {
  let raw = "";
  for await (const chunk of req) raw += chunk;
  return raw ? JSON.parse(raw) : {};
}

createServer(async (req, res) => {
  const url = new URL(req.url, "http://mock");
  const path = url.pathname.replace(/^\/api\/v1/, "");
  const parts = path.split("/").filter(Boolean);
  if (path === "/health") return send(res, 200, { ok: true, service: "orialis-server", version: "1.5.1", environment: "mock" });
  if (path === "/meta") return send(res, 200, { service: "orialis-server", apiVersion: "v1", environment: "mock" });
  if (!req.headers.authorization && !path.startsWith("/auth/oidc"))
    return send(res, 401, { error: "unauthorized" });
  const body = req.method === "GET" ? {} : await readBody(req);
  if (path === "/auth/session") return send(res, 200, { userId: users[0].id, username: "jxcz", displayName: "主人", role: process.env.MOCK_ROLE || "admin" });
  if (parts[0] === "admin") return admin(req, res, parts, body);
  if (path === "/auth/logout") return send(res, 204);
  if (path === "/auth/oidc/start") return send(res, 200, { url: "/#oidc-error" });
  if (path === "/auth/oidc/exchange") return send(res, 200, { accessToken: "demo-session" });
  if (parts[0] === "projects" && parts[2] === "summary") {
    const own = tasks.filter((t) => t.projectId === parts[1]);
    const done = own.filter((t) => t.completed).length;
    const next = own.filter((t) => !t.completed).sort((a, b) => (a.due ?? "9").localeCompare(b.due ?? "9"))[0] ?? null;
    return send(res, 200, { totalTasks: own.length, completedTasks: done, totalMilestones: 3, completedMilestones: 1, progress: own.length ? (done / own.length) * 100 : 0, nextAction: next });
  }
  if (parts[0] === "conversations") {
    if (parts.length === 1 && req.method === "GET") return send(res, 200, conversations);
    if (parts.length === 1) {
      const item = entity({ title: body.title, isDefault: false });
      if (body.id) item.id = body.id;
      conversations.push(item);
      messages.set(item.id, []);
      return send(res, 201, item);
    }
    if (parts.length === 2 && req.method === "DELETE") {
      conversations.splice(conversations.findIndex((c) => c.id === parts[1]), 1);
      return send(res, 204);
    }
    const thread = messages.get(parts[1]);
    if (!thread) return send(res, 404, { error: "not found" });
    if (req.method === "GET") return send(res, 200, page(thread));
    const sent = { id: body.id || randomUUID(), conversationId: parts[1], role: "user", content: body.content, createdAt: new Date().toISOString() };
    thread.push(sent);
    setTimeout(() => thread.push({ id: randomUUID(), conversationId: parts[1], role: "assistant", content: `收到：“${body.content}”。这是本地模拟回复。`, createdAt: new Date().toISOString() }), 1500);
    return send(res, 201, sent);
  }
  const items = collections[parts[0]];
  if (!items) return send(res, 404, { error: "not found" });
  if (parts.length === 1 && req.method === "GET") return send(res, 200, page(items));
  if (parts.length === 1 && req.method === "POST") {
    const item = { ...body, id: body.id || randomUUID(), version: version++ };
    items.push(item);
    return send(res, 201, item);
  }
  const index = items.findIndex((item) => item.id === parts[1]);
  if (index < 0) return send(res, 404, { error: "not found" });
  if (req.method === "DELETE") {
    items.splice(index, 1);
    return send(res, 204);
  }
  const { baseVersion, ...patch } = body;
  if (baseVersion !== undefined && baseVersion !== items[index].version) return send(res, 409, { error: "conflict" });
  items[index] = { ...items[index], ...patch, version: version++ };
  return send(res, 200, items[index]);
}).listen(port, "127.0.0.1", () => console.log(`Orialis mock API on http://127.0.0.1:${port}`));

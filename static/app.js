// 舰桥前端的外壳（总计划 M8 收尾：24 页都在 static/views/<页>.js，由 core/shell.js 载入、经 window.BridgeShell.use 接进来）。
// 这里只管全站共用的：导航（平铺 / 6 组）、页眉、和 ubuntu 的连接状态、告警「知道了」的记录、侧栏「待你决定」（审批卡）、蜘蛛的八条腿、键盘、复制、提示条。
// 页面模块经 window.BridgeShell 拿这些（views / go / status / alertHidden / head / nav / tabName / acks / cards / refresh / use）。
// 新增页签 = static/views/<页>.js 一个模块 + core/shell.js 的 PAGES + 这里的 TABS / TAB_GROUP + index.html 的 <section id="view-…"> + 它所属插件的 plugin.toml 的 pages（rust/kernel/plugins/，阶段 2）。
"use strict";

const vesselProfile = document.body.dataset.profile === "vessel";
const state = {
  status: null, tab: "overview", busy: false,
  acks: {}, decisions: { projects: {} }, commit: null, cards: null,
};
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const HOSTS = ["ubuntu", "mac", "win-desktop", "win-laptop"];

function ago(ts) {
  if (!ts) return "—";
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 90) return Math.round(s) + " 秒前";
  if (s < 5400) return Math.round(s / 60) + " 分钟前";
  if (s < 172800) return Math.round(s / 3600) + " 小时前";
  if (s < 86400 * 60) return Math.round(s / 86400) + " 天前";
  return new Date(ts * 1000).toLocaleDateString("zh-CN");
}

function copyText(t) {
  const ta = $("#clip"); ta.value = t; ta.select();
  try { document.execCommand("copy"); toast("已复制：" + t); } catch { toast("复制失败，请手动选择"); }
}
function toast(msg) {
  let el = $("#toast"); if (!el) { el = document.createElement("div"); el.id = "toast"; el.className = "toast"; document.body.appendChild(el); }
  el.textContent = msg; el.hidden = false; clearTimeout(el._t); el._t = setTimeout(() => (el.hidden = true), 2200);
}
document.addEventListener("click", (e) => { const b = e.target.closest("[data-copy]"); if (b) copyText(b.dataset.copy); });

async function getJSON(url) {
  const r = await fetch(url);
  if (r.status === 401) location.reload();   // 登录过期（只有设了口令、不在白名单里的设备会遇到）：刷新出登录页
  return r.json();
}
async function post(url, body) {   // 写操作都带 X-Bridge 头（服务端据此拒绝别的网页借浏览器发来的请求）
  const r = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json", "X-Bridge": "1" }, body: JSON.stringify(body) });
  if (r.status === 401) location.reload();
  const j = await r.json().catch(() => ({ ok: false, error: `HTTP ${r.status}` }));
  if (!j.ok) throw new Error(j.error || `HTTP ${r.status}`);
  return j;
}

// ---------- 告警「知道了」的记录：页眉、侧栏的严重告警数，今天页、实时页经 BridgeShell.alertHidden 用 ----------
const KINDS = {
  offline: "连不上", disk: "磁盘空间", backup: "备份异常", "collect-error": "采集失败", "env-stale": "环境数据过期",
  "broken-git": "空 .git（没有版本记录）", "empty-repo": "空仓库（从没提交）", unpushed: "有提交没推送",
  "dirty-stale": "长期没提交的改动", "handoff-stale": "交接记录过期", dupscan: "查重",
  "disk-health": "中枢硬盘健康", protect: "正本镜像", memory: "内存与负载", job: "长任务",
  sync: "和正本对不上", work: "开工了没收工", offload: "可以移走的工作副本", feedback: "新的 bug / 需求", sysdisk: "系统盘太满", tailscale: "Tailscale", scan: "文件索引没更新", addr: "地址变了", proxy: "中枢代理", other: "其他",
};
const LEVEL = { crit: 0, warn: 1, info: 2 };
function alertKind(a) {   // 新版 kit-status 自带 kind；旧版按标题推断
  if (a.kind && KINDS[a.kind]) return a.kind;
  const t = a.title || "";
  for (const [re, k] of [[/连不上/, "offline"], [/快满了|空间偏紧/, "disk"], [/环境数据过期/, "env-stale"], [/采集失败/, "collect-error"], [/^备份/, "backup"],
    [/没有版本记录/, "broken-git"], [/空仓库/, "empty-repo"], [/未提交改动/, "dirty-stale"], [/没推送/, "unpushed"], [/交接记录/, "handoff-stale"], [/查重/, "dupscan"]]) if (re.test(t)) return k;
  return "other";
}
const alertKey = (a) => a.key || [alertKind(a), a.where || "", (a.title || "").replace(/\d+/g, "#"), (a.detail || "").replace(/\d+(\.\d+)?/g, "#").slice(0, 200)].join("|");
function alertHidden(a) {
  const k = state.acks[alertKey(a)];
  if (!k) return false;
  return k.mode === "until" || LEVEL[a.level] >= LEVEL[k.sig || "crit"];   // "知道了"：变得更严重时重新出现
}

// ---------- 审批卡（/api/cards，见 cards.py）：要人拍板的事，点了就往下走 ----------
async function loadCards() {
  try { state.cards = await getJSON("/api/cards"); } catch (e) { state.cards = null; }
  if (state.tab === "overview" || state.tab === "jamie") render(); else renderDecide();
}

// ---------- 金色闪卡（用户 11-13：要你定的事在舰桥里是金色动态闪卡；样式在 app.css 末尾）：指针在卡上时跟着微微倾斜、高光跟着走；减少动态 / 触屏不动 ----------
const FLASH_STILL = window.matchMedia ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;
document.addEventListener("pointermove", (e) => {
  const c = e.target.closest ? e.target.closest(".flash") : null;
  if (!c || e.pointerType === "touch" || FLASH_STILL?.matches) return;
  const r = c.getBoundingClientRect(), x = (e.clientX - r.left) / r.width, y = (e.clientY - r.top) / r.height;
  c.style.setProperty("--ry", `${((x - 0.5) * 8).toFixed(2)}deg`);
  c.style.setProperty("--rx", `${((0.5 - y) * 6).toFixed(2)}deg`);
  c.style.setProperty("--mx", `${(x * 100).toFixed(1)}%`);
  c.style.setProperty("--my", `${(y * 100).toFixed(1)}%`);
}, { passive: true });
document.addEventListener("pointerout", (e) => {
  const c = e.target.closest ? e.target.closest(".flash") : null;
  if (c && !c.contains(e.relatedTarget)) { c.style.removeProperty("--rx"); c.style.removeProperty("--ry"); }
});
// 新卡发牌入场、选了翻面、点的地方迸一点金粉（用户 11-13 选的动效）；今天页（views/overview.js）也经 globalThis.BridgeFlash 用同一套
const FLASH_SEEN = new Set();
const BridgeFlash = globalThis.BridgeFlash = {
  deal(key, i = 0) {   // 第一次画这张卡：回 class（flash-deal + 错开的延迟档 flash-d0…6）；画过的回空串，不再动
    if (FLASH_SEEN.has(key)) return "";
    FLASH_SEEN.add(key);
    return ` flash-deal flash-d${Math.min(Math.max(0, i), 6)}`;
  },
  burst(box, el) {
    if (!box || !el || FLASH_STILL?.matches) return;
    const r = box.getBoundingClientRect(), b = el.getBoundingClientRect(), x = b.left - r.left + b.width / 2, y = b.top - r.top + b.height / 2;
    for (let i = 0; i < 12; i++) {
      const s = document.createElement("i"), a = (Math.PI * 2 * i) / 12, d = 30 + Math.random() * 30;
      s.className = "flash-spark"; s.style.left = x + "px"; s.style.top = y + "px";
      s.style.setProperty("--dx", `${Math.cos(a) * d}px`); s.style.setProperty("--dy", `${Math.sin(a) * d}px`);
      box.appendChild(s); setTimeout(() => s.remove(), 900);
    }
  },
  flip(box, html) {   // 翻到背面：转 90° → 换成背面的内容 → 转回来；减少动态时直接换
    return new Promise((done) => {
      if (!box) return done();
      const back = () => { box.innerHTML = `<div class="flash-back">${html}</div>`; };
      if (FLASH_STILL?.matches || !box.animate) { back(); return setTimeout(done, 300); }
      const a = box.animate([{ transform: "perspective(800px) rotateY(0deg)" }, { transform: "perspective(800px) rotateY(90deg)" }], { duration: 180, easing: "ease-in" });
      a.onfinish = () => {
        back();
        const b = box.animate([{ transform: "perspective(800px) rotateY(-90deg)" }, { transform: "perspective(800px) rotateY(0deg)" }], { duration: 240, easing: "ease-out" });
        b.onfinish = () => setTimeout(done, 450);
      };
    });
  },
  chosen(label, note = "舰桥照做；agent 下次开工读得到") { return `<span class="flash-badge">已决定</span><b>你选了：${esc(label)}</b><span class="small">${esc(note)}</span>`; },
};
// agent 开的卡（kind ask）每个选项带一句说明：列在卡上，推荐的那项打 ★（同 core/ui.js 的 flashOpts）
const flashOpts = (c) => ((c.options || []).some((o) => o.desc)
  ? `<ul class="flash-opts small">${c.options.map((o) => `<li>${c.rec?.key === o.key ? "★ " : ""}<b>${esc(o.label)}</b>${o.desc ? `：${esc(o.desc)}` : ""}</li>`).join("")}</ul>` : "");

// ---------- 侧栏「待你决定」（用户 11-04）：每张审批卡用人话说一遍（服务端 say），在这里点选项、回一句话；你处理过的留在上面，像聊天 ----------
const DECIDE = { open: false, drafts: {}, recArm: false };
try { DECIDE.open = localStorage.getItem("decide-open") === "1"; } catch (e) { /* 存不了就每次收着 */ }
function renderDecide() {
  if (vesselProfile) return;
  const bar = $("#decide-bar"), fab = $("#decide-fab");
  if (!bar) return;
  const open = state.cards?.open || [], n = open.length;
  $("#decide-count").textContent = n ? String(n) : "";
  fab.classList.toggle("has", n > 0);
  fab.setAttribute("aria-expanded", String(DECIDE.open));
  bar.hidden = !DECIDE.open;
  if (!DECIDE.open) { DECIDE.html = ""; return; }
  if (bar.contains(document.activeElement) && document.activeElement.matches("textarea")) return;   // 正在回话：别把字冲掉，打完再刷新
  $("#decide-sub").textContent = n ? `${n} 件等你` : "现在没有要你拍板的事";
  const label = (c) => (c.options || []).find((o) => o.key === c.choice)?.label || c.choice;
  const past = (state.cards?.recent || []).slice(0, 8).reverse().map((c) => c.choice
    ? `<div class="dm me"><div class="dm-who">你 · ${ago(c.decided_at)}</div><div class="dm-text">${esc(label(c))}${c.text ? `：${esc(c.text)}` : ""}<div class="small muted">${esc(c.title)}</div></div></div>`
    : `<div class="dm sys"><div class="dm-text small muted">${esc(c.title)}：${esc(c.note || "已经处理了")} · ${ago(c.decided_at)}</div></div>`).join("");
  const now = open.slice().reverse().map((c, i) => {
    const reply = c.options.some((o) => o.key === "continue");
    return `<div class="dm flash${BridgeFlash.deal("side:" + c.id, i)}" data-card="${esc(c.id)}"><div class="dm-who"><span class="flash-badge">待你决定</span> ${esc(c.source || "审批")} · ${ago(c.created)}</div>
      <div class="dm-text">${esc(c.say || `${c.title}\n${c.reason || ""}`)}</div>${flashOpts(c)}
      ${reply ? `<label class="card-reply">回一句话（可选）<textarea class="card-text" rows="2" maxlength="2000" data-draft="${esc(c.id)}">${esc(DECIDE.drafts[c.id] || "")}</textarea></label>` : ""}
      ${c.rec ? `<div class="rec-why small"><svg class="ic" aria-hidden="true"><use href="#i-sparkle"/></svg><span>推荐「${esc(c.rec.label)}」${c.rec.why ? `：${esc(c.rec.why)}` : ""}</span></div>` : ""}
      <div class="filters">${c.options.map((o) => { const rec = c.rec?.key === o.key;   // 推荐的是主按钮（同 core/ui.js 的 cardOptions）
        return `<button type="button" class="btn sm${rec ? " primary" : o.danger ? " danger-line" : ""}" data-card-choice="${esc(o.key)}">${esc(o.label)}${rec ? `<span class="rec-tag">推荐</span>` : ""}</button>`; }).join("")}
        ${c.link && c.link !== "#overview" ? `<a class="link small" href="${esc(c.link)}">看详情</a>` : ""}</div></div>`;
  }).join("");
  const recs = open.filter((c) => c.rec), recCnt = {};
  recs.forEach((c) => { recCnt[c.rec.label] = (recCnt[c.rec.label] || 0) + 1; });
  const recSum = Object.entries(recCnt).map(([k, v]) => `${k} ${v}`).join(" · ");
  const recBtn = recs.length ? `<div class="dm sys"><button type="button" class="btn sm primary" data-rec-all title="${esc(recSum)}">${DECIDE.recArm ? `确认：${esc(recSum)}` : `全部按推荐（${recs.length}）`}</button></div>` : "";
  const list = $("#decide-list"), html = past + (now ? now + recBtn : `<div class="dm sys"><div class="dm-text small muted">都处理完了。新出的事会在这里说，也会推到手机。</div></div>`);
  if (html === DECIDE.html) return;   // 别的页面一直在重画：内容没变就不动（不然读到一半被拉回底部）
  DECIDE.html = html;
  list.innerHTML = html;
  list.scrollTop = list.scrollHeight;
  $$("#decide-list [data-card-choice]").forEach((b) => b.addEventListener("click", () => { delete DECIDE.drafts[b.closest("[data-card]").dataset.card]; cardDecide(b, b.dataset.cardChoice); }));
  $("#decide-list [data-rec-all]")?.addEventListener("click", () => recAllDecide(recs));
  $$("#decide-list [data-draft]").forEach((t) => t.addEventListener("input", () => { DECIDE.drafts[t.dataset.draft] = t.value; }));
  $$("#decide-list [data-draft]").forEach((t) => t.addEventListener("blur", () => setTimeout(renderDecide, 300)));
}
function toggleDecide(open) {
  DECIDE.open = open;
  try { localStorage.setItem("decide-open", open ? "1" : "0"); } catch (e) { /* 只是记住开没开 */ }
  renderDecide();
  if (open) { loadCards(); $("#decide-close")?.focus(); } else $("#decide-fab")?.focus();
}
$("#decide-fab")?.addEventListener("click", () => toggleDecide(!DECIDE.open));
$("#decide-close")?.addEventListener("click", () => toggleDecide(false));
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && DECIDE.open && $("#more-sheet").hidden) toggleDecide(false); });
async function recAllDecide(recs) {   // 侧栏的「全部按推荐」：点两下，第一下按钮上列出要做什么
  if (!DECIDE.recArm) { DECIDE.recArm = true; renderDecide(); setTimeout(() => { if (DECIDE.recArm) { DECIDE.recArm = false; renderDecide(); } }, 6000); return; }
  DECIDE.recArm = false;
  try {
    const j = await post("/api/cards/decide_rec", { items: recs.map((c) => ({ id: c.id, choice: c.rec.key })) });
    state.cards = j; toast(`按推荐处理了 ${j.done.length} 张${j.failed.length ? `，${j.failed.length} 张没成：${j.failed[0].error}` : ""}`);
  } catch (e) { toast("没处理成：" + e.message); }
  render();
  if (state.tab === "overview") OWN_DATA.overview?.();
}
async function cardDecide(el, choice) {   // 侧栏「待你决定」上点了选项：迸一点金粉、翻到背面写「你选了…」，同时发出去
  const box = el.closest("[data-card]"), text = box.querySelector(".card-text")?.value || "", id = box.dataset.card;
  const label = (state.cards?.open || []).find((c) => c.id === id)?.options.find((o) => o.key === choice)?.label || choice;
  BridgeFlash.burst(box, el);
  const req = post("/api/cards/decide", { id, choice, text });
  await BridgeFlash.flip(box, BridgeFlash.chosen(label));
  try { state.cards = await req; toast("已处理"); } catch (e) { toast("没处理成：" + e.message); }
  DECIDE.html = "";   // 翻过面的卡要按最新的卡重画（没处理成就翻回来）
  render();
  if (state.tab === "overview") OWN_DATA.overview?.();   // 今天页的待办、值班跟着刷新
}

// 项目决策：项目页（static/views/projects.js）改了状态 / 优先级 / 备注，这边记下；load() 每分钟取一次再发给今天页、项目页
document.addEventListener("bridge:decisions", (e) => {   // 新结构的项目页（static/views/projects.js）改了状态 / 优先级 / 备注：这边的页眉、今天页跟着变
  state.decisions = e.detail.decisions || {}; state.commit = e.detail.commit;
  if (state.status) renderHead();
});
getJSON("/api/whoami").then((j) => {
  $("#logout").hidden = j.auth !== "cookie" && !j.owner;   // 用口令登录过的（不在白名单里的设备，或解锁了私有仓的你）才有"退出登录"
  $("#m-logout").hidden = !vesselProfile || $("#logout").hidden;
  $("#unlock").hidden = !j.can_unlock || j.owner;   // 仓库可见性：白名单里的地址默认只看公开仓，输口令看全部（没设口令就没有这个入口）
}).catch(() => {});
for (const button of $$("#logout, #m-logout")) button.addEventListener("click", async () => {
  button.disabled = true;
  try { await post("/api/logout", {}); location.reload(); }
  catch { button.disabled = false; toast("退出失败，请重试"); }
});

const TABS = [
  // 一行说明：照 shadcn 的 CardDescription，十几个字说这页是什么（11-12 v10.1 缩短；更早的对照见 docs/decisions/2026-11-11-词表.md）
  ["live", "实时", "main", "Live", "四台此刻在跑什么"],
  ["overview", "今天", "main", "Today", "要你处理的事"],
  ["monitor", "监控", "main", "Monitor", "内存、连通和延迟"],
  ["projects", "项目", "main", "Projects", "仓库按项目归在一起"],
  ["flow", "流程", "main", "Workflow", "开工、收工、换机器接着做"],
  ["activity", "动态", "main", "Activity", "最近的提交"],
  ["tasks", "任务", "main", "Tasks", "给 agent 发任务卡"],
  ["feedback", "反馈", "main", "Feedback", "bug 和需求"],
  ["jamie", "Jamie 线", "main", "Jamie", "交回和信件"],
  ["nodes", "节点", "main", "Nodes", "配对和管理新电脑"],
  ["proxy", "代理", "main", "Proxy", "代理节点、延迟和流量"],
  ["net", "本机网络", "main", "Local Net", "本机 VPS、Tailscale 状态与操作"],
  ["roles", "角色", "main", "Roles", "给 agent 装技能组"],
  ["memory", "记忆", "main", "Memory", "agent 记下的结论"],
  ["radar", "风向", "main", "Radar", "高手怎么用 agent：新闻、项目和代码"],
  ["files", "文件", "main", "Files", "在四台上找文件"],
  ["space", "空间", "main", "Space", "每块盘被谁占了"],
  ["clean", "清理", "keep", "Cleanup", "重复文件留哪份"],
  ["curate", "去留", "keep", "Curate", "数据集和目录的去留"],
  ["backup", "备份", "keep", "Backup", "数据有几份、在哪"],
  ["env", "环境", "keep", "Environment", "系统、agent、服务和端口"],
  ["migrate", "整理进度", "keep", "Migration", "整理到哪一步"],
  ["roadmap", "计划", "keep", "Roadmap", "计划和进度"],
  ["tools", "工具箱", "keep", "Toolbox", "能清的产物和大目录"],
  ["settings", "设置", "keep", "Settings", "阈值、机器、扫描范围"],
  ["plugins", "插件", "keep", "Plugins", "功能套件开不开"],   // 阶段 2：套件开关（GET / POST /api/plugins，Rust 内核）
].map(([id, name, group, en, sub]) => ({ id, name, group, en, sub }));
const PHONE_TABS = ["live", "overview", "projects", "tasks"];   // 手机底栏的前四个；其余在"更多"里
// ---------- 7 组导航 + 「今天」页（总计划 M2）：默认开（11-12）；config 的 nav_groups 设 false 换回平铺（GET /api/ui）；地址带 ?nav=groups / ?nav=flat 只对这个浏览器生效 ----------
const GROUPS = [["today", "今天", "Today", "现在要我做什么", "overview"], ["work", "协作", "Work", "让 agent 干活", "tasks"],
  ["radar", "风向", "Radar", "高手怎么用 agent：新闻、项目和代码", "radar"], ["machines", "机器", "Machines", "机器好不好", "monitor"],
  ["projects", "项目", "Projects", "项目到哪了", "projects"], ["files", "文件", "Files", "东西在哪、能删什么", "files"], ["settings", "设置", "Settings", "阈值、机器清单、扫描范围", "settings"]]
  .map(([id, name, en, q, ic]) => ({ id, name, en, q, ic }));
const TAB_GROUP = { overview: "today", jamie: "work", tasks: "work", roles: "work", memory: "work", radar: "radar",
  live: "machines", monitor: "machines", nodes: "machines", proxy: "machines", net: "machines", env: "machines", backup: "machines",
  projects: "projects", flow: "projects", activity: "projects", feedback: "projects", roadmap: "projects",
  files: "files", space: "files", clean: "files", curate: "files", migrate: "files", tools: "files", settings: "settings", plugins: "settings" };
const PHONE_GROUPS = ["today", "work", "machines", "projects"];   // 手机底栏：这四组 + 更多（文件、设置和全部页）
const groupOf = (tab) => TAB_GROUP[tab] || "settings";
const tabFromHash = (h) => { const id = String(h || "").replace(/^#/, "").split("?")[0]; return id === "today" ? "overview" : id; };   // #today = 总览；#projects?project=… 取 ? 前面
const NAV = { groups: false, local: "", last: {} };
try {
  const q = new URLSearchParams(location.search).get("nav");
  if (q === "groups" || q === "flat") localStorage.setItem("bridge.nav", q);
  NAV.local = localStorage.getItem("bridge.nav") || "";
  NAV.last = JSON.parse(localStorage.getItem("bridge.navlast") || "{}") || {};
} catch (e) { /* 存不了就跟着服务端开关、每组从第一页进 */ }
NAV.groups = NAV.local ? NAV.local === "groups" : true;   // 分组导航默认开（11-12）；?nav=flat 只对这个浏览器换回平铺
const tabName = (t) => t.name;
const tabEn = (t) => t.en;
const groupTabs = (g) => TABS.filter((t) => groupOf(t.id) === g);
function groupLast(g) { const l = NAV.last[g]; return groupTabs(g).some((t) => t.id === l) ? l : groupTabs(g)[0]?.id; }
function keepPages(pages) {   // 只留清单里的页（成员模式的授权、阶段 2 起插件开关都走这里）：页签、组、手机底栏跟着少
  for (let i = TABS.length - 1; i >= 0; i--) if (!pages.includes(TABS[i].id)) {
    const id = TABS[i].id;
    const view = $("#view-" + id);
    if (view) view.hidden = true;
    delete VIEWS[id];
    TABS.splice(i, 1);
  }
  for (let i = GROUPS.length - 1; i >= 0; i--) if (!TABS.some((t) => groupOf(t.id) === GROUPS[i].id)) GROUPS.splice(i, 1);
  for (const list of [PHONE_GROUPS, PHONE_TABS]) for (let i = list.length - 1; i >= 0; i--) if (!GROUPS.some((g) => g.id === list[i]) && !TABS.some((t) => t.id === list[i])) list.splice(i, 1);
  if (!VIEWS[state.tab]) state.tab = TABS[0]?.id;
}
const PLUGINS = { on: null };   // 开着的插件（GET /api/plugins）；拿不到（原版、成员模式）= 全开
function membersMode(m) {   // 公司舰桥（members_enabled，见 members.py）：/api/ui 带 members 才走这里。非管理员只留它能用的页；管理员多一页「成员」（动态载入，不在 PAGES 里）
  // 舰艇通常只返回项目页。先登记机主入口，再筛选分组和处理直达链接。
  const owner = m.role === "owner";
  if (owner && !TABS.some((t) => t.id === "members")) {
    TABS.push({ id: "members", name: "成员", group: "keep", en: "Members", sub: "谁能看哪些项目" });
    TAB_GROUP.members = m.pages?.includes("projects") && !m.pages.includes("settings") ? "projects" : "settings";
    if (vesselProfile) PHONE_TABS.push("members");
    VIEWS.members = () => `<div class="empty">正在载入这一页…</div>`;
    if (!$("#view-members")) {
      const s = document.createElement("section");
      Object.assign(s, { id: "view-members", className: "view", hidden: true }); s.setAttribute("role", "tabpanel"); s.setAttribute("aria-labelledby", "tab-members");
      $("main").appendChild(s);
    }
    import("./views/members.js").then((x) => window.BridgeShell.use("members", x.default)).catch((e) => console.error("成员页没载入：", e));
  }
  if (Array.isArray(m.pages)) keepPages(owner ? [...m.pages, "members"] : m.pages.filter((id) => id !== "members"));
  if (owner && (tabFromHash(location.hash) === "members" || (!location.hash && /^\/members\/?$/.test(location.pathname)))) {
    state.tab = "members";
  }
  if (!VIEWS[state.tab]) state.tab = TABS[0]?.id;
}
async function loadUi() {
  try {
    const j = await getJSON("/api/ui");
    if (j.members) {
      membersMode(j.members);
      buildNav();
      go(state.tab);
    }
    const on = NAV.local ? NAV.local === "groups" : j.nav_groups !== false;
    if (on !== NAV.groups) { NAV.groups = on; buildNav(); go(state.tab); }
    if (!j.members && !vesselProfile) {   // 插件开关（阶段 2）：只出开着的插件的页；成员模式按授权走上面那条
      const p = await getJSON("/api/plugins").catch(() => null);
      if (p?.ok && Array.isArray(p.pages)) {
        PLUGINS.on = new Set(p.plugins || []);
        keepPages(p.pages); buildNav(); go(state.tab);
        document.dispatchEvent(new CustomEvent("bridge:plugins", { detail: p }));
      }
    }
  } catch (e) { /* 取不到就用现在的 */ }
}
function syncNav() {   // 换页后：展开当前组、底栏点亮当前组、窄屏顶上一排组内页签
  if (!NAV.groups || vesselProfile) return;
  const g = groupOf(state.tab), tabs = groupTabs(g), sub = $("#ph-subtabs");
  $$("#nav .nav-g").forEach((x) => { const on = x.dataset.group === g; x.classList.toggle("open", on); x.querySelector(".nav-gh")?.setAttribute("aria-expanded", String(on)); });
  $$("#bnav [data-group-go]").forEach((b) => b.setAttribute("aria-selected", String(b.dataset.groupGo === g)));
  if (sub) { sub.hidden = tabs.length < 2; sub.innerHTML = tabs.length < 2 ? "" : tabs.map((t) => `<button type="button" role="tab" data-tab="${t.id}" aria-selected="${t.id === state.tab}">${esc(tabName(t))}</button>`).join(""); }
}
const icon = (id) => `<svg class="ic" aria-hidden="true"><use href="#i-${id}"/></svg>`;
function buildNav() {
  document.documentElement.classList.toggle("nav-groups", NAV.groups);
  if (NAV.groups && !vesselProfile) return buildNavGroups();
  const sub = $("#ph-subtabs"); if (sub) { sub.hidden = true; sub.innerHTML = ""; }
  const btn = (t, extra = "") => `<button type="button" role="tab" data-tab="${t.id}" ${extra}>${icon(t.id)}<span>${t.name}</span>${t.id === "overview" ? `<span class="badge" data-badge hidden></span>` : ""}</button>`;
  $("#nav").innerHTML = [["main", "主要内容"], ["keep", "整理与维护"]].map(([g, label]) =>
    `<div class="nav-h" role="presentation">${label}</div>` + TABS.filter((t) => t.group === g).map((t) => btn(t, `id="tab-${t.id}"`)).join("")).join("");
  $("#bnav").innerHTML = PHONE_TABS.map((id) => btn(TABS.find((t) => t.id === id)).replace(`<span class="badge" data-badge hidden></span>`, `<i class="badge-dot" data-badge hidden></i>`)).join("")
    + `<button type="button" id="more-btn" aria-haspopup="dialog" aria-expanded="false">${icon("more")}<span>更多</span></button>`;
  $("#snav").innerHTML = TABS.map((t) => btn(t).replace(`<span class="badge" data-badge hidden></span>`, "")).join("");
}
function buildNavGroups() {   // 侧栏 6 组（当前组展开）、手机底栏 4 组 + 更多、「更多」里按组列全部页
  const btn = (t, extra = "") => `<button type="button" role="tab" data-tab="${t.id}" ${extra}>${icon(t.id)}<span>${esc(tabName(t))}</span></button>`;
  const cur = groupOf(state.tab);
  $("#nav").innerHTML = GROUPS.map((g) => {
    const tabs = groupTabs(g.id), open = g.id === cur;
    return `<div class="nav-g${open ? " open" : ""}" data-group="${g.id}"><button type="button" class="nav-gh" data-group-go="${g.id}" aria-expanded="${open}" title="${esc(g.q)}">${icon(g.ic)}<span>${g.name}</span>${g.id === "today" ? `<span class="badge" data-badge hidden></span>` : ""}</button>`
      + (tabs.length > 1 ? `<div class="nav-gp">${tabs.map((t) => btn(t, `id="tab-${t.id}"`)).join("")}</div>` : "") + `</div>`;
  }).join("");
  $("#bnav").innerHTML = PHONE_GROUPS.map((id) => { const g = GROUPS.find((x) => x.id === id);
    return `<button type="button" data-group-go="${id}" aria-selected="${id === cur}">${icon(g.ic)}<span>${g.name}</span>${id === "today" ? `<i class="badge-dot" data-badge hidden></i>` : ""}</button>`; }).join("")
    + `<button type="button" id="more-btn" aria-haspopup="dialog" aria-expanded="false">${icon("more")}<span>更多</span></button>`;
  $("#snav").innerHTML = GROUPS.map((g) => `<div class="nav-h" role="presentation">${g.name}</div>` + groupTabs(g.id).map((t) => btn(t)).join("")).join("");
  syncNav();
}
function headStat(tab) {   // 页眉的数字行：每页最要紧的两三个数；今天、项目、监控、实时由页面模块的 head(d) 给，别的页是在线几台、几条严重告警
  const d = state.status?.data;
  if (!d) return "";
  let items = window.BridgeShell.views[tab]?.head?.(d);
  if (!items) {
    const b = (v, hot) => `<b class="${hot ? "hot" : ""}">${esc(v)}</b>`;
    const crit = (d.alerts || []).filter((a) => a.level === "crit" && !alertHidden(a)).length;
    const online = (d.machines || []).filter((m) => m.reachable !== false).length;
    items = [`在线${b(online)}/ ${(d.machines || []).length || HOSTS.length} 台`, `严重告警${b(crit, crit)}条`];
  }
  return items.map((x) => `<span>${x}</span>`).join("") + (d.generated ? `<span class="muted small">更新于 ${esc(String(d.generated).slice(5, 16))}</span>` : "");
}
function renderHead() {
  const t = TABS.find((x) => x.id === state.tab) || TABS[1], i = TABS.indexOf(t) + 1, pad = (n) => String(n).padStart(2, "0");
  const g = GROUPS.find((x) => x.id === groupOf(t.id));
  $("#ph-eyebrow").textContent = NAV.groups ? (groupTabs(g.id).length > 1 ? `${g.name} / ${tabName(t)} — ${tabEn(t)}` : `${g.name} — ${tabEn(t)}`) : `${pad(i)} / ${pad(TABS.length)} — ${t.en}`;
  $("#ph-title").innerHTML = `${esc(tabName(t))}<span class="ph-en">${esc(tabEn(t))}</span>`;
  $("#decide-fab")?.classList.toggle("off-today", NAV.groups && t.id === "overview");   // 今天页最上面就是「待你决定」，浮动按钮不用再出
  $("#ph-sub").textContent = t.sub;
  const st = $("#ph-stat"), html = headStat(t.id), nums = (h) => (h.match(/<b[^>]*>[^<]*<\/b>/g) || []).join();
  if (st.dataset.tab === t.id && nums(st.innerHTML) !== nums(html)) { st.classList.remove("tick"); void st.offsetWidth; st.classList.add("tick"); }   // 同一页里数字变了：闪一下
  st.innerHTML = html; st.dataset.tab = t.id;
  document.title = `${tabName(t)} · ${vesselProfile ? "舰艇" : "舰桥"}`;
}
function go(tab) {
  if (!VIEWS[tab]) return;
  window.BridgeShell.ensure?.(tab);   // 进到哪页才载入哪页（core/shell.js）
  const changed = state.tab !== tab;
  state.tab = tab;
  history.replaceState(null, "", vesselProfile ? `/${tab}${location.search}#${tab}` : "#" + (NAV.groups && tab === "overview" ? "today" : tab));
  if (NAV.groups) { NAV.last[groupOf(tab)] = tab; try { localStorage.setItem("bridge.navlast", JSON.stringify(NAV.last)); } catch (e) { /* 只是记住每组停在哪 */ } }
  closeSheet();
  document.dispatchEvent(new CustomEvent("bridge:tab", { detail: { tab } }));   // 实时页、办公室据此停 / 开自己的刷新
  render();
  if (changed) window.scrollTo({ top: 0 });
  OWN_DATA[tab]?.();
  if (tab === "files") $("#fs-q")?.focus();
}
function openSheet() { $("#more-sheet").hidden = false; $("#more-btn")?.setAttribute("aria-expanded", "true"); $("#snav [aria-selected=true]")?.focus(); }
function closeSheet() { $("#more-sheet").hidden = true; $("#more-btn")?.setAttribute("aria-expanded", "false"); }

function setTheme(v) {   // "" = 跟随系统
  try { v ? localStorage.setItem("bridge.theme", v) : localStorage.removeItem("bridge.theme"); } catch {}
  if (v) document.documentElement.dataset.theme = v; else delete document.documentElement.dataset.theme;
  const cur = document.documentElement.dataset.theme || "";
  $$("[data-theme-set]").forEach((x) => x.setAttribute("aria-checked", String(x.dataset.themeSet === cur)));
}
const motionOff = () => document.documentElement.classList.contains("motion-off");
function setMotion(off, save) {   // "暂停动效"：蜘蛛、星图旋转、流动的连线、闪烁的圆点都停；记在这个浏览器里
  document.documentElement.classList.toggle("motion-off", off);
  if (save) try { localStorage.setItem("bridge.motion", off ? "off" : "on"); } catch {}
  const b = $("#motion"); b.setAttribute("aria-pressed", String(off)); b.title = off ? "恢复动效" : "暂停动效"; b.setAttribute("aria-label", b.title);   // 图标按钮：停着显示「播放」
  b.querySelector("use")?.setAttribute("href", off ? "#i-play" : "#i-pause");
  window.Spider?.setPaused(off);
  document.dispatchEvent(new CustomEvent("bridge:motion", { detail: { off } }));
}
function tagHosts() {   // 机器名前的识别色圆点：.host / .host-chip 按文字补 data-h（各页、live.js、curate.js 生成的都算）
  for (const el of document.querySelectorAll("main .host:not([data-h]), main .host-chip:not([data-h])")) {
    const t = el.textContent.trim().split(/[\s:：·]/)[0];
    el.dataset.h = HOSTS.includes(t) ? t : "";
  }
}

// ---------- 键盘（总计划 M8）：只在分组导航打开时生效（默认开；?nav=flat 或 config nav_groups: false 时不管）；焦点在输入框里时不管 ----------
// g 再按 t / w / r / m / p / f / s 换组；/ 搜索；j / k 下一条 / 上一条；回车 = 这一条的主动作（危险的不按）；? 看全部；Esc 收起
const KEY_GROUP = { t: "today", w: "work", r: "radar", m: "machines", p: "projects", f: "files", s: "settings" };
const keyPlan = (key, afterG) => (afterG && KEY_GROUP[key] ? ["group", KEY_GROUP[key]] : key === "g" ? ["wait-g"] : key === "/" ? ["search"] : key === "j" ? ["move", 1]
  : key === "k" ? ["move", -1] : key === "Enter" ? ["enter"] : key === "?" ? ["help"] : key === "Escape" ? ["esc"] : ["none"]);
const KB = { g: 0, cur: null };
const kbItems = () => { const v = $("#view-" + state.tab); return v ? $$("tbody tr, .card, .cg .ask, .ov-row", v).filter((el) => el.offsetParent !== null) : []; };
function kbMark(el) {
  KB.cur?.classList.remove("kb-cur");
  KB.cur = el || null;
  if (el) { el.classList.add("kb-cur"); el.scrollIntoView({ block: "nearest", behavior: motionOff() ? "auto" : "smooth" }); }
}
function kbHelp(show) {
  let box = $("#kb-help");
  if (!show) { if (box) box.hidden = true; return; }
  if (!box) {
    box = document.createElement("div"); box.id = "kb-help"; box.className = "kb-help"; box.setAttribute("role", "dialog"); box.setAttribute("aria-label", "键盘快捷键");
    const rows = [["g 然后 t / w / r / m / p / f / s", "去「今天 / 协作 / 风向 / 机器 / 项目 / 文件 / 设置」"], ["/", "搜索（这页的搜索框）"], ["j / k", "下一条 / 上一条"],
      ["回车", "这一条的主动作（删除、停这类危险的不按，要点）"], ["?", "这张表"], ["Esc", "收起 / 离开输入框"]];
    box.innerHTML = `<div class="kb-box"><h3>键盘</h3><table class="t">${rows.map(([k, v]) => `<tr><td class="mono nowrap">${esc(k)}</td><td>${esc(v)}</td></tr>`).join("")}</table>
      <p class="muted small">只在分组导航打开时有效；在输入框里打字不受影响。</p><button type="button" class="btn quiet" data-kb-close>收起</button></div>`;
    document.body.appendChild(box);
  }
  box.hidden = false;
}
document.addEventListener("keydown", (e) => {
  if (!NAV.groups || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
  const t = e.target;
  if (t.closest?.("input, textarea, select, [contenteditable]")) { if (e.key === "Escape") t.blur(); return; }
  const [act, arg] = keyPlan(e.key, Date.now() - KB.g < 1500);
  KB.g = act === "wait-g" ? Date.now() : 0;
  if (act === "none" || act === "wait-g" || (act === "enter" && t.closest?.("button, a, summary"))) return;   // 焦点在按钮上时回车照浏览器的
  e.preventDefault();
  if (act === "group") return go(groupLast(arg));
  if (act === "search") return $(`#view-${state.tab} input[type=search], #view-${state.tab} .search, #fq`)?.focus();
  if (act === "help") return kbHelp(true);
  if (act === "esc") { kbHelp(false); return kbMark(null); }
  const items = kbItems();
  if (act === "move") { const i = items.indexOf(KB.cur); return kbMark(items[Math.max(0, Math.min(items.length - 1, i < 0 ? (arg > 0 ? 0 : items.length - 1) : i + arg))]); }
  if (act === "enter" && KB.cur && items.includes(KB.cur)) {
    const b = $(".btn.primary:not([disabled])", KB.cur) || $$("button.btn:not([disabled])", KB.cur).find((x) => !/\b(danger|danger-line|quiet)\b/.test(x.className)) || $("a[href], button.link", KB.cur);
    b?.click();
  }
});
document.addEventListener("bridge:tab", () => kbMark(null));

document.addEventListener("click", (e) => {
  if (e.target.closest("[data-kb-close]")) { kbHelp(false); return; }
  const gb = e.target.closest("[data-group-go]");
  if (gb) { go(groupLast(gb.dataset.groupGo)); return; }
  const tb = e.target.closest(".tabs [data-tab], [data-go]");   // 页面里的 data-go：去别的页
  if (tb) { go(tb.dataset.tab || tb.dataset.go); return; }
  if (e.target.closest("#more-btn")) { $("#more-sheet").hidden ? openSheet() : closeSheet(); return; }
  if (e.target.id === "more-sheet") { closeSheet(); return; }
  const th = e.target.closest("[data-theme-set]");
  if (th) setTheme(th.dataset.themeSet);
  if (e.target.closest("#crit-count, #m-crit")) go("overview");
});
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("#more-sheet").hidden) closeSheet(); });
$("#gsearch").addEventListener("submit", (e) => {   // 顶上的全站搜索：换到文件页，经 bridge:search 交给它（static/views/files.js）
  e.preventDefault();
  const q = $("#gq").value.trim();
  if (!q) { $("#gq").focus(); return; }
  go("files");
  document.dispatchEvent(new CustomEvent("bridge:search", { detail: { q } }));
});
$("#motion").addEventListener("click", () => setMotion(!motionOff(), true));

// ---------- 蜘蛛的八条腿 = 八个正在运行的任务（/api/live/tasks：各机器的长任务、GPU 进程、中枢上的运维流程） ----------
// 分腿是稳定的：一个任务上了某条腿就一直在那条腿上，结束后再显示 10 分钟（完成 / 失败）才让出来。新任务按 在跑 > 排队 > 空转 的顺序补空腿。
const LEGS = { map: new Map(), legs: Array(8).fill(null), tasks: [], at: 0, stuckMin: 30 };
const LEG_ORDER = [0, 4, 1, 5, 2, 6, 3, 7];   // 左前、右前、左二、右二……（0–3 左腿从前到后，4–7 右腿）
const HOST_VAR = { ubuntu: "--h-ubuntu", mac: "--h-mac", "win-desktop": "--h-desktop", "win-laptop": "--h-laptop" };
const hostCss = (h) => getComputedStyle(document.documentElement).getPropertyValue(HOST_VAR[h] || "--muted").trim() || "#888";
const LEG_STATE = { running: ["在跑", "run"], queued: ["排队", "idle"], stuck: ["卡住", "crit"], idle: ["空转", "idle"], done: ["完成", "ok"], failed: ["失败", "crit"] };
function assignLegs(tasks) {
  const now = Date.now(), byId = new Map(tasks.map((t) => [t.id, t]));
  for (const [id, a] of LEGS.map) {
    const t = byId.get(id);
    const over = !t || t.state === "done" || t.state === "failed";
    if (over) { a.ended = a.ended || now; if (now - a.ended > 600_000) LEGS.map.delete(id); } else a.ended = 0;
  }
  const prio = { running: 0, stuck: 0, queued: 1, idle: 2, done: 3, failed: 3 };
  const fresh = tasks.filter((t) => !LEGS.map.has(t.id) && t.state !== "done" && t.state !== "failed")
    .sort((a, b) => (prio[a.state] ?? 4) - (prio[b.state] ?? 4) || (b.pulse || 0) - (a.pulse || 0));
  const used = new Set([...LEGS.map.values()].map((a) => a.leg));
  for (const t of fresh) {
    const free = LEG_ORDER.find((i) => !used.has(i));
    if (free == null) break;
    used.add(free); LEGS.map.set(t.id, { leg: free, ended: 0 });
  }
  const legs = Array(8).fill(null);
  for (const [id, a] of LEGS.map) {
    const t = byId.get(id) || (a.last ? { ...a.last, state: "done" } : null);
    if (!t) continue;
    a.last = t;
    legs[a.leg] = { id: t.id, name: t.name, host: t.host, kind: t.kind, state: t.state, detail: t.detail || "", pulse: Math.round((t.pulse || 0) * 1000),
      progress: t.progress ?? null, node: t.node || t.id, color: hostCss(t.host) };
  }
  return legs;
}
function renderLegDots() {   // 侧栏：八个小点，颜色 = 机器，红 = 卡住 / 失败，灰 = 空闲；每个点带 data-node-id，蜘蛛的腿会牵一根丝过来
  const box = $("#legdots");
  if (!box) return;
  const n = LEGS.legs.filter(Boolean).length, bad = LEGS.legs.filter((l) => l && (l.state === "stuck" || l.state === "failed")).length;
  box.innerHTML = LEGS.legs.map((l, i) => l
    ? `<i class="legdot ${l.state}" style="--lc:${esc(l.color)}" data-node-id="${esc(l.node)}" data-node="" title="${i + 1} 号腿：${esc(l.name)} · ${esc(l.host)} · ${LEG_STATE[l.state]?.[0] || l.state}"></i>`
    : `<i class="legdot none" title="${i + 1} 号腿：空闲"></i>`).join("")
    + `<span class="legsum">${n ? `蜘蛛在看 ${n} 个任务${bad ? ` · <b class="crit">${bad} 个出事</b>` : ""}` : "没有在跑的任务"}</span>`;
}
async function pollTasks() {
  try {
    const j = await getJSON("/api/live/tasks");
    if (!j.ok) return;
    LEGS.tasks = j.tasks || []; LEGS.at = Date.now(); LEGS.stuckMin = j.stuck_min || 30;
  } catch { /* 网络问题：用上一次的 */ }
  LEGS.legs = assignLegs(LEGS.tasks);
  window.Spider?.setTasks?.(LEGS.legs);
  renderLegDots();
  document.dispatchEvent(new CustomEvent("bridge:tasks", { detail: { legs: LEGS.legs, tasks: LEGS.tasks } }));
}
if (!vesselProfile) setInterval(pollTasks, 10_000);

const VIEWS = Object.fromEntries(TABS.map((t) => [t.id, () => `<div class="empty">正在载入这一页…</div>`]));   // core/shell.js 载入 static/views/<页>.js 后换成它的 render
const NEEDS_STATUS = new Set(["overview", "projects", "activity", "backup", "env", "migrate", "radar"]);   // 吃 /api/status 的页：状态还没到时先说一声
const OWN_DATA = {};   // 各页自己取数（页面模块的 load，use() 时填上）
window.BridgeShell = {   // 外壳给页面模块的接口（core/shell.js 载入每一页后调 use）
  views: {},
  go: (tab) => go(tab),   // 新页面要换页时用（协作室「转任务卡」等）
  status: () => state.status?.data || null,   // /api/status 的数据（实时页的告警观察、「在 ubuntu 跑…」的 conda 环境）
  alertHidden: (a) => alertHidden(a),   // 「知道了」「忽略 7 天」的告警
  head: () => renderHead(),   // 页眉数字行重画（实时页数据一变就要）
  nav: () => NAV.groups,   // 分组导航开没开（今天页的「待你决定」按组归并、版面顺序）
  tabName: (id) => TABS.find((t) => t.id === id)?.name || id,   // 「去「监控」」这类按钮上的页名
  acks: () => state.acks, setAcks: (a) => { state.acks = a || {}; },   // 告警「知道了」的记录：今天页改，页眉、侧栏的严重告警数跟着用
  cards: () => state.cards, setCards: (j) => { state.cards = j; },   // 审批卡：今天页处理完交回来，侧栏「待你决定」跟着变
  refresh: () => load(false),   // 一键检查做完：中枢状态缓存是新的，重取 /api/status
  current: () => state.tab,   // 首屏要载入哪一页（core/shell.js）
  has: (p) => !PLUGINS.on || PLUGINS.on.has(p),   // 这个插件开没开（今天页按它出各块；拿不到开关 = 全开）
  use(id, mod) {
    if (!VIEWS[id] || this.views[id]) return;
    const ctx = { active: () => state.tab === id, rerender: () => { if (state.tab === id) render(); } };
    this.views[id] = mod;
    VIEWS[id] = (d) => String(mod.render(ctx, d));   // d：/api/status 的数据（NEEDS_STATUS 里的页用）
    OWN_DATA[id] = (force) => mod.load(ctx, force);
    mod.mount?.(document, ctx);   // 事件委托挂一次
    if (state.tab === id) { OWN_DATA[id](true); render(); }   // 正停在这页：马上换成新的（吃状态数据的页 load 是空的，不会自己重画）
  },
};

function render() {
  const s = state.status, entered = state.drawnTab !== state.tab;   // 换了页签才放入场动画，数据刷新不重放
  state.drawnTab = state.tab;
  $(".page-head").classList.toggle("enter", entered);
  for (const [k, fn] of Object.entries(VIEWS)) {
    const el = $("#view-" + k);
    el.hidden = k !== state.tab;
    if (k !== state.tab) continue;
    el.classList.toggle("enter", entered);
    const active = document.activeElement;
    const focus = active?.id, start = active?.selectionStart, end = active?.selectionEnd;
    el.innerHTML = NEEDS_STATUS.has(k) && !(s && s.data) ? `<div class="empty">正在读取状态…</div>` : fn(s?.data || {});
    const restored = focus && document.getElementById(focus);
    if (restored) { restored.focus(); if (start != null && restored.setSelectionRange) restored.setSelectionRange(start, end); }
  }
  $$(".tabs [data-tab]").forEach((b) => b.setAttribute("aria-selected", b.dataset.tab === state.tab));
  syncNav();
  renderHead();
  tagHosts();
  renderDecide();
}

function setSync() {
  // 圆点只表示"和 ubuntu 的连接"：绿 = 正常，黄 = 数据旧了，红 = 连不上。严重告警单独用右边的计数显示，免得把告警看成断线
  const host = vesselProfile ? "舰艇" : "ubuntu";
  const s = state.status; const dot = $("#sync-dot"); const txt = $("#sync-text"); const cc = $("#crit-count");
  const mirror = () => { $("#m-dot").className = dot.className; $("#m-text").textContent = txt.textContent; };
  if (state.busy && !s) { dot.className = "dot run"; txt.textContent = "正在连接 " + host + "…"; mirror(); return; }
  if (!s) { dot.className = "dot idle"; txt.textContent = "未连接"; mirror(); return; }
  const crit = (s.data?.alerts || []).filter((a) => a.level === "crit" && !alertHidden(a)).length;
  const age = s.fetched_at ? Date.now() / 1000 - s.fetched_at : Infinity;
  if (s.netError) { dot.className = "dot crit"; txt.textContent = `连不上 ${host}（${state.retryIn ? state.retryIn + " 秒后重试" : "重试中"}）`; }
  else if (!s.ok) { dot.className = "dot warn"; txt.textContent = host + " 取数出错"; }
  else { dot.className = "dot " + (age > 600 ? "warn" : "ok"); txt.textContent = state.busy ? "正在刷新…" : `已连接 · 更新于 ${ago(s.fetched_at)}`; }
  if (cc) { cc.hidden = !crit; cc.textContent = `${crit} 条严重告警`; }
  const mc = $("#m-crit"); mc.hidden = !crit; mc.textContent = `${crit} 严重`;
  $$("[data-badge]").forEach((x) => { x.hidden = !crit; x.title = crit ? `${crit} 条严重告警` : ""; x.setAttribute("aria-label", x.title); if (x.tagName !== "I") x.textContent = crit; });
  $("#m-dot").className = dot.className; $("#m-text").textContent = txt.textContent;
  const banner = $("#banner"); banner.hidden = s.ok && !s.netError;
  if (vesselProfile && !banner.hidden) banner.textContent = `暂时读不到舰艇状态。${s.data ? "显示上次读到的项目。" : ""}请检查连接后刷新。`;
  else if (s.netError) banner.textContent = `连不上舰桥服务：${s.error}。先看本机网络是否正常；ubuntu 上可以 systemctl --user status bridge。页面显示的是上一次的数据，每 10 秒自动重试。`;
  else if (!s.ok) banner.textContent = `服务在，但从 ubuntu 取数失败：${s.error}。页面显示的是上一次的数据。`;
  $("#foot").textContent = $("#m-foot").textContent = vesselProfile ? `舰艇 ${s.app_version || ""}`
    : `舰桥 ${s.app_version || "?"} · agent-kit ${(s.data?.kit_version || "?").split(" ").slice(0, 2).join(" ")} · 更新于 ${s.data?.generated || "?"}（ubuntu 时钟）`;
}
async function load(force) {
  if (state.busy) return;
  const before = state.decisions;
  state.busy = true; $("#refresh").disabled = true; setSync();
  try {
    const [j, ak, dc] = await Promise.all([getJSON("/api/status?lite=1" + (force ? "&force=1" : "")),   // lite：不带「已定规则」（迁移页自己取），11-12 优化
      vesselProfile ? null : getJSON("/api/acks").catch(() => null), getJSON("/api/decisions").catch(() => null)]);
    if (ak?.ok) state.acks = ak.acks;
    // /api/status 可能晚于本次读取期间的新保存，不能把旧备注再广播回项目页。
    if (dc?.ok && state.decisions === before) {
      document.dispatchEvent(new CustomEvent("bridge:decisions", { detail: { decisions: dc.decisions, commit: dc.commit } }));
    }
    state.status = j.data || !state.status ? j : { ...state.status, ok: j.ok, error: j.error };
    state.retryIn = 0;
  } catch (e) {
    state.status = { ...(state.status || {}), ok: false, netError: true, error: e.message === "Failed to fetch" ? "网络请求失败" : e.message };
    retrySoon();
  } finally {
    state.busy = false; $("#refresh").disabled = false;
    if (!["files", "tasks", "settings", "curate", "feedback"].includes(state.tab) && !window.BridgeShell.views[state.tab]?.hold?.()) render();   // 这几页不用状态数据、正填着表的页（hold()），自动刷新时不重画（免得打断输入）
    else renderHead();
    setSync();
  }
}

const REFRESH = ["clean", "tasks", "settings", "env", "curate", "flow", "feedback", "monitor", "jamie", "proxy", "net", "roles", "memory", "radar", "nodes", "space", "overview", "members"];   // 刷新按钮也让这几页强制重取自己的数
$("#refresh").addEventListener("click", () => {
  load(true);
  if (REFRESH.includes(state.tab)) OWN_DATA[state.tab]?.(true); else if (state.tab === "roadmap") OWN_DATA.roadmap?.();
  if (state.tab === "jamie") loadCards();
});
if (vesselProfile) {
  // 目录返回前只启用 v4 的项目页，避免短暂出现个人舰桥的页面和请求。
  keepPages(["projects"]);
  $("#view-overview").hidden = true;
  for (const h of $$(".brand h1")) {
    const link = document.createElement("a");
    link.href = "/";
    link.textContent = "舰艇";
    h.replaceChildren(link);
  }
}
const hashTab = tabFromHash(location.hash);   // #projects?project=… 这类带参数的链接（审批卡、手机通知）：页签取 ? 前面；#today = 总览
if (VIEWS[hashTab]) state.tab = hashTab;
buildNav();
loadUi();
setTheme(document.documentElement.dataset.theme || "");
if (!matchMedia("(max-width: 720px)").matches) window.Spider?.init();   // 手机屏太小，蜘蛛总会压到正文：窄屏不出
setMotion(motionOff(), false);
if (!vesselProfile) pollTasks();
new MutationObserver(tagHosts).observe($("main"), { childList: true, subtree: true });   // live.js / curate.js 自己重画的部分也补上机器色
render(); load(false);
setInterval(() => { if (state.tab !== "files" && !state.status?.netError) load(false); }, 60_000);
if (!vesselProfile) {
  loadCards();
  setInterval(() => { if (state.tab === "overview" && !document.hidden) loadCards(); }, 60_000);
  setInterval(() => { if (state.tab !== "overview" && !document.hidden) loadCards(); }, 30_000);
}
// 连不上时每 10 秒重试一次（倒计时显示在顶栏），连上后恢复每分钟刷新
function retrySoon() {
  if (state.retryTimer) return;
  state.retryIn = 10;
  state.retryTimer = setInterval(() => {
    state.retryIn -= 1; setSync();
    if (state.retryIn <= 0) { clearInterval(state.retryTimer); state.retryTimer = null; load(false); }
  }, 1000);
}
setInterval(setSync, 15_000);

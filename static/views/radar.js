// 「风向」页（#radar）：聚焦土豆姐（@poteto）等顶尖 Agent 实践者的新闻分享、代表项目、上游代码提交流与四机体系可落地的灵感转化。
// 数据取自 /api/status 的 d.pioneers 与 d.upstream.ubuntu；「记入灵感池」复用 GET / POST /api/feedback（component: "agent-kit 脚本"）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, details, headNum, stats, table, action, tabsHtml } from "../core/ui.js";

const S = { fb: [], saved: new Set(), saving: "", busy: false, tab: "news", who: "", q: "", saveMap: new Map(), lastData: {} };
const BLOCKED_HOST_SUFFIX = /\.(?:local|internal|lan|arpa|ts\.net|localhost)$/i;

export const safeUrl = (u) => {
  const s = String(u || "").trim();
  if (!s.startsWith("https://") || /[\x00-\x20"'<>\\]/.test(s)) return "";
  try {
    const p = new URL(s);
    const host = p.hostname.toLowerCase().replace(/\.$/, "");
    if (p.protocol !== "https:" || p.username || p.password) return "";
    if (!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*\.[a-z]{2,24}$/.test(host)) return "";
    if (BLOCKED_HOST_SUFFIX.test(host)) return "";
    return p.href;
  } catch {
    return "";
  }
};
const extLink = (u, label) => {
  const href = safeUrl(u);
  return href ? html`<a class="link small" href="${href}" target="_blank" rel="noopener noreferrer">${label}</a>` : "";
};
const sha7 = (x) => String(x || "").slice(0, 7);
const cutPoints = (s, n) => Array.from(String(s || "")).slice(0, n).join("").trim();
export const cleanTitle = (s) => cutPoints(String(s || "").replace(/\s+/g, " ").trim(), 120);
const normKey = (s) => cleanTitle(s).toLowerCase();
const objs = (a) => (Array.isArray(a) ? a.filter((x) => x && typeof x === "object") : []);

const UP_STATE = {
  same: ["ok", "Karpo 4B：已是最新"],
  "auto-updated": ["ok", "Karpo 4B：已自动合入"],
  "waiting-kev": ["warn", "等 Karpo 4B 筛查"],
  "waiting-karpo": ["warn", "等 Karpo 4B 筛查"],
  "card-open": ["warn", "Karpo 4B 标疑点 · 已开卡"],
  skipped: ["idle", "这版跳过"],
  "watch-same": ["ok", "观察中 · 无变更"],
  "watch-new": ["run", "官方有新提交"],
  error: ["crit", "巡检出错"],
};
const UP_QUIET = ["same", "watch-same", "skipped"];
const SHORT_NAMES = {
  poteto: "土豆姐 @poteto",
  ponytail: "ponytail",
  simonw: "Simon Willison",
  mitsuhiko: "Armin & pi",
  anthropic: "Anthropic",
};
const upPill = (r) => {
  const [cls, txt] = UP_STATE[r?.state] || ["idle", r?.state || "未知"];
  return pill(cls, txt);
};

function parseRadar(d = {}) {
  const rawP = d?.pioneers?.pioneers || d?.pioneers?.dispatches ? d.pioneers : (d?.pioneers?.ubuntu || d?.pioneers || {});
  const rawPioneers = objs(Array.isArray(rawP) ? rawP : rawP.pioneers);
  const rawDispatches = objs(rawP.dispatches);
  const u = d?.upstream?.ubuntu || (Array.isArray(d?.upstream?.repos) ? d.upstream : {});
  const repos = objs(u.repos);
  const rawFeeds = objs(u.feed_items);
  const rawCommits = objs(u.recent_commits);
  const repoByName = new Map(repos.map((r) => [String(r.name || "").toLowerCase(), r]));

  const pioneers = rawPioneers.map((p) => {
    const id = String(p.id || p.handle || p.name || "").replace(/^@/, "").trim();
    const name = String(p.name || id);
    const handle = String(p.handle || "");
    const short = String(p.short || SHORT_NAMES[id.toLowerCase()] || (handle && !name.includes(handle) && name.length <= 10 ? `${name} ${handle}` : name));
    const projects = (Array.isArray(p.projects) ? p.projects : []).map((x) => {
      const pr = typeof x === "string" ? { name: x, url: "", upstream: x, desc: "" }
        : { name: String(x?.name || x?.repo || ""), url: x?.url || "", upstream: String(x?.upstream || x?.repo || x?.name || ""), desc: String(x?.desc || "") };
      pr.upRepo = repoByName.get(pr.upstream.toLowerCase()) || repoByName.get(pr.name.toLowerCase()) || null;
      return pr;
    }).filter((x) => x.name);
    const adopted = (Array.isArray(p.adopted) ? p.adopted : []).map((a) => (typeof a === "string" ? a : [a?.title || a?.name, a?.note || a?.detail].filter(Boolean).join("："))).filter(Boolean);
    const rawNext = p.next_ideas || (p.next_idea ? [p.next_idea] : []);
    const nextIdeas = (Array.isArray(rawNext) ? rawNext : [rawNext]).map((n) => (typeof n === "string" ? { title: n, detail: "" }
      : { title: String(n?.title || n?.name || ""), detail: String(n?.detail || n?.note || "") })).filter((n) => n.title);
    const baseName = name.split(/[（(]/)[0].trim();
    const tokens = new Set([id, handle, handle.replace(/^@/, ""), name, baseName, short, ...projects.flatMap((x) => [x.name, x.upstream])]
      .map((s) => String(s || "").toLowerCase().trim()).filter(Boolean));
    return {
      id, name, handle, short, url: p.url || "",
      role: String(p.role || ""),
      methodology: String(p.method || p.methodology || ""),
      projects, adopted, nextIdeas, tokens,
    };
  });
  const pMap = new Map(pioneers.map((p) => [p.id.toLowerCase(), p]));
  const findPioneer = (hint, repo = "") => {
    const h = String(hint || "").replace(/^@/, "").toLowerCase().trim();
    if (h && pMap.has(h)) return pMap.get(h);
    const r = String(repo || "").toLowerCase().trim();
    return pioneers.find((p) => (h && p.tokens.has(h)) || (r && p.tokens.has(r))) || null;
  };
  const fmtWhen = (x) => (typeof x === "number" && x > 0 ? ago(x) : String(x || ""));
  const toTs = (x, s) => (typeof x === "number" ? x : (s && Number.isFinite(Date.parse(s)) ? Date.parse(s) / 1000 : 0));

  const news = [
    ...rawFeeds.map((f, i) => {
      const p = findPioneer(f.pioneer || f.who || f.author, f.repo);
      const dateRaw = f.at ?? f.time;
      const dateStr = f.date || f.published || f.updated || "";
      return {
        key: `feed:${f.id || i}`, badgeCls: "run", badgeText: "实时博客",
        pioneerId: p?.id || String(f.pioneer || f.who || "").replace(/^@/, ""),
        whoLabel: p?.short || String(f.who || f.author || f.pioneer || "实时订阅"),
        title: String(f.title || ""), dateText: fmtWhen(dateRaw) || String(dateStr),
        sortTs: toTs(dateRaw, dateStr),
        summary: String(f.summary || f.desc || ""),
        takeaway: String(f.takeaway || f.note || ""),
        url: f.url || f.link || "", repo: String(f.repo || ""),
      };
    }),
    ...rawDispatches.map((x, i) => {
      const p = findPioneer(x.pioneer || x.who || x.author, x.repo);
      const dateRaw = x.at ?? x.time;
      const dateStr = x.date || x.published || "";
      return {
        key: `disp:${x.id || i}`, badgeCls: "", badgeText: String(x.kind || x.tag || "精选"),
        pioneerId: p?.id || String(x.pioneer || x.who || "").replace(/^@/, ""),
        whoLabel: p?.short || String(x.who || x.author || x.pioneer || "精选分享"),
        title: String(x.title || ""), dateText: fmtWhen(dateRaw) || String(dateStr),
        sortTs: toTs(dateRaw, dateStr),
        summary: String(x.summary || x.desc || ""),
        takeaway: String(x.takeaway || x.note || ""),
        url: x.url || x.link || "", repo: String(x.repo || ""),
      };
    }),
  ].filter((x) => x.title).sort((a, b) => b.sortTs - a.sortTs);

  const commits = rawCommits.map((c, i) => {
    const repoSlug = String(c.repo || c.name || "");
    const repo = String(c.name || c.repo || "");
    const p = findPioneer(c.pioneer || c.author, repo) || findPioneer("", repoSlug);
    const t = c.at ?? c.time;
    return {
      key: `commit:${repo}:${sha7(c.sha || c.hash) || i}`,
      repo, repoSlug, sha: String(c.sha || c.hash || c.id || ""),
      subject: String(c.subject || c.message || c.title || ""),
      author: String(c.author || ""),
      pioneerId: p?.id || String(c.pioneer || "").replace(/^@/, ""),
      whenText: typeof t === "number" && t > 0 ? ago(t) : String(c.date || c.at || "—"),
      url: c.url || c.link || "",
    };
  }).filter((c) => c.repo || c.subject);

  const hotRepos = repos.filter((r) => r.state && !UP_QUIET.includes(r.state)).length;
  const adoptedCount = pioneers.reduce((n, p) => n + p.adopted.length, 0);
  return { pioneers, news, repos, commits, hotRepos, adoptedCount, collectedAt: u.collected_at || 0, findPioneer };
}

function head(d = {}) {
  const { pioneers, repos, news, commits, hotRepos } = parseRadar(d);
  const hotCount = hotRepos + news.filter((x) => x.badgeText === "实时博客").length + commits.length;
  return [html`行家 ${headNum(pioneers.length)}`, html`上游仓 ${headNum(repos.length)}`, html`新动态 ${headNum(hotCount, hotCount > 0)}`];
}

const clearBtn = () => (S.who || S.q.trim() ? html`<button type="button" class="link small" data-rd-clear="1">清除筛选</button>` : "");

function rerenderBodyOnly() {
  const bodyEl = globalThis.document?.getElementById?.("rd-body");
  if (!bodyEl) return false;
  const clrEl = globalThis.document?.getElementById?.("rd-clear-wrap");
  const liveD = globalThis.window?.BridgeShell?.status?.() || S.lastData || {};
  bodyEl.innerHTML = String(renderBody(parseRadar(liveD)));   // 只重画结果区，不替换 #rd-q 免得打断拼音输入与光标
  if (clrEl) clrEl.innerHTML = String(clearBtn());
  return true;
}

async function load(c, force) {
  if (S.busy && !force) return;
  S.busy = true;
  try {
    const j = await get("/api/feedback");
    if (j && j.ok !== false) S.fb = Array.isArray(j.items) ? j.items : [];
  } catch { /* 网络或权限异常时保留上次需求池缓存 */ }
  S.busy = false;
  if (!(hold() && rerenderBodyOnly())) c.rerender();
}

function renderBody({ pioneers, news, repos, commits, hotRepos, collectedAt, findPioneer }) {
  S.saveMap = new Map();
  const openTitles = new Set([
    ...S.saved,
    ...(S.fb || []).filter((x) => !x.status || ["new", "doing"].includes(x.status)).map((x) => normKey(x.title)),
  ]);
  const saveBtn = (key, rawTitle, body, label = "记入灵感池", extraKeys = []) => {
    const title = cleanTitle(rawTitle);
    if (!title) return "";
    if (openTitles.has(normKey(title)) || extraKeys.some((k) => k && openTitles.has(normKey(k)))) return pill("ok", "已在需求池");
    S.saveMap.set(key, { title, body: cutPoints(String(body || "").trim(), 7500) });
    return action({ label: S.saving === key ? "保存中…" : label, kind: "quiet", data: { "rd-save": key }, disabled: S.saving === key });
  };

  const selP = S.who ? pioneers.find((p) => p.id === S.who) : null;
  const q = S.q.trim().toLowerCase();
  const hitQ = (...parts) => !q || parts.join(" ").toLowerCase().includes(q);
  const hitWho = (pid, repo = "", author = "") => {
    if (!S.who) return true;
    if (pid && pid.toLowerCase() === S.who.toLowerCase()) return true;
    if (!selP) return false;
    return [repo, author].some((v) => v && selP.tokens.has(String(v).toLowerCase()));
  };

  const fNews = news.filter((n) => hitWho(n.pioneerId, n.repo, n.whoLabel) && hitQ(n.title, n.whoLabel, n.badgeText, n.summary, n.takeaway, n.repo));
  const fPioneers = pioneers.filter((p) => (!S.who || p.id === S.who)
    && hitQ(p.name, p.short, p.handle, p.role, p.methodology, ...p.projects.map((x) => `${x.name} ${x.desc}`), ...p.adopted, ...p.nextIdeas.map((x) => `${x.title} ${x.detail}`)));
  const fRepos = repos.filter((r) => {
    const rp = findPioneer(r.pioneer, r.name);
    return hitWho(rp?.id || "", r.name, "") && hitQ(r.name, r.state, r.why, r.pin, r.latest);
  });
  const fCommits = commits.filter((c) => (hitWho(c.pioneerId, c.repo, c.author) || hitWho(c.pioneerId, c.repoSlug, ""))
    && hitQ(c.repo, c.repoSlug, c.sha, c.subject, c.author));

  const newsPane = part("新闻与分享", {
    note: "实时博客与精选干货，点开看怎么借力。",
    more: html`<p>外链只放行 https 域名链接。</p><p>点「记入灵感池」会存进需求池待排期。</p>`,
  }, fNews.length ? table({
    cards: true,
    cols: [{ th: "标题与来源", wide: true }, { th: "核心干货", wide: true }, { th: "", act: true }],
    rows: fNews.map((n) => [
      html`<div><span class="chip${n.badgeCls ? " " + n.badgeCls : ""}">${n.badgeText}</span> <b>${n.title}</b></div>
        <div class="small muted">${[n.whoLabel, n.dateText].filter(Boolean).join(" · ")}</div>`,
      html`<div>${n.summary || "—"}</div>
        ${n.takeaway ? details("怎么借力到我们四机体系", html`<div class="small muted">${n.takeaway}</div>`) : ""}`,
      html`${extLink(n.url, "原文 ↗")}${saveBtn(n.key, n.title, [
        `来源：${n.whoLabel}${n.dateText ? `（${n.dateText}）` : ""}`,
        safeUrl(n.url) ? `链接：${safeUrl(n.url)}` : "",
        n.summary ? `摘要：${n.summary}` : "",
        n.takeaway ? `借力方案：${n.takeaway}` : "",
      ].filter(Boolean).join("\n"))}`,
    ]),
  }) : empty(news.length ? "没有匹配的分享，换个筛选词试试。" : "等待采集器汇总行家分享与实时订阅。"));

  const pioneersPane = part("人物与项目", {
    note: "代表项目、方法论与可借力的下一步。",
    more: html`<p>关联了上游监控的仓库会显示当前筛查状态。</p><p>展开可查看已吸收项与下一步灵感。</p>`,
  }, fPioneers.length ? table({
    cards: true,
    cols: [{ th: "人物与角色", wide: true }, { th: "代表项目", wide: true }, { th: "核心方法论", wide: true }, { th: "", act: true }],
    rows: fPioneers.map((p) => {
      const nextTodo = p.nextIdeas.find((x) => !openTitles.has(normKey(x.title))) || p.nextIdeas[0] || null;
      const ideaTitle = nextTodo ? nextTodo.title : `${p.short}：可借力实践`;
      const ideaBody = [
        `人物：${p.name}${p.handle ? ` (${p.handle})` : ""}`,
        nextTodo?.detail ? `落地思路：${nextTodo.detail}` : "",
        p.methodology ? `核心方法论：${p.methodology}` : "",
      ].filter(Boolean).join("\n");
      const allNextSaved = p.nextIdeas.length > 0 && p.nextIdeas.every((x) => openTitles.has(normKey(x.title)));
      return [
        html`<div><b>${p.name}</b>${p.handle && !p.name.includes(p.handle) ? html` <span class="mono small muted">${p.handle}</span>` : ""} ${extLink(p.url, "主页 ↗")}</div>
          ${p.role ? html`<div class="small muted">${p.role}</div>` : ""}`,
        p.projects.length ? html`<div class="locs">${p.projects.map((pr) => html`<div>
          ${safeUrl(pr.url) ? extLink(pr.url, `${pr.name} ↗`) : html`<b>${pr.name}</b>`}
          ${pr.upRepo ? html` ${upPill(pr.upRepo)}` : ""}
          ${pr.desc ? html`<div class="small muted">${pr.desc}</div>` : ""}
        </div>`)}</div>` : html`<span class="muted">—</span>`,
        html`<div>${p.methodology || "—"}</div>
          ${p.adopted.length || p.nextIdeas.length ? details(`已吸收 ${p.adopted.length} 项 · 下一步 ${p.nextIdeas.length} 项`, html`<div class="small">
            ${p.adopted.length ? html`<div><b>已吸收落地项：</b><ul class="md">${p.adopted.map((a) => html`<li>${a}</li>`)}</ul></div>` : ""}
            ${p.nextIdeas.length ? html`<div><b>下一步可借力灵感：</b><ul class="md">${p.nextIdeas.map((n) => html`<li><b>${n.title}</b>${n.detail ? `：${n.detail}` : ""}</li>`)}</ul></div>` : ""}
          </div>`) : ""}`,
        allNextSaved ? pill("ok", "已在需求池") : saveBtn(`pioneer:${p.id}`, ideaTitle, ideaBody, "把下一步记入灵感池"),
      ];
    }),
  }) : empty(pioneers.length ? "没有匹配的行家。" : "还没有登记行家档案。"));

  const codePane = html`${part("上游仓库门禁", {
    note: "固定提交、最新提交与筛查状态。",
    more: html`<p>由中枢每小时巡检并交 Karpo 4B 筛查。</p><p>有疑点时开金色闪卡，点确认前不自动合并。</p>`,
  }, html`${collectedAt ? html`<p class="small muted">上次巡检：${ago(collectedAt)}</p>` : ""}
    ${fRepos.length ? table({
      cards: true,
      cols: [{ th: "上游仓", wide: true }, { th: "固定 / 最新", wide: true }, { th: "Karpo 4B 筛查", wide: true }, { th: "", act: true }],
      rows: fRepos.map((r) => [
        html`<b>${r.name}</b>${r.role === "watch" ? html` <span class="muted small">只看</span>` : ""} ${extLink(r.url, "仓库 ↗")}`,
        html`<span class="mono small">固定 ${sha7(r.pin) || "—"} · 最新 ${sha7(r.latest) || "—"}</span>`,
        html`${upPill(r)}${r.why ? html`<div class="small muted">${r.why}</div>` : ""}`,
        r.card ? html`<a class="link small" href="#today">去处理金卡 →</a>` : html`<span class="muted small">—</span>`,
      ]),
    }) : empty(repos.length ? "没有匹配的上游仓库。" : "还没有配置上游仓库巡检。")}`)}
  ${part("最近提交记录", "追踪仓库最近的真实提交。",
    fCommits.length ? table({
      cards: true,
      cols: [{ th: "仓库与提交", wide: true }, { th: "说明与作者", wide: true }, { th: "", act: true }],
      rows: fCommits.map((c) => [
        html`<b>${c.repo}</b> <span class="mono small muted">${sha7(c.sha) || "—"}</span>`,
        html`<div>${c.subject}</div><div class="small muted">${[c.author, c.whenText].filter(Boolean).join(" · ")}</div>`,
        html`${extLink(c.url, "提交 ↗")}${saveBtn(c.key, `${c.repo}：${c.subject}`, [
          `上游提交：${c.repo} @ ${sha7(c.sha)}`,
          c.author ? `作者：${c.author}` : "",
          safeUrl(c.url) ? `链接：${safeUrl(c.url)}` : "",
          `说明：${c.subject}`,
        ].filter(Boolean).join("\n"), "记入灵感池", [c.subject])}`,
      ]),
    }) : empty(commits.length ? "没有匹配的提交记录。" : "等待下一轮上游巡检拉取提交记录。"))}`;

  return raw(tabsHtml([
    ["news", "新闻与分享", fNews.length, false, String(newsPane)],
    ["pioneers", "人物与项目", fPioneers.length, false, String(pioneersPane)],
    ["code", "代码动态", fCommits.length || fRepos.length, hotRepos > 0, String(codePane)],
  ], S.tab, "rd", "风向分区"));
}

function render(ctx, d = {}) {
  S.lastData = d || {};
  const parsed = parseRadar(S.lastData);
  const { pioneers, news, repos, commits, adoptedCount } = parsed;
  const body = renderBody(parsed);
  return html`${stats([
      [pioneers.length, "关注行家"],
      [repos.length, "追踪代码仓"],
      [news.length + commits.length, "动态与最近提交"],
      [adoptedCount, "已吸收落地实践"],
    ])}
    <div class="filters">
      <div class="chips" role="group" aria-label="按行家筛选">
        <button type="button" class="chipbtn" data-rd-who="" aria-pressed="${String(!S.who)}">全部</button>
        ${pioneers.map((p) => html`<button type="button" class="chipbtn" data-rd-who="${p.id}" aria-pressed="${String(S.who === p.id)}">${p.short}</button>`)}
      </div>
      <input id="rd-q" type="search" placeholder="搜人物、项目、提交或灵感关键词" value="${S.q}" aria-label="搜风向内容">
      <span id="rd-clear-wrap">${clearBtn()}</span>
    </div>
    <div id="rd-body">${body}</div>`;
}

function mount(root, c) {
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-rd-tab],[data-rd-who],[data-rd-save],[data-rd-clear]");
    if (!b) return;
    const d = b.dataset;
    if (d.rdTab) { S.tab = d.rdTab; return c.rerender(); }
    if ("rdWho" in d) { S.who = S.who === d.rdWho ? "" : d.rdWho; return c.rerender(); }
    if (d.rdClear) {
      S.who = ""; S.q = "";
      const qEl = globalThis.document?.getElementById?.("rd-q");
      if (qEl) qEl.value = "";
      return c.rerender();
    }
    if (d.rdSave) {
      const item = S.saveMap.get(d.rdSave);
      if (!item || S.saving) return;
      S.saving = d.rdSave; c.rerender();
      try {
        const j = await post("/api/feedback", {
          op: "new", kind: "want", title: item.title, body: item.body,
          component: "agent-kit 脚本", severity: "normal", agent: "你（风向）",
        });
        S.saved.add(normKey(item.title));
        window.toast?.(j?.dup ? `${j.id} 已在需求池，记作又遇到一次` : `已记入需求池 ${j?.id || ""}`.trim());
        S.saving = "";
        await load(c, true);
      } catch (err) {
        S.saving = ""; c.rerender();
        window.toast?.("没记入：" + err.message);
      }
    }
  });
  root.addEventListener("input", (e) => {
    if (!c.active() || e.target.id !== "rd-q") return;
    S.q = e.target.value;
    if (!rerenderBodyOnly()) c.rerender();
  });
}

const hold = () => globalThis.document?.activeElement?.id === "rd-q";

export default { id: "radar", load, render, mount, head, hold };

// 「环境」页（新结构，总计划 M8；老的是 app.js 的 viewEnv / trendPart / agentsPart / servicesPart）：四台装了什么、版本；磁盘；趋势；agent 能力；服务与端口。
// 数据：/api/status（外壳给 render 的第二个参数）+ GET /api/history（kit-history 每 6 小时一次）。
// 曲线（<svg class="spark">）和指上去的浮窗在 core/spark.js（监控页也用；计划 4.4：页面之间不互相 import）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, pill, empty, table, action } from "../core/ui.js";
import { HOSTS, bytes, hostChip, th, diskCls, memText, loadText } from "../core/fmt.js";
import { spark, when, val, installSparkTip } from "../core/spark.js";   // 曲线和指上去的浮窗（监控页也用）

const S = { hist: null, busy: false, histAll: false, allPorts: false };
const AGENT_NAMES = { claude: "Claude Code", codex: "Codex", gemini: "Gemini CLI", agy: "Antigravity", zcode: "GLM (zcode)", dsh: "DeepSeek (DSH)", cursor: "Cursor", code: "VS Code" };
const ADDABLE = ["claude", "codex", "agy"];   // 接入中心能给四台加的（onboard.py 的 CLI）
const ROWS = [
  ["系统", (e) => e.os?.pretty], ["CPU", (e) => (e.cpu ? `${e.cpu.model || ""} · ${e.cpu.cores} 核` : null)], ["内存", memText], ["负载", loadText],
  ["GPU", (e) => (e.gpu || []).map((g) => g.name + (g.mem ? ` ${g.mem}` : "")).join("；") || null],
  ["git", (e) => e.tools?.git, true], ["python", (e) => e.tools?.python, true], ["conda", (e) => (e.tools?.conda ? `${e.tools.conda}（${(e.conda_envs || []).length} 个环境）` : null)],
  ["node", (e) => e.tools?.node, true], ["docker", (e) => (e.tools?.docker ? `${e.tools.docker}${e.docker ? ` · 运行 ${e.docker.running} / 镜像 ${e.docker.images}` : ""}` : null)],
  ["CUDA", (e) => e.tools?.nvcc], ["ffmpeg", (e) => e.tools?.ffmpeg],
  ["Claude Code", (e) => e.agents?.claude, true], ["Codex", (e) => e.agents?.codex, true], ["Gemini CLI", (e) => e.agents?.gemini, true], ["Antigravity", (e) => e.agents?.agy, true], ["Cursor", (e) => e.agents?.cursor], ["VS Code", (e) => e.agents?.code],
  ["skills", (e) => (e.skills ? Object.entries(e.skills).map(([k, v]) => `${k} ${v}`).join(" · ") : null)],
  ["Syncthing", (e) => e.services?.syncthing], ["Tailscale", (e) => e.services?.tailscale], ["agent-kit", (e) => e.kit, true],
];

async function load(c, force) {
  if (S.busy || (S.hist && !force)) return;
  S.busy = true;
  try { S.hist = await get("/api/history"); } catch (e) { S.hist = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

function sparkRow(label, pts, t0, t1, max, fmt, cls) {
  if (!pts.length) return html`<div class="srow"><span class="mono">${label}</span><span class="muted small">没有数据</span><span></span></div>`;
  const v = pts[pts.length - 1][1], d = pts.length > 1 ? v - pts[0][1] : 0;
  const delta = Math.abs(d) < (fmt === "pct" ? 0.05 : 1) ? "" : `${d > 0 ? "+" : "−"}${fmt === "pct" ? Math.abs(d).toFixed(1) : Math.abs(d)}`;
  return html`<div class="srow"><span class="mono" title="${label}">${label}</span>${spark(pts, t0, t1, max, fmt, `${label}：现在 ${val(v, fmt)}`)}
    <span class="num ${cls ? cls(v) : ""}"${delta ? raw(` title="比 ${when(pts[0][0])} ${d > 0 ? "多" : "少"} ${delta.slice(1)}${fmt === "pct" ? " 个百分点" : " 个"}"`) : ""}>${fmt === "pct" ? `${Math.round(v)}%` : html`${v}<small class="muted">/${max}</small>`}${delta ? html` <small class="muted">${delta}</small>` : ""}</span></div>`;
}
const WHAT = (w) => { const [k, n] = String(w).split("."); return k === "tool" ? n : k === "agent" ? AGENT_NAMES[n] || n : k === "skills" ? `${n === "agents" ? "~/.agents" : AGENT_NAMES[n] || n} 的 skills 数` : k === "os" ? "系统" : w; };

function trend(d) {
  const h = S.hist, note = { note: "磁盘、内存、没提交仓库这些天怎么变的。", more: html`<p>每 6 小时记一次。</p><p>指到曲线上看每一次的值。</p>` };
  if (!h) return part("趋势", note, empty("正在读取历史记录…"));
  if (h.ok === false) return part("趋势", note, empty(h.error));
  const ms = h.metrics || [];
  if (!ms.length) return part("趋势", note, empty(`还没有历史记录${h.missing ? "（中枢上还没有 ~/.cache/kit-status/history）" : ""}。第一次记录后出现。`));
  const t0 = ms[0].t, t1 = ms[ms.length - 1].t;
  const cards = HOSTS.filter((hn) => ms.some((m) => m.hosts?.[hn])).map((hn) => {
    const ser = (fn) => ms.map((m) => [m.t, m.hosts?.[hn] ? fn(m.hosts[hn]) : null]).filter(([, v]) => v != null && Number.isFinite(v));
    const mounts = [...new Set(ms.flatMap((m) => Object.keys(m.hosts?.[hn]?.disks || {})))];
    const disk = (mt) => (x) => { const k = x.disks?.[mt]; return k && k[1] ? k[0] / k[1] * 100 : null; };
    const mem = (x) => (x.mem_used != null && x.mem_total ? x.mem_used / x.mem_total * 100 : null);
    const repos = Math.max(1, ...ser((x) => x.repos).map(([, v]) => v));
    const pct = (v) => (v == null ? "—" : Math.round(v) + "%");
    const recent = ms.filter((m) => m.hosts?.[hn]).slice(-20).reverse();
    return html`<article class="card"><h3>${hn}</h3><div class="sparks">${mounts.map((mt) => sparkRow(mt, ser(disk(mt)), t0, t1, 100, "pct", (v) => diskCls(v, d)))}
      ${sparkRow("内存", ser(mem), t0, t1, 100, "pct")}${sparkRow("未提交仓库", ser((x) => x.dirty), t0, t1, repos, "n")}
      <div class="srow axis small muted"><span></span><span class="ends">${t1 > t0 ? html`<span>${when(t0)}</span>` : ""}<span>${when(t1)}</span></span><span></span></div></div>
      <details class="small"><summary>数据表</summary>${table({ cards: false, cols: [{ th: "时间" }, ...mounts.map((mt) => ({ th: mt, cls: "r" })), { th: "内存", cls: "r" }, { th: "未提交", cls: "r" }],
        rows: recent.map((m) => { const x = m.hosts[hn]; return [when(m.t), ...mounts.map((mt) => pct(disk(mt)(x))), pct(mem(x)), x.dirty ?? "—"]; }) })}</details></article>`;
  });
  const groups = new Map();   // 环境变化：同一时间、同一项、同样新旧值的几台合成一行
  for (const c of h.changes || []) { const k = [c.t, c.what, c.old, c.new].join("|"); if (!groups.has(k)) groups.set(k, { ...c, hosts: [] }); groups.get(k).hosts.push(c.host); }
  const list = [...groups.values()].sort((a, b) => b.t - a.t), shown = S.histAll ? list : list.slice(0, 12);
  return part("趋势", note, html`${ms.length < 4 || t1 - t0 < 3 * 86400 ? html`<p class="muted small">数据还少（${ms.length} 次记录${t1 > t0 ? `，${when(t0)} 起` : ""}），攒几天就有曲线。</p>` : ""}
    <div class="grid2">${cards}</div><h3 class="sub">环境变化 <span class="muted small">和上一次记录相比，哪台的什么版本变了</span></h3>
    ${shown.length ? html`${table({ cards: false, cols: [{ th: "时间", cls: "small" }, { th: "机器" }, { th: "什么" }, { th: "变化", wide: true }], rows: shown.map((c) => [when(c.t),
        html`<div class="chips">${c.hosts.map(hostChip)}</div>`, WHAT(c.what), html`<span class="mono small">${c.old == null ? html`<span class="muted">（新出现）</span>` : c.old} → <b>${c.new == null ? "（没有了）" : c.new}</b></span>`]) })}
      ${list.length > 12 ? html`<button type="button" class="link small" data-en-hist-all="1">${S.histAll ? "只看最近 12 条" : `显示全部 ${list.length} 条`}</button>` : ""}`
      : empty("还没有变化。第一次记录只存基线，之后版本有变化才出现在这里。")}`);
}

const STALE_NET_S = 3 * 3600;   // 网络巡检超过 3 小时未刷新标「数据过期」，不再当成实时合规
function netVerify(d) {
  const nv = d.net_verify || {}, sampled = HOSTS.filter((h) => nv[h]);
  if (!sampled.length) return "";
  const hosts = HOSTS.filter((h) => d.env?.[h] || nv[h]);
  const nowSec = Date.now() / 1000;
  const isStale = (x) => !x || !x.collected_at || nowSec - x.collected_at > STALE_NET_S;
  const failN = hosts.filter((h) => nv[h] && !isStale(nv[h]) && nv[h].gate_ok !== true).length;
  const unkN = hosts.filter((h) => !nv[h] || isStale(nv[h])).length;
  const summary = failN || unkN
    ? pill(failN ? "crit" : "warn", [failN ? `${failN} 台未过闸门` : "", unkN ? `${unkN} 台缺测/过期` : ""].filter(Boolean).join(" · "))
    : pill("ok", "已采机器均通过准入闸门");
  const rows = hosts.map((h) => {
    const x = nv[h];
    if (!x) return [html`<b>${h}</b>`, html`<span class="muted">—</span>`, html`<span class="muted">—</span>`, pill("warn", "未知"), html`<span class="muted">—</span>`, html`<span class="muted">—</span>`, pill("warn", "缺测")];
    const stale = isStale(x), px = x.proxy || {}, tr = x.egress_trace || {}, ts = x.tailscale || {}, bh = x.browser_hygiene || {}, iss = x.issues || [];
    const tsCell = ts.status_ok === false || ts.exit_active == null ? pill("warn", "未知") : ts.exit_active ? pill("crit", "套娃开启") : pill("ok", "无环路");
    const verdict = stale
      ? html`${pill("warn", "数据过期")}${iss.length ? html` <span class="small warn">${iss.map((i) => i.code).join("、")}</span>` : ""}`
      : x.gate_ok !== true
        ? html`${pill("crit", "未过闸门")}${iss.length ? html` <span class="small warn">${iss.map((i) => i.code).join("、")}</span>` : ""}`
        : iss.length
          ? html`${pill("warn", `${iss.length} 项提醒`)} <span class="small muted">${iss.map((i) => i.code).join("、")}</span>`
          : pill("ok", "合规");
    return [
      html`<b>${h}</b>${x.collected_at ? html`<br><span class="muted small">${ago(x.collected_at)}</span>` : ""}`,
      px.listening ? html`${pill("ok", `:${px.port || 7897}`)}${px.pinned_ok ? html` <span class="mono small">${px.pinned_now}</span>` : html` ${pill("warn", "未锁固定组")}`}` : pill("crit", "未监听"),
      tr.ok ? html`${pill(tr.loc === x.expected_country ? "ok" : "crit", tr.loc || "—")} <span class="muted small">${tr.ms} ms</span>` : html`<span class="muted small">${tr.error || "离线"}</span>`,
      tsCell,
      x.awesun?.running ? pill("ok", "在线保护") : html`<span class="muted small">未运行</span>`,
      bh.webrtc_locked && bh.doh_off ? pill("ok", "已锁") : pill("idle", "待锁策略"),
      verdict,
    ];
  });
  return part("网络与出口一致性", { note: "每台的代理固定锁、真实出口归属、向日葵白名单与浏览器防漏策略。", more: html`<p>准入硬闸门依此拦截不合格的新设备或新 agent；超过 3 小时未重采标过期。</p>` },
    html`<p class="small">${summary}</p>
      ${table({ cards: false, cols: [{ th: "机器" }, { th: "本地代理 / 固定锁" }, { th: "出口归属" }, { th: "Tailscale 环路" }, { th: "向日葵" }, { th: "WebRTC / DoH" }, { th: "巡检结论", wide: true }], rows })}`);
}

function agents(d) {
  const ag = d.agents || {}, hosts = HOSTS.filter((h) => ag[h]);
  if (!hosts.length) return "";
  const rows = Object.entries(AGENT_NAMES).map(([k, name]) => [html`<b>${name}</b>`, ...hosts.map((h) => {
    const a = ag[h].agents?.[k];
    if (!a || !a.installed) return ADDABLE.includes(k)   // 接入中心（11-16）：出一张动作卡，在「待你决定」点「照做」才装
      ? html`<span class="muted">—</span> ${action({ label: "添加", kind: "quiet", data: { "ob-add": h, agent: k }, title: `给 ${h} 加 ${name}：先出一张卡列出步骤` })}` : html`<span class="muted">—</span>`;
    const mcpView = a.mcp?.length
      ? (a.mcp.length > 5
          ? html`<details class="small"><summary>MCP（${a.mcp.length}）${!["zcode", "dsh"].includes(k) ? html` <span class="warn">（偏多，点开看）</span>` : "（点开看）"}</summary><span class="muted">${a.mcp.join("、")}</span></details>`
          : html`MCP（${a.mcp.length}）：${a.mcp.join("、")}`)
      : "";
    return html`<span class="small">${[a.version ? html`<span class="mono">${a.version}</span>` : "已安装",
      a.skills ? html`skills ${a.skills.length}${a.skills_broken?.length ? html` <span class="warn">（${a.skills_broken.length} 个失效）</span>` : ""}` : "",
      mcpView, a.mcp_project?.length ? `项目级 MCP：${a.mcp_project.join("、")}` : "",
      a.rules?.file ? `规则 ${a.rules.file}（${bytes(a.rules.size)}）` : ""].filter(Boolean).map((x, i) => html`${i ? html`<br>` : ""}${x}`)}</span>`;
  })]);
  const diffs = [];
  for (const k of ["claude", "codex", "gemini", "agy"]) {
    const sets = hosts.filter((h) => ag[h].agents?.[k]?.installed && ag[h].agents[k].skills).map((h) => [h, new Set(ag[h].agents[k].skills)]);
    if (sets.length < 2) continue;
    const union = new Set(sets.flatMap(([, s]) => [...s]));
    for (const [h, s] of sets) { const miss = [...union].filter((x) => !s.has(x)); if (miss.length) diffs.push([AGENT_NAMES[k], hostChip(h), miss.length, `${miss.slice(0, 12).join("、")}${miss.length > 12 ? ` 等 ${miss.length} 个` : ""}`]); }
  }
  return part("agent 能力", { note: "每台装了哪些 agent、版本和技能数量。", more: html`<p>每小时更新。</p><p>没装的点「添加」：先出一张卡列步骤。</p><p>在「待你决定」点「照做」才开始装。</p>` },
    html`${table({ cards: false, cols: [{ th: "" }, ...hosts.map((h) => ({ th: html`${h}<br><span class="muted small">${ago(ag[h].collected_at)}</span>` }))], rows })}
    ${diffs.length ? html`<h3 class="sub">各台缺少的 skills（和其他机器比）</h3>${table({ cards: false, cols: [{ th: "agent" }, { th: "机器" }, { th: "缺", cls: "r" }, { th: "缺哪些", wide: true }], rows: diffs })}` : ""}`);
}

// ---- skill 和规则段、上游（第⑤块）：数据是 /api/status 的 skills_sync、upstream；老版 kit-status 没有这两个字段，整块不画 ----
const sha7 = (x) => String(x || "").slice(0, 7);
const RULE_STATE = { stale: "旧了", missing: "缺", "no-section": "没有规则段", broken: "标记不成对，要人看" };
function skillsSync(d) {
  const ss = d.skills_sync;
  if (!ss || !ss.hosts) return "";
  const hosts = HOSTS.filter((h) => ss.hosts[h]);
  if (!hosts.length) return "";
  const info = hosts.map((h) => {
    const x = ss.hosts[h], rules = (x.rules || []).filter((r) => r.state !== "ok"), own = x.own || [];
    const miss = own.flatMap((o) => o.missing || []), stale = own.flatMap((o) => o.stale || []);
    return { h, x, rules, miss, stale, okN: own.reduce((n, o) => n + (o.ok || 0), 0), ahead: x.ahead > 0, behind: !(x.ahead > 0) && !!(ss.main && x.head && x.head !== ss.main) };
  });
  const bad = info.filter((i) => i.ahead || i.behind || i.rules.length || i.miss.length || i.stale.length || i.x.error).length;
  const rows = info.map(({ h, x, rules, miss, stale, okN, ahead, behind }) => {
    const names = (l) => `${l.slice(0, 8).join("、")}${l.length > 8 ? ` 等 ${l.length} 个` : ""}`;
    return [html`<b>${h}</b>`,
      html`<span class="mono${behind || ahead ? " warn" : ""}">${sha7(x.head) || "—"} / ${sha7(ss.main) || "—"}</span>${behind ? html` <span class="warn small">落后</span>` : ""}${ahead ? html` <span class="warn small" title="本机有没推上去的提交：推上去之前规则段和 skill 不自动发">${x.behind > 0 ? "分叉" : `领先 ${x.ahead}`}</span>` : ""}${x.dirty ? html` <span class="muted small">本机有 ${x.dirty} 处没提交</span>` : ""}`,
      !(x.rules || []).length ? html`<span class="muted">—</span>` : rules.length
        ? html`${pill("warn", `${rules.length} 个要更新`)}<details class="small"><summary>哪几个</summary>${rules.map((r) => html`<div><span class="mono">${r.file}</span> ${RULE_STATE[r.state] || r.state}</div>`)}</details>` : pill("ok", "一致"),
      miss.length || stale.length ? html`${pill("warn", `缺 ${miss.length} · 旧 ${stale.length}`)}<details class="small"><summary>哪几个</summary>${miss.length ? html`<div>缺：${names(miss)}</div>` : ""}${stale.length ? html`<div>旧：${names(stale)}</div>` : ""}</details>`
        : html`${pill("ok", `${okN} 个都对`)}`,
      html`${x.error ? html`<span class="warn small">${x.error}</span><br>` : ""}<span class="muted small">${x.collected_at ? ago(x.collected_at) : "—"}</span>`];
  });
  return part("skill 和规则段", { note: "每台的 skill、规则段和 agent-kit 正本一致不一致。", more: html`<p>agent-kit 一列：本机提交 / 正本提交，落后、领先（有没推的提交）、分叉标黄；领先和分叉时规则段和 skill 不自动发。</p><p>kit-env 每次跑都会自己对齐。</p><p>用户自己装的同名 skill 不算毛病。</p>` },
    html`<p class="small">${bad ? pill("warn", `${bad} 台没对齐`) : pill("ok", "四台都和正本一致")} <span class="muted">正本 ${sha7(ss.main) || "—"}${ss.main_at ? `，${ago(ss.main_at)}提交` : ""}</span></p>
      ${table({ cards: false, cols: [{ th: "机器" }, { th: "agent-kit（本机 / 正本）" }, { th: "规则段" }, { th: "自带 skill" }, { th: "上次同步" }], rows })}`);
}

// state 取值照 agent-kit bin/kit-upstream 的 check_vendor / check_watch（would-* 只在 --dry-run 的输出里，不进状态文件）
const UP_STATE = { same: ["ok", "已是最新"], "auto-updated": ["ok", "自动上了"], "waiting-kev": ["warn", "等 kev 筛"], "card-open": ["warn", "有疑点，已开卡"],
  skipped: ["idle", "这版不上（点了不上）"], "watch-same": ["ok", "没变"], "watch-new": ["idle", "官方有更新"], error: ["crit", "出错"] };
const UP_QUIET = ["same", "watch-same", "skipped"];
function upstream(d) {
  const u = (d.upstream || {}).ubuntu || {}, repos = u.repos || [];   // kit-status 照采集器的样子按机器放（{机器: 数据}），上游只在 ubuntu 跑
  if (!repos.length) return "";
  const hot = repos.filter((r) => r.state && !UP_QUIET.includes(r.state)).length;
  return part("上游", { note: "pstack、ponytail 这些上游有没有新版、自动上了没有。", more: html`<p>ubuntu 每小时看一次。</p><p>有疑点的开了「待你决定」卡，点了才会上。</p>` },
    html`<p class="small">${hot ? pill("warn", `${hot} 个有动静`) : pill("ok", "都是最新")} <span class="muted">${u.collected_at ? `${ago(u.collected_at)}看的` : ""}</span></p>
      ${table({ cards: false, cols: [{ th: "上游" }, { th: "固定的提交" }, { th: "最新提交" }, { th: "状态" }, { th: "理由", wide: true }],
        rows: repos.map((r) => { const [cls, txt] = UP_STATE[r.state] || ["idle", r.state || "—"];
          return [html`<b>${r.name}</b> <span class="muted small">${r.role === "watch" ? "只看" : ""}</span>`, html`<span class="mono">${sha7(r.pin) || "—"}</span>`, html`<span class="mono">${sha7(r.latest) || "—"}</span>`,
            html`${pill(cls, txt)}${r.card ? html` <span class="muted small">卡 ${r.card}</span>` : ""}`, html`<span class="small">${r.why || ""}</span>`]; }) })}`,
    html`<a class="link small" href="#radar">去「风向」看人物与提交流 →</a>`);
}

function services(d) {
  const sv = d.services || {}, hosts = HOSTS.filter((h) => sv[h]);
  if (!hosts.length) return "";
  const mini = (rows) => html`<div class="tbl-wrap scroll"><table class="t"><tbody>${rows}</tbody></table></div>`;
  const cards = hosts.map((h) => {
    const s = sv[h], ports = (s.ports || []).filter((p) => !p.loopback || S.allPorts).sort((a, b) => a.port - b.port), jobs = (s.jobs || []).filter((j) => j.custom !== false);
    const top = (list, fmt) => (list || []).slice(0, 5).map((p) => html`<tr><td>${p.name}</td><td class="r">${fmt(p.value)}</td></tr>`);
    return html`<article class="card"><h3>${h} <span class="muted small">${ago(s.collected_at)}</span></h3>
      <h4 class="mini-h">监听端口 ${ports.length}</h4>${ports.length ? mini(ports.map((p) => html`<tr><td class="r mono">${p.port}</td><td>${p.process || p.container || "—"}${p.container && p.process ? html` <span class="chip">${p.container}</span>` : ""}</td><td class="small muted">${p.loopback ? "仅本机" : "对外"}</td></tr>`)) : html`<p class="muted small">没有对外的端口</p>`}
      ${(s.docker?.containers || []).length ? html`<h4 class="mini-h">docker 容器 ${s.docker.containers.length}</h4>${mini(s.docker.containers.map((c) => html`<tr><td>${c.name}</td><td class="small muted">${c.image}</td><td class="small">${c.state === "running" ? pill("ok", "运行") : pill("idle", c.state || c.status)}</td></tr>`))}` : ""}
      <h4 class="mini-h">定时任务 / 常驻服务 ${jobs.length}</h4>${jobs.length ? mini(jobs.map((j) => html`<tr><td class="small nw"><span class="chip">${j.kind}</span></td><td class="small">${j.name || j.schedule || ""}${j.command ? html`<div class="path muted">${j.command.slice(0, 160)}</div>` : ""}</td>
        <td class="small">${j.last_exit ? html`<span class="warn">退出码 ${j.last_exit}</span>` : j.state || ""}</td></tr>`)) : html`<p class="muted small">没有</p>`}
      <h4 class="mini-h">最占内存</h4><div class="tbl-wrap"><table class="t"><tbody>${top(s.top_mem, bytes)}</tbody></table></div>
      <h4 class="mini-h">最占 CPU（累计）</h4><div class="tbl-wrap"><table class="t"><tbody>${top(s.top_cpu, (v) => (v >= 3600 ? (v / 3600).toFixed(1) + " 小时" : Math.round(v / 60) + " 分钟"))}</tbody></table></div></article>`;
  });
  return part("服务与端口", { note: "各台的端口、容器、定时任务和大进程。", more: html`<p>系统自带的不列。</p>` },
    html`<label class="small"><input type="checkbox" id="en-allports"${S.allPorts ? " checked" : ""}> 也显示只监听本机的端口</label><div class="grid2">${cards}</div>`);
}

function render(ctx, d = {}) {
  const env = d.env || {};
  if (!Object.keys(env).length) return part("环境", "", empty("还没有环境数据。ubuntu 每 30 分钟采集一次。"));
  const rows = ROWS.map(([k, f, cmp]) => {
    const vals = HOSTS.map((h) => (env[h] ? f(env[h]) : null)), present = vals.filter(Boolean);
    const major = [...present].sort((a, b) => present.filter((x) => x === b).length - present.filter((x) => x === a).length)[0];
    return html`<tr><td><b>${k}</b></td>${HOSTS.map((h, i) => { const v = vals[i], diff = cmp && v && major && v !== major, miss = cmp && !v && present.length;   // 黄底 / 虚线挂在 td 上（app.css td.diff / td.miss）
      return html`<td class="${diff ? "diff" : miss ? "miss" : ""}"${diff ? raw(' title="和其他机器不一致"') : miss ? raw(' title="这台没有"') : ""}>${v || html`<span class="muted">—</span>`}</td>`; })}</tr>`;
  });
  const t = th(d);
  const disks = HOSTS.filter((h) => env[h]?.disks?.length).map((h) => html`<article class="card"><h3>${h}</h3><div class="disks">${env[h].disks.map((k) => { const pct = k.used / k.total * 100;
    return html`<div class="disk env-disk"><span class="mono">${k.mount}</span><div class="meter ${diskCls(pct, d)}"><i style="width:${pct.toFixed(1)}%"></i></div><span class="num muted">剩 ${bytes(k.free)}</span></div>`; })}</div></article>`);
  const conda = HOSTS.filter((h) => env[h]?.conda_envs?.length).map((h) => html`<div><b>${h}</b><div class="chips">${env[h].conda_envs.map((n) => html`<span class="chip">${n}</span>`)}</div></div>`);
  return html`${part("对照表", raw('<span class="diff-demo">黄底</span>是和别台不一样，<span class="miss-demo">虚线</span>是这台没有。'),
      html`<div class="tbl-wrap"><table class="t"><thead><tr><th>项目</th>${HOSTS.map((h) => html`<th>${h}<br><span class="muted small">${env[h] ? ago(env[h].collected_at) : "未采集"}</span></th>`)}</tr></thead><tbody>${rows}</tbody></table></div>`)}
    ${part("磁盘", `黄色 ≥${t.disk_warn_pct}%，红色 ≥${t.disk_crit_pct}%。`, html`<div class="grid4">${disks}</div>`)}
    ${trend(d)}
    ${conda.length ? part("Python 环境", "conda 环境名称。", html`<div class="env-conda">${conda}</div>`) : ""}
    ${netVerify(d)}${agents(d)}${skillsSync(d)}${upstream(d)}${services(d)}`;
}


function mount(root, c) {
  installSparkTip(root);
  root.addEventListener("click", (e) => { if (c.active() && e.target.closest("[data-en-hist-all]")) { S.histAll = !S.histAll; c.rerender(); } });
  root.addEventListener("click", async (e) => {   // 「添加」agent：出动作卡（接入中心关着时回「没开」）
    const b = c.active() && e.target.closest("[data-ob-add]");
    if (!b) return;
    try {
      await post("/api/onboard/card", { action: "add-agent", params: { host: b.dataset.obAdd, agent: b.dataset.agent } });
      window.toast?.("出了一张卡：在「待你决定」看步骤，点「照做」才开始");
    } catch (err) { window.toast?.("没出成：" + err.message); }
  });
  root.addEventListener("change", (e) => { if (c.active() && e.target.id === "en-allports") { S.allPorts = e.target.checked; c.rerender(); } });
}

export default { id: "env", load, render, mount };

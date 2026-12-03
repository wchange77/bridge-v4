// 「今天」页（总览；总计划 M8 最后一页，从老 app.js 的 viewOverview 和二十来个函数搬过来）。阶段 2 起是拼装页：各块按所属插件开没开出（on(插件)）。
// 甲板、待你决定、问舰桥、告警、四台机器和 dsh-superagent。
// 拼字符串、esc 转义的写法照旧；id 用 ov- 前缀，data- 属性用 data-ov-*；去别的页用全站的 data-go。页眉那行（「最近动态」）由 head() 给。
// 和别的页共用的经外壳拿：告警「知道了」的记录（BridgeShell.acks / setAcks，页眉和侧栏的严重告警数也用）、审批卡（cards / setCards：侧栏「待你决定」也用，
// app.js 照旧每 30–60 秒取一次）、分组导航开没开（nav）、页名（tabName）、修完重取 /api/status（refresh）。一键修复、值班、待办、本机代理、空间汇总、项目决策这页自己取。
import { esc, raw, $ } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { pill, moreHtml, cardOptions, recLine, recPlan, tabsHtml, flashOpts } from "../core/ui.js";
import { HOSTS, bytes, th, diskCls, md as mdHtml } from "../core/fmt.js";
import { projectGroups } from "../core/projects.js";
import { memText, loadText } from "../core/fmt.js";

let C = { active: () => false, rerender() {} };   // 外壳给的 ctx（load / render / mount 时记下）
let D = {};   // 这次画的 /api/status 数据（告警阈值 th 用）
const SH = () => window.BridgeShell;
const NAV = () => !!SH()?.nav?.();
const ACKS = () => SH()?.acks?.() || {};
const CARDS = () => SH()?.cards?.() || null;
const setCards = (j) => SH()?.setCards?.(j);
const toast = (m) => window.toast?.(m);
const on = (p) => SH()?.has?.(p) ?? true;   // 拼装页（阶段 2）：这一块的插件开着才取数、才画（拿不到开关 = 全开）
const part = (title, note, body, act = "", more = "") => (note && note.constructor === Object && ({ note, more = "" } = note),   // 拼字符串版（同老 app.js 的 part / table / tableCards / mdInline）
  `<div class="part"><div class="label"><h2>${esc(title)}</h2>${moreHtml(title, more)}${note ? `<p>${note}</p>` : ""}${act ? `<div class="part-act">${act}</div>` : ""}</div><div class="body">${body}</div></div>`);
const table = (head, rows) => `<div class="tbl-wrap"><table class="t"><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>`;
const tableCards = (head, rows) => table(head, rows).replace('class="tbl-wrap"', 'class="tbl-wrap cards"');   // 窄屏（≤720px）一行变一张卡
const mdInline = (s) => esc(s).replace(/`([^`]+)`/g, '<span class="mono">$1</span>').replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");

const S = {
  ask: { q: "", local: false, busy: false, res: null, err: "" }, pair: null, deckOpen: false, batchArm: "", recArm: false, groupOpen: {}, openKinds: new Set(), showAcked: false,
  alertIndex: new Map(), agentd: null, summary: null, decisions: null, timer: 0,
  tab: "alerts", ackAllArm: false };
// ---------- 告警：同类合并、"知道了"、忽略 7 天 ----------
const KINDS = {
  offline: "连不上", disk: "磁盘空间", backup: "备份异常", "collect-error": "采集失败", "env-stale": "环境数据过期",
  "broken-git": "空 .git（没有版本记录）", "empty-repo": "空仓库（从没提交）", unpushed: "有提交没推送",
  "dirty-stale": "长期没提交的改动", "handoff-stale": "交接记录过期", dupscan: "查重",
  deploy: "舰桥上线", "disk-health": "中枢硬盘健康", protect: "正本镜像", memory: "内存与负载", job: "长任务",
  sync: "和正本对不上", work: "开工了没收工", offload: "可以移走的工作副本", feedback: "新的 bug / 需求", sysdisk: "系统盘太满", tailscale: "Tailscale", scan: "文件索引没更新", addr: "地址变了", proxy: "中枢代理", other: "其他",
};
const KIND_ORDER = Object.keys(KINDS);
const LEVEL = { crit: 0, warn: 1, info: 2 };
const SEV = { crit: "严重", warn: "注意", info: "提示" };
function alertKind(a) {   // 新版 kit-status 自带 kind；旧版按标题推断
  if (a.kind && KINDS[a.kind]) return a.kind;
  const t = a.title || "";
  for (const [re, k] of [[/连不上/, "offline"], [/快满了|空间偏紧/, "disk"], [/环境数据过期/, "env-stale"], [/采集失败/, "collect-error"], [/^备份/, "backup"],
    [/没有版本记录/, "broken-git"], [/空仓库/, "empty-repo"], [/未提交改动/, "dirty-stale"], [/没推送/, "unpushed"], [/交接记录/, "handoff-stale"], [/查重/, "dupscan"]]) if (re.test(t)) return k;
  return "other";
}
const alertKey = (a) => a.key || [alertKind(a), a.where || "", (a.title || "").replace(/\d+/g, "#"), (a.detail || "").replace(/\d+(\.\d+)?/g, "#").slice(0, 200)].join("|");
function alertHidden(a) {
  const k = ACKS()[alertKey(a)];
  if (!k) return false;
  return k.mode === "until" || LEVEL[a.level] >= LEVEL[k.sig || "crit"];   // "知道了"：变得更严重时重新出现
}
function splitAlerts(alerts) {
  const vis = [], hid = [];
  for (const a of alerts) (alertHidden(a) ? hid : vis).push(a);
  return { vis, hid };
}
const alertActs = (a) => `<span class="acts"><button type="button" class="link" data-ov-ack="${esc(alertKey(a))}" data-ov-mode="same" title="30 天内不再显示；变得更严重时重新出现">知道了</button><button type="button" class="link" data-ov-ack="${esc(alertKey(a))}" data-ov-mode="until">忽略 7 天</button></span>`;
const alertRow = (a, acts = true) =>
  `<div class="alert ${a.level}" data-node="${a.level === "crit" ? "run" : ""}" data-node-id="a:${esc(alertKey(a))}"><span class="sev">${SEV[a.level]}</span><div><b>${esc(a.title)}</b>${a.detail ? `<div class="muted small">${esc(a.detail)}</div>` : ""}</div><span class="host-chip">${esc(a.where || "—")}</span>${acts ? alertActs(a) : ""}</div>`;
function alertBlock(alerts) {
  const { vis, hid } = splitAlerts(alerts);
  S.alertIndex = new Map(alerts.map((a) => [alertKey(a), a]));
  const groups = new Map();
  for (const a of vis) { const k = alertKind(a); if (!groups.has(k)) groups.set(k, []); groups.get(k).push(a); }
  const worst = (list) => list.reduce((w, a) => (LEVEL[a.level] < LEVEL[w] ? a.level : w), "info");
  const rows = [...groups.entries()].sort((x, y) => LEVEL[worst(x[1])] - LEVEL[worst(y[1])] || KIND_ORDER.indexOf(x[0]) - KIND_ORDER.indexOf(y[0])).map(([k, list]) => {
    if (list.length === 1) return alertRow(list[0]);
    const lvl = worst(list); const open = S.openKinds.has(k);
    const hosts = {}; list.forEach((a) => { hosts[a.where || "—"] = (hosts[a.where || "—"] || 0) + 1; });
    const chips = Object.entries(hosts).sort((a, b) => b[1] - a[1]).map(([h, n]) => `<span class="host-chip">${esc(h)} ${n}</span>`).join("");
    return `<div class="agroup ${lvl}"><div class="alert ${lvl}" data-node="${lvl === "crit" ? "run" : ""}" data-node-id="ak:${k}"><span class="sev">${SEV[lvl]}</span>
      <button type="button" class="link agroup-head" data-ov-akind="${k}" aria-expanded="${open}"><b>${esc(KINDS[k])}</b> <span class="muted">${list.length} 条 ${open ? "▴ 收起" : "▾ 展开"}</span></button>
      <span class="chips">${chips}</span><span class="acts"><button type="button" class="link" data-ov-ack-kind="${k}" title="这一类全部标为知道了">全部知道了</button></span></div>
      ${open ? `<div class="agroup-items">${list.map((a) => alertRow(a)).join("")}</div>` : ""}</div>`;
  }).join("");
  const hidden = hid.length ? `<div class="acked"><button type="button" class="link small" data-ov-acked>${S.showAcked ? "收起" : "显示"}已标为知道了/忽略的 ${hid.length} 条</button>
    ${S.showAcked ? `<div class="alerts">${hid.map((a) => alertRow(a, false).replace(/<\/div>$/, `<span class="acts"><button type="button" class="link" data-ov-unack="${esc(alertKey(a))}">恢复</button></span></div>`)).join("")}</div>` : ""}</div>` : "";
  return { html: (rows ? `<div class="alerts">${rows}</div>` : `<div class="empty">一切正常，没有需要处理的事。</div>`) + hidden, vis, hid };
}
async function ackAlerts(list, mode, clear) {
  try {
    const j = await post("/api/ack", { items: list.map((a) => ({ key: alertKey(a), sig: a.level, title: a.title })), mode, days: mode === "until" ? 7 : 30, clear: !!clear });
    SH()?.setAcks?.(j.acks || {}); C.rerender(); toast(clear ? "已恢复显示" : mode === "until" ? `已忽略 ${list.length} 条，7 天后重新出现` : `已标为知道了：${list.length} 条`);
  } catch (e) { toast("没保存成功：" + e.message); }
}

// 每台常驻的 kit-agentd（agent-kit 决策 30）：多久前推过一次、采集器有没有失败的
function agentdText(h) {
  const a = S.agentd?.agentd?.[h];
  if (!S.agentd) return `<span class="muted">—</span>`;
  if (!a) return `${pill("warn", "没装")} <span class="small muted">kit-agentd install</span>`;
  const age = (S.agentd.now - (a.at || 0)) / 60;
  const bad = Object.entries(a.collect || {}).filter(([, v]) => v && v.ok === false).map(([k]) => k);
  const when = age < 1 ? "刚刚" : age < 90 ? `${Math.round(age)} 分钟前` : `${Math.round(age / 60)} 小时前`;
  const ts = a.hub_via && a.hub && a.hub_via !== a.hub ? " · 经 Tailscale" : "";   // 局域网连不上中枢时，本机代理自动改走 Tailscale
  return age > 15 ? `${pill("crit", "掉线")} <span class="small muted">最后推送 ${esc(when)}</span>`
    : `${pill(bad.length ? "warn" : "ok", bad.length ? "部分失败" : "在线")} <span class="small muted">${esc(when)}${ts}${bad.length ? " · " + esc(bad.join("、")) + " 失败" : ""}</span>`;
}

// ---------- 版面（11-12 照苹果规范：第一眼看状态 → 要处理的清单 → 点开才看细节；v10.1 下面几块换成 shadcn 的标签页；docs/decisions/2026-11-12-界面按苹果规范重做.md） ----------
const ico = (id, cls = "") => `<svg class="ic${cls ? " " + cls : ""}" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const sysPct = (e) => { const k = (e.disks || []).find((x) => ["/", "/System/Volumes/Data"].includes(x.mount) || /^C:/i.test(x.mount)); return k ? k.used / k.total * 100 : null; };
function tiles(d, crit) {   // 第一层：四个状态块，点了跳到那一块（收着的会打开）
  const on = (d.machines || []).filter((m) => m.reachable !== false).length, n = CARDS()?.count || 0;
  const t = (jump, icon, tone, num, label) => `<button type="button" class="ov-tile ${tone}" data-ov-jump="${jump}"><span class="ov-tile-ic">${ico(icon)}</span><b>${num}</b><span>${label}</span></button>`;
  return `<div class="ov-tiles">${t("alerts", crit ? "alert" : "check", crit ? "red" : "green", crit, "严重告警")}${t("decide", "decide", n ? "blue" : "gray", n, "待你决定")}`
    + `${t("machines", "server", on < HOSTS.length ? "red" : "green", `${on}<small>/${HOSTS.length}</small>`, "台在线")}</div>`;
}
function bar() {
  return on("ask") ? `<div class="ov-bar">${askPart()}</div>` : "";
}
function card(id, icon, tone, title, count, body, act = "") {   // 第二层：要处理的清单，一直开着
  return `<section class="ov-card" id="ov-sec-${id}"><header><span class="ov-sec-ic ${tone}">${ico(icon)}</span><h2>${esc(title)}</h2>${count ? `<span class="ov-count">${count}</span>` : ""}
    ${act ? `<div class="ov-act">${act}</div>` : ""}</header>${body}</section>`;
}
const tabs = (list) => tabsHtml(list, S.tab, "ov", "今天");   // 第三层（v10.1 照 shadcn 的 Tabs）：一次只看一块（core/ui.js）
const paneHead = (sum, act = "") => `<div class="ov-pane-head"><span class="muted small">${sum}</span>${act ? `<div class="ov-act">${act}</div>` : ""}</div>`;
function machinesSummary(d) {   // 四台一行：圆点 + 名字 + 内存 + 系统盘（连不上的标红）
  return HOSTS.map((h) => {
    const m = (d.machines || []).find((x) => x.name === h) || {}, e = d.env?.[h] || {}, sp = sysPct(e);
    return `<span class="ov-m${m.reachable === false ? " down" : ""}"><i class="hdot" data-h="${esc(h)}"></i>${esc(h)}${m.reachable === false ? " 连不上"
      : `<small>${e.mem ? `内存 ${Math.round(e.mem.pct)}%` : ""}${e.mem && sp != null ? " · " : ""}${sp != null ? `系统盘 ${Math.round(sp)}%` : ""}</small>`}</span>`;
  }).join("");
}

function view(d) {
  const alerts = d.alerts || [];
  const block = alertBlock(alerts);
  const crit = block.vis.filter((a) => a.level === "crit").length, warn = block.vis.filter((a) => a.level === "warn").length;
  const env = d.env || {};
  const cards = HOSTS.map((h) => {
    const m = (d.machines || []).find((x) => x.name === h) || {};
    const e = env[h] || {};
    const repos = (d.projects_live?.[h]?.repos || []);
    const disks = (e.disks || []).slice(0, 6).map((k) => {
      const pct = k.used / k.total * 100; const cls = diskCls(pct, D);
      return `<div class="mini"><span class="mono">${esc(k.mount.length > 14 ? "…" + k.mount.slice(-13) : k.mount)}</span><div class="meter ${cls}"><i style="width:${pct.toFixed(1)}%"></i></div><span class="num muted">${bytes(k.free)}</span></div>`;
    }).join("");
    return `<article class="card" data-node="${m.reachable === false ? "" : "run"}" data-node-id="m:${esc(h)}" data-pulse="${Math.round((e.collected_at || e.ts || 0) * 1000) || ""}"><h3><span><i class="hdot" data-h="${esc(h)}"></i> ${esc(h)}</span> ${m.reachable === false ? pill("crit", "连不上") : pill("ok", m.self ? "中枢" : m.via === "ts" ? "在线 · Tailscale" : "在线")}</h3>
      <div class="muted small">${esc(e.os?.pretty || "")}</div>
      <dl class="kv"><dt>项目</dt><dd>${repos.length} 个仓库 · ${repos.filter((r) => r.dirty).length} 个有未提交</dd>
      <dt>本机代理</dt><dd>${agentdText(h)}</dd>
      <dt>agent</dt><dd>${["claude", "codex", "gemini"].filter((k) => e.agents?.[k]).map((k) => ({ claude: "Claude", codex: "Codex", gemini: "Gemini" }[k])).join("、") || "—"}</dd>
      ${e.mem ? `<dt>内存</dt><dd><div class="meter ${e.mem.pct >= th(D).mem_warn_pct ? "crit" : e.mem.pct >= th(D).mem_warn_pct - 10 ? "warn" : ""}" title="${esc(memText(e))}"><i style="width:${Math.min(100, e.mem.pct).toFixed(0)}%"></i></div><span class="small muted">${Math.round(e.mem.pct)}% · ${esc(loadText(e) || "")}</span></dd>` : ""}</dl>
      <div class="minis">${disks}</div></article>`;
  }).join("");
  const asks = (d.notes?.asks || []).filter((a) => a.level !== "idle"), nCards = CARDS()?.count || 0;
  const rp = recPlan(CARDS()?.open), recAll = rp.n ? `<button type="button" class="btn sm primary" data-ov-rec-all title="${esc(rp.summary)}">${S.recArm ? `确认：${esc(rp.summary)}` : `全部按推荐（${rp.n}）`}</button>` : "";
  const decide = nCards || asks.length ? card("decide", "decide", "blue", "待你决定", nCards + asks.length,
    (NAV() ? decideGrouped() : cardsPart()) + (asks.length ? `<div class="asks">${asks.map((a) => `<div class="ask"><div>${pill(a.level, a.tag)}</div><p>${esc(a.text)}</p></div>`).join("")}</div>` : ""), recAll) : "";
  const vis = block.vis.length, ackAll = vis ? `<button type="button" class="btn sm" data-ov-ack-all>${S.ackAllArm ? `确认：${vis} 条都标为知道了` : `全部知道了（${vis}）`}</button>` : "";
  const sa = superagentPart(d);
  const down = (d.machines || []).filter((m) => m.reachable === false).length;
  return tiles(d, crit) + bar() + emberPart(block.vis.filter((a) => a.level === "crit")) + decide + (on("activity") ? winsPart() : "") + tabs([
    ["alerts", "告警", vis || "", crit > 0, paneHead(vis ? `${vis} 条${crit ? ` · 严重 ${crit}` : ""}${warn ? ` · 注意 ${warn}` : ""}` : "没有告警", ackAll) + block.html],
    ["machines", "机器", `${HOSTS.length - down}/${HOSTS.length}`, down > 0, paneHead(machinesSummary(d))
      + `<div class="grid4">${cards}</div>`],
    ...(sa ? [["sa", "自动 agent", "", false, sa]] : []),
    ["phone", "手机", "", false, pairPart()],
  ]);
}

// dsh-superagent：DeepSeek 官方开源的研究原型（DSH 插件）。盯一个 GitHub 仓库，把人提的需求变成工单，
// 在独立 worktree 里干活，最后回原对话交 PR。数据来自各机器的 bin/kit-superagent（只读本地管理 API）。
// 一个 profile 一个实例、只盯一个仓库；agent 账号和提需求的人必须是两个 GitHub 身份。
function superagentPart(d) {
  const hosts = Object.keys(d.superagent || {});
  const inst = hosts.flatMap((h) => ((d.superagent[h] || {}).instances || []).map((x) => ({ h, x })));
  if (!inst.length) return "";
  const when = (ts) => { const t = Date.parse(ts + (ts && !ts.endsWith("Z") ? "Z" : "")); return Number.isFinite(t) ? ago(t / 1000) : "—"; };
  const cards = inst.map(({ h, x }) => {
    const [lvl, word] = !x.api_ok
      ? (x.manually_stopped ? ["info", "已停"] : ["warn", "没应答"])
      : x.setup_problem ? ["warn", "等配置"] : ["ok", "在跑"];
    const open = (x.tickets || []).map((t) => `<div class="small">${pill(t.stage === "working" ? "warn" : "info", t.stage || "—")} ${t.url ? `<a href="${esc(t.url)}" target="_blank" rel="noopener">${esc(t.title)}</a>` : esc(t.title)} <span class="muted">${esc(when(t.updatedAt))}</span></div>`).join("");
    const last = (x.ended || []).slice(0, 1).map((t) => `<div class="small muted">最近结束 ${esc(t.stage)}：${t.url ? `<a href="${esc(t.url)}" target="_blank" rel="noopener">${esc(t.title)}</a>` : esc(t.title)} · ${esc(when(t.updatedAt))}</div>`).join("");
    const prob = x.setup_problem ? `<div class="small muted">缺项 ${esc(x.setup_problem.place || "")}/${esc(x.setup_problem.code || "")}</div>` : "";
    return `<article class="card"><h3><span>${esc(h)} · ${esc(x.profile)}<span class="muted mono"> :${esc(String(x.port))}</span></span> ${pill(lvl, word)}</h3>
      <dl class="kv"><dt>agent</dt><dd class="mono">${esc(x.agent || "—")}</dd>
      <dt>仓库</dt><dd class="mono">${esc(x.repository || "—")}</dd>
      <dt>Worker</dt><dd>${x.api_ok ? `${esc(String(x.running ?? "—"))} 在跑 · ${esc(String(x.queued ?? "—"))} 排队 / 上限 ${esc(String(x.maxWorkers ?? "—"))}` : "—"}</dd></dl>
      ${prob}${open || '<div class="small muted">现在没有进行中的工单</div>'}${last}</article>`;
  }).join("");
  return part("自动干活的 agent",
    { note: "把 GitHub 上的 Issue 做成 PR。", more: "<p>有人提 Issue → 它在独立目录干活 → 交 PR。</p>"
      + "<p>一个实例只盯一个仓库。</p>" }, `<div class="grid4">${cards}</div>`);
}

// 总览顶上的甲板（设计见 docs/decisions/2026-11-02-前端重做.md）：左边大数字，右边星位图——ubuntu 是中枢，另三台连过来；
// 连线按那台数据的新鲜度（本机代理每 5 分钟推、kit-env 每 30 分钟采，取新的那个）：15 分钟内快流、45 分钟内慢流、更旧变暗、连不上砖红虚线
const DECK_POS = { ubuntu: [50, 48], mac: [16, 14], "win-desktop": [84, 14], "win-laptop": [50, 87] };
function deckPart(d, vis, stats, crit, warn) {
  const env = d.env || {}, now = Date.now() / 1000, hub = HOSTS.find((h) => (d.machines || []).find((m) => m.name === h)?.self) || "ubuntu";
  const sysPct = (e) => { const k = (e.disks || []).find((x) => ["/", "/System/Volumes/Data"].includes(x.mount) || /^C:/i.test(x.mount)); return k ? k.used / k.total * 100 : null; };
  const st = HOSTS.map((h, i) => {
    const m = (d.machines || []).find((x) => x.name === h) || {}, e = env[h] || {}, a = S.agentd?.agentd?.[h];
    const at = Math.max(e.collected_at || e.ts || 0, a?.at ? a.at + now - (S.agentd.now || now) : 0), age = at ? (now - at) / 60 : Infinity;
    const down = m.reachable === false, fresh = !down && age < 15, lnk = down ? "down" : age < 45 ? "live" : "stale";
    const repos = d.projects_live?.[h]?.repos || [], mine = vis.filter((x) => String(x.key || "").split("|")[1] === h);
    const nc = mine.filter((x) => x.level === "crit").length, sp = sysPct(e), [x, y] = DECK_POS[h] || [50, 50];
    const card = `<div class="st-card${down ? " down" : ""}" data-node="${down ? "" : "run"}" data-node-id="deck:${esc(h)}" data-pulse="${Math.round(at * 1000) || ""}">
      <div class="nm"><i></i>${esc(h)}${h === hub ? ` <span class="muted">· 中枢</span>` : ""}</div>
      <div class="sub${down ? " hot" : ""}">${down ? "连不上" : at ? `数据 ${esc(ago(at))}` : "还没采集"}</div>
      ${e.mem || sp != null ? `<div class="sub">${e.mem ? `内存 ${Math.round(e.mem.pct)}%` : ""}${e.mem && sp != null ? " · " : ""}${sp != null ? `系统盘 ${Math.round(sp)}%` : ""}</div>` : ""}
      <div class="sub${nc ? " hot" : ""}">${repos.length} 仓库 · ${repos.filter((r) => r.dirty).length} 未提交${nc ? ` · ${nc} 严重` : ""}</div></div>`;
    return { h, x, y, down, fresh, age, lnk, html: `<div class="stn${fresh ? " run" : down ? " down" : ""}" data-h="${esc(h)}" style="left:clamp(64px, ${x}%, calc(100% - 64px)); top:${y}%; --d:${(i * 0.7).toFixed(1)}s">${card}</div>` };
  });
  const [hx, hy] = DECK_POS[hub] || [50, 46];
  const lines = st.filter((s) => s.h !== hub).map((s) => `<line class="lnk ${s.lnk}" data-h="${esc(s.h)}" x1="${hx}" y1="${hy}" x2="${s.x}" y2="${s.y}" style="--flow:${s.age < 15 ? 6 : 12}s"/>`).join("");
  const online = st.filter((s) => !s.down).length, downs = st.filter((s) => s.down).map((s) => s.h), stale = st.filter((s) => s.lnk === "stale").map((s) => s.h);
  const line = (downs.length ? `${esc(downs.join("、"))} 连不上，其余<em>照常运转</em>。` : crit ? `四台都在线，有 ${crit} 条严重告警<em>等你处理</em>。` : `四台都在线，<em>一切如常</em>。`)
    + (stale.length ? ` ${esc(stale.join("、"))} 的数据超过 45 分钟没更新。` : "");
  return `<section class="deck" aria-label="四台机器概况"><div class="ghost" aria-hidden="true">BRIDGE</div>
    <div class="deck-l"><div class="deck-k">Bridge · 甲板 · ${esc(new Date().toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" }))}</div>
      <div class="deck-big"><div><b>${online}<small>/${HOSTS.length}</small></b><span>台在线</span></div><div><b class="${crit ? "hot" : ""}">${crit}</b><span>条严重告警</span></div><div><b>${warn}</b><span>条注意</span></div></div>
      <p class="deck-line">${line}</p></div>
    <div class="deck-map"><svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true"><ellipse class="orbit" cx="${hx}" cy="${hy}" rx="38" ry="40"/>${lines}</svg>${st.map((s) => s.html).join("")}</div>
    <div class="stats deck-stats">${stats}</div></section>`;
}

// ---------- 问舰桥（/api/ask，见 ask.py） ----------
function askPart() {
  const a = S.ask, r = a.res;
  return `<form class="filters" id="ov-ask-form"><input type="text" id="ov-ask-q" aria-label="向舰桥提问" value="${esc(a.q)}" placeholder="问舰桥：比如为什么磁盘快满了" maxlength="1000" ${a.busy ? "disabled" : ""}>
    <label class="small"><input type="checkbox" id="ov-ask-local" ${a.local ? "checked" : ""} ${a.busy ? "disabled" : ""}> 用本地模型</label>
    <button type="submit" class="btn primary" ${a.busy ? "disabled" : ""}>${a.busy ? "在想…" : "问"}</button></form>`
    + (a.local ? `<div class="small warn">会先启动 ubuntu 上的本地模型，要等 1–2 分钟。</div>` : "")
    + (a.busy ? `<div class="small" data-node="run" data-pulse="${Date.now()}">${pill("run", a.local ? "本地模型启动 / 回答中" : "回答中")}</div>` : "")
    + (a.err ? `<div class="small crit">${esc(a.err)}</div>` : "")
    + (r ? `<div class="report"><p class="md ov-ask-a">${mdInline(r.answer || "（没有回答）")}</p>
      <div class="muted small">模型 ${esc(r.model)}${r.local ? "（本地）" : ""} · 看了 ${esc((r.tools || []).join("、") || "—")} · ${(r.tokens || 0).toLocaleString()} tokens · ${r.secs} 秒</div></div>` : "");
}
async function askGo() {
  const a = S.ask; a.q = $("#ov-ask-q")?.value.trim() || ""; if (!a.q) return;
  a.busy = true; C.rerender();
  try { a.res = await post("/api/ask", { q: a.q, local: a.local }); }
  catch (e) { a.err = "没答上：" + e.message; }
  a.busy = false; C.rerender();
}

// ---------- 闪卡分级（用户 11-13：金 = 待你决定、赤金 = 严重告警、虹 = 今天的成就；动效在 app.js 的 BridgeFlash） ----------
const flashDeal = (k, i) => globalThis.BridgeFlash?.deal(k, i) || "";
function emberPart(crit) {   // 严重告警：每条一张赤金卡，排在「待你决定」前面；知道了 / 忽略 7 天照旧（data-ov-ack）
  if (!crit.length) return "";
  return `<div class="flash-stack">${crit.map((a, i) => `<div class="flash ember flash-card${flashDeal("ember:" + alertKey(a), i)}" data-node="run" data-node-id="a:${esc(alertKey(a))}">
    <div class="flash-head"><span class="flash-badge">严重告警</span><span class="small">${esc(a.where || "—")}</span></div>
    <p class="flash-title">${esc(a.title)}</p>${a.detail ? `<p class="small">${esc(a.detail)}</p>` : ""}
    <div class="filters"><button type="button" class="btn sm" data-ov-ack="${esc(alertKey(a))}" data-ov-mode="same" title="30 天内不再显示；变得更严重时重新出现">知道了</button><button type="button" class="btn sm" data-ov-ack="${esc(alertKey(a))}" data-ov-mode="until">忽略 7 天</button></div></div>`).join("")}</div>`;
}
const WIN_KIND = [["room", "个协作室达成"], ["agent", "件派出去的活做完"], ["job", "个长任务跑完"]];
function winsPart() {   // 每日成就卡（虹）：今天做成了的事；「收下」后收起，到有新的成就才再出来（记在这个浏览器里）
  const w = S.wins;
  if (!w?.ok || !w.count) return "";
  const key = `${w.day}:${w.count}`;
  if (S.winsSeen === key) return "";
  const kinds = WIN_KIND.filter(([k]) => w.by?.[k]).map(([k, t]) => `${w.by[k]} ${t}`).join(" · ");
  const items = (w.items || []).slice(0, 5).map((x) => `<li><a class="link" href="${esc(x.link)}">${esc(x.title)}</a> <span class="small">${esc(ago(x.at))}</span></li>`).join("");
  return `<div class="flash-stack"><div class="flash holo flash-card${flashDeal("wins:" + key)}" data-ov-wins="${esc(key)}">
    <div class="flash-head"><span class="flash-badge">今天的成就</span><span class="small">${esc(w.day)}</span></div>
    <p class="flash-title">今天做成了 ${w.count} 件事</p><p class="small">${esc(kinds)}</p><ul class="flash-opts small">${items}</ul>
    <div class="filters"><button type="button" class="btn sm primary" data-ov-wins-ok>收下</button></div></div></div>`;
}
async function loadWins() {
  try { S.wins = await get("/api/wins"); } catch (e) { /* 取不到就不出成就卡 */ }
}
async function winsOk(el) {
  const box = el.closest("[data-ov-wins]"), key = box?.dataset.ovWins || "";
  globalThis.BridgeFlash?.burst(box, el);
  await (globalThis.BridgeFlash?.flip(box, `<span class="flash-badge">收下了</span><b>明天见</b><span class="small">有新的成就会再出来</span>`) || Promise.resolve());
  S.winsSeen = key;
  try { localStorage.setItem("wins-seen", key); } catch (e) { /* 存不了：这次会话里照样收起 */ }
  C.rerender();
}

function cardsPart(open = CARDS()?.open || []) {
  return open.map((c, i) => `<div class="ask flash${flashDeal("ov:" + c.id, i)}" data-ov-card="${esc(c.id)}"><div><span class="flash-badge">待你决定</span><div class="small">${esc(c.source || "审批")}</div></div><div><p><b>${esc(c.title)}</b></p>
    <p class="small">${esc(c.reason || "")}</p>${flashOpts(c)}${recLine(c)}${c.options.some((o) => o.key === "continue") ? `<input type="text" class="card-text" aria-label="补充说明（可空）" placeholder="补一句话（可空）" maxlength="2000">` : ""}
    <div class="filters">${cardOptions(c, (o) => `data-ov-choice="${esc(o.key)}"`)}
    ${c.link && c.link !== "#overview" ? `<a class="link" href="${esc(c.link)}">去看看</a>` : ""}<span class="muted small">${ago(c.created)}</span></div></div></div>`).join("");
}
// 「今天」页的待你决定（总计划 M2）：按 group_key 归并（同一个仓库的房间分支 / 同一间房），组头上能批量的选项点两下一次处理完；每组先露 3 条
function decideGrouped() {
  const groups = new Map();
  for (const c of CARDS()?.open || []) {
    const k = c.group_key || c.kind;
    if (!groups.has(k)) groups.set(k, { key: k, label: c.group_label || c.source || c.kind, cards: [] });
    groups.get(k).cards.push(c);
  }
  return [...groups.values()].map((g) => {
    const batch = g.cards.length > 1 ? (g.cards[0].batch || []).filter((ch) => g.cards.every((c) => (c.batch || []).includes(ch))) : [];
    const label = (ch) => g.cards[0].options.find((o) => o.key === ch)?.label || ch;
    const btns = batch.map((ch) => { const armed = S.batchArm === `${g.key}|${ch}`;
      return `<button type="button" class="btn ${armed ? "primary" : "quiet"}" data-ov-batch="${esc(g.key)}" data-ov-batch-choice="${esc(ch)}">${armed ? `确认：${g.cards.length} 张都「${esc(label(ch))}」` : `全部${esc(label(ch))}（${g.cards.length}）`}</button>`; }).join("");
    const shown = S.groupOpen?.[g.key] ? g.cards : g.cards.slice(0, 3);
    return `<div class="cg"><div class="cg-head"><b>${esc(g.label)}</b><span class="muted small">${g.cards.length} 条</span>${btns ? `<div class="cg-act">${btns}</div>` : ""}</div>${cardsPart(shown)}`
      + (g.cards.length > shown.length ? `<button type="button" class="link small" data-ov-more="${esc(g.key)}">还有 ${g.cards.length - shown.length} 条，展开</button>` : "") + `</div>`;
  }).join("");
}
async function recAll() {   // 全部按推荐：点两下，第一下按钮上列出要做什么（各选项几张）
  if (!S.recArm) { S.recArm = true; C.rerender(); setTimeout(() => { if (S.recArm) { S.recArm = false; C.rerender(); } }, 6000); return; }
  S.recArm = false;
  try {
    const j = await post("/api/cards/decide_rec", { items: recPlan(CARDS()?.open).items });
    setCards(j);
    toast(`按推荐处理了 ${j.done.length} 张${j.failed.length ? `，${j.failed.length} 张没成：${j.failed[0].error}` : ""}`);
  } catch (e) { toast("没处理成：" + e.message); }
  C.rerender();
}
async function batchDecide(key, choice) {   // 点两下：第一下变「确认」，6 秒内再点才发
  const arm = `${key}|${choice}`;
  if (S.batchArm !== arm) { S.batchArm = arm; C.rerender(); setTimeout(() => { if (S.batchArm === arm) { S.batchArm = ""; C.rerender(); } }, 6000); return; }
  S.batchArm = "";
  const ids = (CARDS()?.open || []).filter((c) => (c.group_key || c.kind) === key && (c.batch || []).includes(choice)).map((c) => c.id);
  try {
    const j = await post("/api/cards/decide_many", { ids, choice });
    setCards(j);
    toast(`处理了 ${j.done.length} 张${j.failed.length ? `，${j.failed.length} 张没成：${j.failed[0].error}` : ""}`);
  } catch (e) { toast("没处理成：" + e.message); }
  C.rerender();
}
function deckLine(d, crit, warn) {   // 「今天」页有事等你时，甲板缩成一行：在线几台、告警，四台各一个点 + 内存 + 未提交
  const ms = d.machines || [], on = ms.filter((m) => m.reachable !== false).length;
  const hosts = HOSTS.map((h) => {
    const m = ms.find((x) => x.name === h) || {}, e = d.env?.[h] || {}, dirty = (d.projects_live?.[h]?.repos || []).filter((r) => r.dirty).length;
    return `<span class="dl-h"><i class="hdot" data-h="${esc(h)}"></i><b>${esc(h)}</b> ${m.reachable === false ? pill("crit", "连不上") : `<span class="muted">内存 ${e.mem ? Math.round(e.mem.pct) + "%" : "—"} · ${dirty} 个未提交</span>`}</span>`;
  }).join("");
  return `<section class="deck-line" aria-label="四台机器概况"><span><b>在线 ${on} / ${HOSTS.length} 台</b>${crit ? ` · <span class="crit">严重告警 ${crit} 条</span>` : ""}${warn ? ` · 注意 ${warn} 条` : ""}</span>${hosts}<button type="button" class="btn quiet" data-ov-deck-open>展开甲板</button></section>`;
}

// 手机扫码登录（用户 11-04）：电脑上发一个 5 分钟内有效、用一次就作废的码，手机扫了拿 30 天的登录 cookie（POST /api/pair、GET /pair）
function pairPart() {
  const p = S.pair;
  if (!p) return `<div class="filters"><button type="button" class="btn" id="ov-pair-new">在手机上看（扫码登录）</button></div>`;
  if (p.error) return `<div class="small warn">${esc(p.error)}</div><div class="filters"><button type="button" class="btn" id="ov-pair-new">再试一次</button></div>`;
  const u = p.urls[p.sel || 0];
  let svg = "";
  try { const q = globalThis.qrcode(0, "M"); q.addData(u.url); q.make(); svg = q.createSvgTag({ cellSize: 5, margin: 2, scalable: true }); } catch (e) { svg = `<div class="small warn">画不出二维码：${esc(e.message)}</div>`; }
  return `<div class="pair"><div class="pair-qr" role="img" aria-label="扫码登录舰桥的二维码">${svg}</div><div class="small">
    <div class="filters">${p.urls.map((x, i) => `<button type="button" class="btn ${i === (p.sel || 0) ? "primary" : ""}" data-ov-pair="${i}">${esc(x.label)}</button>`).join("")}</div>
    <p>在家扫「局域网」，在外面扫「Tailscale」。${Math.max(0, Math.round((p.until - Date.now()) / 60000))} 分钟内有效，扫过一次就作废。</p>
    <p class="muted">${p.phone_decide ? "手机上能批审批卡、停房间。" : "手机上现在只能看，不能批。"}</p>
    <button type="button" class="link" id="ov-pair-close">收起</button></div></div>`;
}
async function pairNew() {
  try { const j = await post("/api/pair", {}); S.pair = j.urls?.length ? { ...j, until: Date.now() + j.expires * 1000, sel: 0 } : { error: "找不到中枢的地址（agent-kit net/hosts.conf）" }; }
  catch (e) { S.pair = { error: "没发成：" + e.message }; }
  C.rerender();
  setTimeout(() => { if (S.pair?.until && Date.now() >= S.pair.until) { S.pair = null; C.rerender(); } }, 300000);
}

async function cardDecide(el, choice) {   // 选了：迸一点金粉、翻到背面写「你选了…」，同时发出去（11-13）
  const box = el.closest("[data-ov-card]"), text = box.querySelector(".card-text")?.value || "", id = box.dataset.ovCard;
  const label = (CARDS()?.open || []).find((c) => c.id === id)?.options.find((o) => o.key === choice)?.label || choice;
  const F = globalThis.BridgeFlash, req = post("/api/cards/decide", { id, choice, text });
  F?.burst(box, el);
  if (F) await F.flip(box, F.chosen(label));
  try { setCards(await req); toast("已处理"); } catch (e) { toast("没处理成：" + e.message); }
  C.rerender();
}

// ---------- 取数、定时刷新、事件 ----------
async function loadAgentd() {   // 各台本机代理多久前推过（甲板连线的新鲜度、四台机器卡片）
  try { const j = await get("/api/agentd"); if (j?.ok) S.agentd = j; } catch (e) { /* 取不到就用上一次的 */ }
}
async function load(c, force) {
  C = c;
  if (S.winsSeen === undefined) { try { S.winsSeen = localStorage.getItem("wins-seen") || ""; } catch (e) { S.winsSeen = ""; } }   // 每日成就卡收下到哪一张（只记在这个浏览器）
  await Promise.all([loadAgentd(), on("activity") ? loadWins() : null,
    on("files") && (!S.summary || force) ? get("/api/space/summary").then((j) => { S.summary = j; }).catch(() => {}) : null,
    on("projects") && (!S.decisions || force) ? get("/api/decisions").then((j) => { if (j?.ok) S.decisions = j.decisions; }).catch(() => {}) : null]);
  arm();
  C.rerender();
}
function arm() { clearTimeout(S.timer); if (C.active()) S.timer = setTimeout(tick, 60_000); }   // 只有停在这页才一分钟一刷（审批卡由 app.js 取）
async function tick() {
  if (!C.active()) return;
  if (!document.hidden) await Promise.all([loadAgentd(), on("activity") ? loadWins() : null]);
  C.rerender(); arm();
}

function onClick(e) {
  const t = (sel) => e.target.closest?.(sel);
  let b;
  if ((b = t("[data-ov-jump]"))) {   // 状态块：换到那个标签（待你决定是上面的卡）并滚过去
    const id = b.dataset.ovJump; if (id !== "decide") S.tab = id; C.rerender();
    return setTimeout(() => document.getElementById(id === "decide" ? "ov-sec-decide" : "ov-tabs")?.scrollIntoView?.({ behavior: "smooth", block: "start" }), 50);
  }
  if ((b = t("[data-ov-tab]"))) { S.tab = b.dataset.ovTab; return C.rerender(); }
  if (t("[data-ov-rec-all]")) return recAll();
  if (t("[data-ov-ack-all]")) {
    if (!S.ackAllArm) { S.ackAllArm = true; C.rerender(); setTimeout(() => { if (S.ackAllArm) { S.ackAllArm = false; C.rerender(); } }, 6000); return; }
    S.ackAllArm = false;
    return ackAlerts([...S.alertIndex.values()].filter((a) => !alertHidden(a)), "same");
  }
  if ((b = t("[data-ov-akind]"))) { const k = b.dataset.ovAkind; S.openKinds.has(k) ? S.openKinds.delete(k) : S.openKinds.add(k); return C.rerender(); }
  if ((b = t("[data-ov-ack]"))) { const a = S.alertIndex.get(b.dataset.ovAck); return a ? ackAlerts([a], b.dataset.ovMode) : undefined; }
  if ((b = t("[data-ov-ack-kind]"))) return ackAlerts([...S.alertIndex.values()].filter((a) => alertKind(a) === b.dataset.ovAckKind && !alertHidden(a)), "same");
  if ((b = t("[data-ov-unack]"))) { const a = S.alertIndex.get(b.dataset.ovUnack); return a ? ackAlerts([a], "same", true) : undefined; }
  if (t("[data-ov-acked]")) { S.showAcked = !S.showAcked; return C.rerender(); }
  if ((b = t("[data-ov-choice]"))) return cardDecide(b, b.dataset.ovChoice);
  if ((b = t("[data-ov-wins-ok]"))) return winsOk(b);
  if ((b = t("[data-ov-batch]"))) return batchDecide(b.dataset.ovBatch, b.dataset.ovBatchChoice);
  if ((b = t("[data-ov-more]"))) { S.groupOpen = { ...(S.groupOpen || {}), [b.dataset.ovMore]: true }; return C.rerender(); }
  if (t("[data-ov-deck-open]")) { S.deckOpen = true; return C.rerender(); }
  if (t("[data-ov-deck-fold]")) { S.deckOpen = false; return C.rerender(); }
  if (t("#ov-pair-new")) return pairNew();
  if (t("#ov-pair-close")) { S.pair = null; return C.rerender(); }
  if ((b = t("[data-ov-pair]"))) { S.pair.sel = +b.dataset.ovPair; return C.rerender(); }
}
function mount(root, c) {
  C = c;
  document.addEventListener?.("bridge:decisions", (e) => { if (e.detail?.decisions) S.decisions = e.detail.decisions; });   // 项目页改了状态、app.js 每分钟取一次
  root.addEventListener("click", onClick);
  root.addEventListener("submit", (e) => { if (e.target.id !== "ov-ask-form") return; e.preventDefault(); return askGo(); });
  root.addEventListener("input", (e) => { if (e.target.id === "ov-ask-q") S.ask.q = e.target.value; });   // 页面定时重画时别把正在打的字冲掉
  root.addEventListener("change", (e) => {
    const x = e.target;
    if (x.id === "ov-ask-local") { S.ask.local = x.checked; S.ask.q = $("#ov-ask-q")?.value || ""; C.rerender(); }
  });
}

export { alertKey, alertKind };
export default { id: "overview", load, render: (c, d) => { C = c; D = d || {}; return raw(view(D)); }, mount,
  head: () => [`<button type="button" class="link" data-go="activity">最近动态 ↗</button>`] };   // 在线 / 严重 / 注意甲板上就有，页眉不再重复
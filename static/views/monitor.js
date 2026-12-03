// 「监控」页（总计划 M8 从老 app.js 的 viewMonitor / memPart / ondemandPart / loadMonitor 搬过来）：内存（现查四台、可以结束进程）、按需服务、Tailscale（连接矩阵、设备、延迟曲线、变化）。
// 数据：GET /api/tailscale?hours=、/api/live/memory、/api/live/ondemand；POST /api/jobs/memstop。内存的告警线（mem_warn_pct）来自 /api/status 的 settings（外壳给 render 的第二个参数）。
// 页眉那行数字（设备在线、直连、中转、不通）由 head() 给。停在这页时每分钟重取一次 Tailscale（各台每 5 分钟报一次）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { pill, empty, headNum, tabsHtml } from "../core/ui.js";
import { HOSTS, th } from "../core/fmt.js";
import { spark, when, installSparkTip } from "../core/spark.js";

const KIND = { lan: ["ok", "局域网直连"], wan: ["ok", "公网直连"], derp: ["warn", "中转"], fail: ["crit", "不通"] };
const SHORT = { lan: "局域网", wan: "公网", derp: "中转", fail: "不通" };
const S = { hours: 24, res: null, busy: false, mem: null, memBusy: false, arm: null, msg: {}, od: null, timer: 0, tab: "mem", memAll: new Set() };
const ico = (id) => raw(`<svg class="ic" aria-hidden="true"><use href="#i-${id}"/></svg>`);
const pane = (note, body) => html`${note ? html`<p class="muted small">${note}</p>` : ""}${body}`;   // 标签页里的一块：一句灰字 + 内容（v10.1）
const tbl = (head, rows, cls = "t") => html`<div class="tbl-wrap"><table class="${cls}"><thead><tr>${raw(head)}</tr></thead><tbody>${rows}</tbody></table></div>`;
export const ms = (v) => (v >= 1000 ? (v / 1000).toFixed(2) + " 秒" : (v < 10 ? +v.toFixed(1) : Math.round(v)) + " ms");
const isFresh = (n, now) => !!(n?.ts && n.at && now - n.at < 900);   // 15 分钟内推过才算现在的

export function paths(r) {   // 每对机器最近一次 ping 的结果
  const out = [];
  for (const a of HOSTS) for (const b of HOSTS) if (a !== b) {
    const n = r.nodes?.[a], p = n?.ts?.pings?.[b];
    out.push({ a, b, p, fresh: isFresh(n, r.now) && !!p });
  }
  return out;
}
export function devices(r) {   // 四台用各自报的；手机等其他设备用中枢看到的
  const hub = r.nodes?.[r.machine]?.ts;
  const seen = Object.fromEntries((hub?.peers || []).map((p) => [p.name, p]));
  const rows = HOSTS.map((h) => {
    const n = r.nodes?.[h] || {}, t = n.ts || {}, me = t.self || {}, fresh = isFresh(n, r.now);
    const online = fresh ? t.state === "Running" : h === r.machine ? false : (seen[h] ? !!seen[h].online : null);
    return { name: h, machine: true, os: me.os || seen[h]?.os, version: t.version, ip: me.ip || n.ts_ip || seen[h]?.ip, dns: me.dns || seen[h]?.dns, online,
      state: t.state, error: t.error, installed: t.installed, lastSeen: seen[h]?.last_seen, keyExpiry: me.key_expiry || seen[h]?.key_expiry,
      health: t.health || [], nc: t.netcheck, at: n.at, fresh };
  });
  for (const p of hub?.peers || []) if (!HOSTS.includes(p.name)) rows.push({ name: p.name, machine: false, os: p.os, ip: p.ip, dns: p.dns, online: !!p.online,
    lastSeen: p.last_seen, keyExpiry: p.key_expiry, health: [] });
  return rows;
}

async function loadMemory(c) {   // 现查四台（kit-mem top，经 ssh），几秒；按需服务一起查
  if (S.memBusy) return;
  S.memBusy = true; c.rerender();
  const od = get("/api/live/ondemand").catch((e) => ({ ok: false, error: "读取失败：" + e.message }));
  try { S.mem = await get("/api/live/memory"); } catch (e) { S.mem = { ok: false, error: "读取失败：" + e.message }; }
  S.od = await od;
  S.memBusy = false; c.rerender();
}
async function load(c) {
  if (S.busy) return;
  if (!S.mem) loadMemory(c);   // 内存只在第一次打开和点「刷新」时查（要 ssh 到四台）
  S.busy = true;
  try { S.res = await get("/api/tailscale?hours=" + S.hours); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
  clearTimeout(S.timer);
  if (c.active()) S.timer = setTimeout(function again() { if (!c.active()) return; if (document.hidden) S.timer = setTimeout(again, 60_000); else load(c); }, 60_000);
}
async function memStop(c, host, pid, start, force) {
  const k = `${host}:${pid}`;
  S.arm = null; S.msg[k] = { busy: true }; c.rerender();
  try {
    const r = await post("/api/jobs/memstop", { host, pid, start, force });
    S.msg[k] = r.gone ? { ok: true, text: `已结束${r.forced ? "（强制）" : ""}` } : { still: true, text: r.note || "还在运行" };
    window.toast?.(r.gone ? `${host} 上的 ${r.name || pid} 已结束` : `${host} 上的 ${r.name || pid} 还没退出`);
    if (r.gone) setTimeout(() => loadMemory(c), 1500);
  } catch (e) { S.msg[k] = { error: true, text: e.message }; }
  c.rerender();
}

function memPart(d) {   // 内存过载时帮忙处理：每台的内存 / 交换区 / 系统盘，和占得最多的进程（可以结束，要点两次）
  const r = S.mem, warnPct = th(d).mem_warn_pct;
  const note = { note: "占内存多的进程，能直接结束。", more: html`<p>结束要点两下：先正常结束，8 秒还不退再给「强制结束」，没保存的会丢。</p>
    <p>系统和关键服务受保护，结束不了。</p><p>只有在四台机器上打开的舰桥能结束进程。</p>` };
  const head = html`<div class="filters"><button type="button" class="btn" data-mo-mem="1"${S.memBusy ? " disabled" : ""}>${S.memBusy ? "正在查…" : r ? "刷新" : "查看四台的内存"}</button>
    ${r?.now ? html`<span class="muted small">${ago(r.now)}查的</span>` : ""}</div>`;
  if (!r) return pane(note.note, head);
  if (r.ok === false) return pane(note.note, html`${head}${empty(r.error)}`);
  const G = 2 ** 30, gb = (b) => `${(b / G).toFixed(1)} GiB`;
  const cards = (r.hosts || []).map((h) => {
    const x = r.mem?.[h] || {};
    if (!x.ok) return html`<article class="card"><h3><span class="host-chip">${h}</span> ${pill("idle", "查不到")}</h3><div class="muted small">${x.error || ""}</div></article>`;
    const pct = x.total ? x.used / x.total * 100 : 0, spct = x.swap_total ? x.swap_used / x.swap_total * 100 : 0;
    const lvl = pct >= warnPct ? "crit" : pct >= warnPct - 10 ? "warn" : "ok";
    const tips = [];
    if (pct >= warnPct - 10) tips.push("内存紧：结束一个很久没用的大进程");
    if (x.swap_total && spct >= 80) tips.push(`交换区用了 ${Math.round(spct)}%：再紧就会卡`);
    if (x.disk_free < 10 * G) tips.push(`系统盘只剩 ${gb(x.disk_free)}：先腾点地方（看「空间」页）`);
    const all = S.memAll.has(h), procs = x.procs || [], rows = (all ? procs : procs.slice(0, 5)).map((p) => {
      const k = `${h}:${p.pid}`, msg = S.msg[k], armed = S.arm === k;
      const why = p.protected ? "受保护" : !p.mine ? "别的用户" : "";
      const btn = why ? html`<span class="muted small">${why}</span>` : msg?.ok ? pill("ok", msg.text) : msg?.busy ? html`<span class="muted small">正在结束…</span>`
        : msg?.still ? html`<button type="button" class="btn ${armed ? "primary" : ""}" data-mo-stop="${k}" data-mo-force="1" data-mo-start="${p.start}">${armed ? "确认强制结束" : "强制结束"}</button>`
        : html`<button type="button" class="btn ${armed ? "primary" : ""}" data-mo-stop="${k}" data-mo-start="${p.start}">${armed ? "确认结束" : "结束"}</button>`;
      return html`<tr><td><b>${p.name}</b> <span class="muted small mono">${p.pid}</span><div class="memargs muted small mono" title="${p.args}">${p.args}</div>
        ${msg && !msg.ok && !msg.busy ? html`<div class="small ${msg.error ? "crit" : "warn"}">${msg.text}</div>` : ""}</td>
        <td class="r num">${gb(p.mem)}</td><td class="r small muted nowrap">${p.start ? ago(p.start).replace(/前$/, "") : "—"}</td><td class="nowrap">${btn}</td></tr>`;
    });
    return html`<article class="card"${lvl !== "ok" ? html` data-node="run" data-pulse="${Math.round((x.at || 0) * 1000)}"` : ""}>
      <h3><span class="host-chip">${h}</span> ${pill(lvl, `内存 ${Math.round(pct)}%`)}</h3>
      <div class="meter ${lvl === "ok" ? "" : lvl}"><i style="width:${Math.min(100, pct).toFixed(1)}%"></i></div>
      <div class="small muted">已用 ${gb(x.used)} / ${gb(x.total)} · 交换区 ${gb(x.swap_used)} / ${gb(x.swap_total)} · 系统盘剩 ${gb(x.disk_free)}</div>
      ${tips.map((t) => html`<div class="small">${pill(lvl === "crit" || t.startsWith("系统盘") ? "warn" : "idle", "推荐")} ${t}</div>`)}
      ${tbl(`<th>进程</th><th class="r">占用</th><th class="r">运行了</th><th></th>`, rows)}
      ${procs.length > 5 ? html`<button type="button" class="link small" data-mo-all="${h}">${all ? "只看前 5 个" : `还有 ${procs.length - 5} 个`}</button>` : ""}</article>`;
  });
  return pane(note.note, html`${head}<div class="grid2">${cards}</div>`);
}

function ondemandPart() {   // 按需启停的服务（kit-ondemand，agent-kit 决策 47）：停着是设计如此，调用会自动拉起
  const r = S.od;
  const note = { note: "本地大模型：用的时候才开，闲着自动停。", more: raw(`<p>四台上的人和 agent 都能用：直接调 ubuntu（Karpo 4B）<span class="mono">http://127.0.0.1:8009</span>（局域网直连，不经代理；停着会自动拉起，mac 本机 Kev 4B 已停）。</p>
    <p>停了以后第一次调用要等冷启动（表里「冷启动」一列），客户端超时设长一点，或者失败了重试一次。</p><p>闲着自动停是设计如此，不是故障，不用另起一份。</p>`) };
  if (!r) return pane(note.note, empty("和内存一起查（点「内存」里的「刷新」）。"));
  if (r.ok === false) return pane(note.note, empty(r.error));
  const rows = (r.hosts || []).flatMap((h) => {
    const x = r.ondemand?.[h] || {};
    if (x.ok === false) return [html`<tr><td><span class="host-chip">${h}</span></td><td colspan="6" class="muted small">查不到：${x.error || ""}</td></tr>`];
    return (x.services || []).map((v) => {
      const st = v.alive === false ? pill("crit", "代理没在跑") : v.state === "running" ? pill("ok", "在跑") : v.state === "starting" ? pill("run", "正在拉起") : pill("idle", "停着（调用会拉起）");
      const on = v.state === "running" || v.state === "starting";
      return html`<tr${on ? html` data-node="run" data-pulse="${Math.round((v.last_activity || 0) * 1000)}"` : ""}>
        <td><span class="host-chip">${h}</span></td><td><b>${v.name}</b></td><td>${st}</td><td class="mono small">${v.listen || ""}</td>
        <td class="small">${v.last_activity ? ago(v.last_activity) : "—"}</td><td class="small">闲 ${Math.round((v.idle || 0) / 60)} 分钟停</td>
        <td class="r small">${v.cold_start_secs ? `${v.cold_start_secs} 秒` : "还没测"}</td></tr>`;
    });
  });
  return pane(note.note, rows.length ? tbl(`<th>机器</th><th>服务</th><th>现在</th><th>地址</th><th>上次调用</th><th>闲置</th><th class="r">冷启动</th>`, rows)
    : empty("四台都没有按需服务。"));
}

function tailscale(r) {
  const now = r.now, devs = devices(r), all = paths(r), live = all.filter((x) => x.fresh);
  const kindOf = (p) => (p.ok ? p.kind : "fail");
  const cnt = (...ks) => live.filter((x) => ks.includes(kindOf(x.p))).length;
  const tn = Object.values(r.nodes || {}).map((n) => n.ts).find((t) => t?.tailnet);
  const issues = [];
  for (const d of devs.filter((x) => x.machine)) {
    if (d.installed === false) issues.push(["idle", `${d.name} 没装 Tailscale`]);
    else if (d.error) issues.push(["warn", `${d.name} 的 Tailscale 出错：${d.error}`]);
    else if (d.fresh && d.state !== "Running") issues.push(["warn", `${d.name} 的 Tailscale 没在运行（${d.state}）：在那台点托盘里的 Tailscale 登录`]);
    else if (!d.fresh) issues.push(["idle", `${d.name} 的本机服务${d.at ? " " + ago(d.at) + "推过" : "还没推过"}，这台的 Tailscale 状态不是最新的`]);
    if (d.keyExpiry && d.keyExpiry - now < 30 * 86400) issues.push([d.keyExpiry - now < 14 * 86400 ? "warn" : "idle", `${d.name} 的钥匙 ${Math.max(0, Math.round((d.keyExpiry - now) / 86400))} 天后过期：到期前重新登录`]);
    for (const w of d.health) issues.push(["idle", `${d.name}：${w}`]);
  }
  for (const x of live) {
    if (!x.p.ok && devs.find((d) => d.name === x.b)?.online) issues.push(["warn", `${x.a} → ${x.b} 不通：${x.p.error || ""}`]);
    else if (x.p.ok && x.p.kind === "derp") issues.push(["idle", `${x.a} → ${x.b} 走中转 ${x.p.via}（${ms(x.p.ms)}）：多半是代理软件或防火墙挡了 UDP`]);
  }
  const stat = (v, label, cls = "") => html`<div class="stat"><b class="${cls}">${v}</b><span>${label}</span></div>`;
  const on = devs.filter((d) => d.online).length, relay = cnt("derp"), fail = cnt("fail");
  const summary = html`<div class="stats">${stat(html`${on}<small class="muted">/${devs.length}</small>`, "台设备在线")}${stat(cnt("lan", "wan"), "条直连")}${stat(relay, "条走中转", relay ? "warn" : "")}${stat(fail, "条不通", fail ? "crit" : "")}</div>
    <p class="muted small tsnote">tailnet <span class="mono">${tn?.tailnet || "?"}</span> · 四台之间 ${HOSTS.length * (HOSTS.length - 1)} 条路</p>
    ${issues.length ? html`<ul class="tsissues">${issues.map(([c, t]) => html`<li>${pill(c, { warn: "注意", crit: "严重" }[c] || "提示")} ${t}</li>`)}</ul>`
      : html`<p class="small tsok">${pill("ok", "都正常")} 四台都在运行，两两之间都直连。</p>`}`;
  const cell = (x) => {
    if (!x.p) return html`<td><span class="muted small">${isFresh(r.nodes?.[x.a], now) ? "没 ping" : "没有数据"}</span></td>`;
    const k = kindOf(x.p), [c, t] = KIND[k] || ["idle", k];
    return html`<td${x.fresh && x.p.ok ? raw(` data-node=""`) : ""} title="${x.p.ok ? "经 " + (x.p.via || "?") : x.p.error || ""}">${pill(x.fresh ? c : "idle", k === "derp" ? "中转 " + String(x.p.via || "").replace(/^DERP\(|\)$/g, "") : t)}
      <div class="lat">${x.p.ok ? ms(x.p.ms) : "—"}${x.fresh ? "" : " · " + ago(r.nodes[x.a].ts.at)}</div></td>`;
  };
  const mx = html`<div class="tbl-wrap"><table class="t mx"><thead><tr><th>从 ＼ 到</th>${HOSTS.map((h) => html`<th><span class="host-chip">${h}</span></th>`)}</tr></thead><tbody>
    ${HOSTS.map((a) => html`<tr><th scope="row"><span class="host-chip">${a}</span><div class="muted small">${r.nodes?.[a]?.ts?.at ? ago(r.nodes[a].ts.at) : "还没报告"}</div></th>
      ${HOSTS.map((b) => (a === b ? html`<td class="self">—</td>` : cell(all.find((x) => x.a === a && x.b === b))))}</tr>`)}</tbody></table></div>`;
  const keyTxt = (d) => {
    if (!d.keyExpiry) return html`<span class="muted">不过期</span>`;
    const days = Math.round((d.keyExpiry - now) / 86400);
    return pill(days < 14 ? "warn" : days < 30 ? "idle" : "ok", `${days} 天后`);
  };
  const ncTxt = (nc) => (!nc ? html`<span class="muted">—</span>` : nc.error ? html`<span class="muted small">${nc.error}</span>`
    : html`${pill(nc.udp ? "ok" : "crit", nc.udp ? "UDP 通" : "UDP 不通")} ${pill(nc.hard_nat ? "warn" : "ok", nc.hard_nat ? "难打洞" : "好打洞")}
      <div class="muted small">最近的中转站 ${nc.nearest || "?"}${nc.derp?.[0] ? " " + ms(nc.derp[0].ms) : ""} · ${ago(nc.at)}测</div>`);
  const stTxt = (d) => (d.machine && d.fresh && d.state && d.state !== "Running" ? pill("warn", d.state)
    : d.online === true ? pill("ok", "在线")
    : d.online === false ? html`${pill(d.machine ? "crit" : "idle", "离线")}${d.lastSeen ? html`<div class="muted small">最后在线 ${ago(d.lastSeen)}</div>` : ""}`
    : html`<span class="muted">不知道</span>`);
  const devRows = devs.map((d) => html`<tr${d.online && d.machine ? html` data-node="run" data-pulse="${Math.round((d.at || 0) * 1000)}"` : ""}>
    <td>${d.machine ? html`<span class="host-chip">${d.name}</span>` : html`<b>${d.name}</b>`}</td>
    <td>${d.os || "—"}${d.version ? html`<div class="muted small mono">${d.version}</div>` : ""}</td>
    <td><span class="mono">${d.ip || "—"}</span>${d.dns ? html`<div class="muted small mono">${d.dns}</div>` : ""}</td>
    <td>${stTxt(d)}</td><td>${keyTxt(d)}</td><td>${d.machine ? ncTxt(d.nc) : html`<span class="muted">—</span>`}</td></tr>`);
  const t1 = now, t0 = now - r.hours * 3600;
  const nice = (v) => [5, 10, 50, 100, 500, 1000, 2000, 5000].find((x) => v <= x) || Math.ceil(v / 1000) * 1000;
  const trend = all.map((x) => {
    const s = r.series?.[`${x.a}>${x.b}`] || [];
    const pts = s.filter((v) => v[1] != null).map((v) => [v[0], v[1]]);
    const last = s[s.length - 1];
    const avail = s.length ? Math.round(pts.length / s.length * 1000) / 10 : null;
    return html`<div class="tsrow"><span class="pair mono" title="${x.a} → ${x.b}"><i class="hdot" data-h="${x.a}"></i> ${x.a} → <i class="hdot" data-h="${x.b}"></i> ${x.b}</span>
      ${pts.length ? spark(pts, t0, t1, nice(Math.max(...pts.map((p) => p[1]))), "ms", `${x.a} → ${x.b}`) : html`<span class="muted small">没有数据</span>`}
      <span class="num">${!last ? "—" : last[1] != null ? ms(last[1]) : "不通"}${last ? html` <small class="${(KIND[last[2]] || ["idle"])[0]}">${SHORT[last[2]] || ""}</small>` : ""}</span>
      <span class="num avail ${avail != null && avail < 99 ? "warn" : ""}" title="${s.length - pts.length} 次没 ping 通，共 ${s.length} 次">${avail == null ? "" : `通 ${avail}%`}</span></div>`;
  });
  const hoursSeg = html`<div class="filters"><div class="seg">${[[6, "6 小时"], [24, "24 小时"], [168, "7 天"]].map(([h, l]) =>
    html`<button type="button" data-mo-hours="${h}" aria-pressed="${String(r.hours === h)}">${l}</button>`)}</div><span class="muted small">右边是最近一次延迟和通的比例</span></div>`;
  const kindPill = (k, region) => { const [c, t] = KIND[k] || ["idle", String(k)]; return pill(c, k === "derp" && region ? "中转 " + region : t); };
  const chip = (h) => (HOSTS.includes(h) ? html`<span class="host-chip">${h}</span>` : html`<b>${h}</b>`);
  const evRows = (r.events || []).slice(0, 80).map((e) => html`<tr><td class="mono small nowrap">${when(e.t)}</td><td>${e.what === "path" ? html`${chip(e.host)} → ${chip(e.peer)}：${kindPill(e.from)} → ${kindPill(e.to, e.region)}`
    : e.what === "state" ? html`${chip(e.host)} 的 Tailscale：${e.from} → ${e.to}` : html`${chip(e.host)} ${e.to ? pill("ok", "上线") : pill("idle", "下线")}`}</td></tr>`);
  return [   // 标签页的几块（v10.1）：[id, 标签, 数字, 标红, 内容]
    ["ts", "Tailscale", issues.length || "", fail > 0, String(pane(NOTE.note, summary))],
    ["mx", "连接", "", false, String(pane("每台到另外三台走哪条路、多快。", mx))],
    ["dev", "设备", devs.length, false, String(pane("设备、版本和钥匙到期时间。", tbl(`<th>设备</th><th>系统 · 版本</th><th>Tailscale 地址</th><th>状态</th><th>钥匙到期</th><th>网络（netcheck）</th>`, devRows)))],
    ["lat", "延迟", "", false, String(html`${hoursSeg}<div class="sparks">${trend}</div>`)],
    ["ev", "变化", evRows.length || "", false, String(pane(`最近 ${r.hours >= 168 ? "7 天" : r.hours + " 小时"}里路线、状态、上下线的变化。`,
      evRows.length ? tbl(`<th>时间</th><th>变化</th>`, evRows) : empty("这段时间没有变化。")))],
  ];
}
const NOTE = { note: "四台和手机经 Tailscale 连不连得上。", more: raw("<p>各台每 5 分钟看一次 Tailscale、ping 另外三台；每 30 分钟测一次网络。</p><p>局域网出问题、笔记本带出门时，就靠这条路连回来。</p>") };

function render(c, d) {   // v10.1：四台内存的统计卡 → 标签页
  d = d || {};
  const r = S.res, warnPct = th(d).mem_warn_pct;
  const ts = !r ? [["ts", "Tailscale", "", false, String(empty(S.busy ? "正在读取…" : "还没有读取。"))]] : r.ok === false ? [["ts", "Tailscale", "", false, String(empty(r.error))]] : tailscale(r);
  const pcts = HOSTS.map((h) => { const x = S.mem?.mem?.[h]; return [h, x?.ok && x.total ? Math.round(x.used / x.total * 100) : null]; });
  const tiles = pcts.map(([h, v]) => html`<button type="button" class="ov-tile ${v == null ? "gray" : v >= warnPct ? "red" : v >= warnPct - 10 ? "orange" : "green"}" data-mo-tab="mem">
    <span class="ov-tile-ic">${ico("server")}</span><b>${v == null ? "—" : html`${v}<small>%</small>`}</b><span>${h} 内存</span></button>`);
  const tight = pcts.filter(([, v]) => v != null && v >= warnPct - 10).length, od = S.od?.ondemand || {};
  const running = Object.values(od).flatMap((x) => x.services || []).filter((v) => v.state === "running" || v.state === "starting").length;
  return html`<div class="ov-tiles">${tiles}</div>${raw(tabsHtml([
    ["mem", "内存", tight || "", pcts.some(([, v]) => v != null && v >= warnPct), String(memPart(d))],
    ["od", "按需服务", running || "", false, String(ondemandPart())],
    ...ts,
  ], S.tab, "mo", "监控"))}`;
}

function mount(root, c) {
  installSparkTip(root);   // 延迟曲线指上去的浮窗（core/spark.js，装一次）
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest?.("[data-mo-hours],[data-mo-mem],[data-mo-stop],[data-mo-tab],[data-mo-all]"); if (!b) return;
    const d = b.dataset;
    if (d.moTab) { S.tab = d.moTab; return c.rerender(); }
    if (d.moAll) { S.memAll.has(d.moAll) ? S.memAll.delete(d.moAll) : S.memAll.add(d.moAll); return c.rerender(); }
    if (d.moHours) { S.hours = Number(d.moHours); return load(c); }
    if (d.moMem) { S.msg = {}; S.arm = null; return loadMemory(c); }
    const k = d.moStop;
    if (S.arm !== k) { S.arm = k; c.rerender(); return; }   // 点两下：第一下变成"确认"，第二下才结束
    const i = k.lastIndexOf(":");
    return memStop(c, k.slice(0, i), Number(k.slice(i + 1)), Number(d.moStart), !!d.moForce);
  });
}

function head() {   // 页眉：设备在线、直连、中转、不通（Tailscale）；还没取到就用外壳的默认（在线几台、严重告警）
  const r = S.res;
  if (!r?.ok) return null;
  const live = paths(r).filter((x) => x.fresh), devs = devices(r);
  const n = (f) => live.filter(f).length, relay = n((x) => x.p.ok && x.p.kind === "derp"), fail = n((x) => !x.p.ok);
  return [html`设备在线${headNum(devs.filter((x) => x.online).length)}/ ${devs.length} 台`, html`直连${headNum(n((x) => x.p.ok && x.p.kind !== "derp"))}条`,
    html`中转${headNum(relay, relay)}条`, html`不通${headNum(fail, fail)}条`];
}

export default { id: "monitor", load, render, mount, head, res: () => S.res };

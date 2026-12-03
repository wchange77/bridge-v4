// 「代理」页（新结构，总计划 M4；老的在 app.js viewProxy）。中枢的分流代理 mihomo-split（7897）：各组用哪个节点、延迟、流量；测延迟、切节点（点两下）。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, stats, table, action, twoClick } from "../core/ui.js";

const S = { res: null, busy: false, doing: null, delays: {} };
let ctx = null;
const two = twoClick(() => ctx?.rerender());
const NOTE = { note: "值班员和各 agent 出网都走中枢这个代理。", more: html`<p>切了会固定住，点「回到自动」取消。</p>
  <p>切换要点两下。OPENAI 组一换，OpenAI 看到的 IP 就变了。</p>` };
const fmtBytes = (n) => { const u = ["B", "KB", "MB", "GB", "TB"]; let v = n || 0, i = 0; while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; } return (v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i]; };
const fmtRate = (r) => (r == null ? "—" : r < 1048576 ? "<1 MB/s" : fmtBytes(r) + "/s");
const ms = (d) => (d == null ? pill("crit", "不通") : pill(d < 500 ? "ok" : d < 1500 ? "warn" : "crit", `${d} ms`));

async function load(c, force) {
  S.busy = true; c.rerender();
  try { S.res = await get("/api/proxy" + (force ? "?force=1" : "")); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }   // 舰桥缓存 30 秒；点「刷新」现取
  S.busy = false; c.rerender();
}
async function act(c, path, body) {
  S.doing = { path, group: body.group }; two.clear(); c.rerender();
  try {
    const r = await post(path, body);
    if (path.endsWith("/delay")) S.delays[body.group] = r.delays;
    else window.toast?.(`${body.group}：${r.fixed ? `固定在 ${r.fixed}` : `现在用 ${r.now}`}`);
  } catch (e) { window.toast?.((path.endsWith("/delay") ? "没测成：" : "没切成：") + e.message); }
  S.doing = null; load(c);
}

function group(g) {
  const tested = S.delays[g.name], busy = S.doing?.group === g.name, auto = ["Fallback", "URLTest"].includes(g.type);
  const rows = g.nodes.map((n) => {
    const key = JSON.stringify([g.name, n.name]), cur = n.name === g.now, d = tested ? tested[n.name] : n.delay;
    return [html`<b>${n.name}</b>${cur ? html` ${pill("ok", "正在用")}` : ""}${g.fixed === n.name ? html` ${pill("warn", "固定")}` : ""}`,
      n.type || "", n.alive === false ? pill("crit", "测不通") : n.alive ? pill("ok", "活着") : "—",
      d === undefined ? "—" : tested || d ? ms(d) : "—",
      cur || g.type === "LoadBalance" ? "" : action({ label: "切到这里", kind: "quiet", data: { "px-sel": key, egress: g.egress || "" }, armed: two.armed(key), disabled: busy,
        confirm: g.egress ? `确认：会换 ${g.egress} 出口 IP` : "确认切换" })];
  });
  return html`<h3>${g.name}${g.egress ? html` ${pill("warn", `${g.egress} 固定出口`)}` : ""} <span class="muted small">${g.type} · 现在用 ${g.now || "—"}${g.fixed ? "（固定）" : auto ? "（自动）" : ""}</span></h3>
    <div class="filters">${action({ label: busy && S.doing.path.endsWith("/delay") ? "测延迟中…" : "测延迟", data: { "px-delay": g.name }, disabled: busy })}
      ${g.fixed ? action({ label: "回到自动", data: { "px-auto": g.name }, disabled: busy }) : ""}</div>
    ${table({ cols: [{ th: "节点", wide: true }, { th: "类型", cls: "muted small" }, { th: "状态" }, { th: tested ? "延迟（刚测）" : "延迟（上次）" }, { th: "", act: true }], rows,
      rowAttr: (i) => (g.nodes[i].name === g.now ? `data-node="run" data-pulse="${Date.now()}"` : "") })}`;
}

function render(c) {
  const r = S.res;
  const head = html`<div class="filters">${action({ label: T.refresh, data: { "px-reload": "1" }, disabled: S.busy })}
    ${S.busy ? html`<span class="muted small">${T.loading}</span>` : r?.at ? html`<span class="muted small">${ago(r.at)}读取的</span>` : ""}</div>`;
  if (!r) return part("代理", NOTE, html`${head}${empty(T.loading)}`);
  if (r.absent) return part("代理", NOTE, html`${head}${empty(`中枢上没有 mihomo-split 的配置（${r.config || ""}）。`)}`);
  const t = r.traffic || {};
  return part("代理", NOTE, html`${head}${r.error ? html`<div class="small crit">${r.error}</div>` : ""}
    ${stats([[r.ok ? "正常" : "出错", "控制接口"], [r.listening ? "在听" : "没在听", `端口 ${r.port || 7897}`], [r.mode || "—", "模式"], [String(r.connections ?? "—"), "当前连接"],
      [`↑${fmtRate(t.up)} ↓${fmtRate(t.down)}`, "此刻流量"], [fmtBytes(t.downTotal || 0), `下载合计（上传 ${fmtBytes(t.upTotal || 0)}）`]])}
    ${r.version ? html`<p class="muted small">mihomo ${r.version} · 中枢 ${r.hub || ""}</p>` : ""}
    ${(r.groups || []).map(group)}`);
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-px-reload],[data-px-delay],[data-px-auto],[data-px-sel]");
    if (!b || b.disabled) return;
    const d = b.dataset;
    if ("pxReload" in d) return load(c, true);
    if ("pxDelay" in d) return act(c, "/api/proxy/delay", { group: d.pxDelay });
    if ("pxAuto" in d) return act(c, "/api/proxy/select", { group: d.pxAuto, name: "" });
    const [group, name] = JSON.parse(d.pxSel);
    if (!two.armed(d.pxSel)) return two.arm(d.pxSel);   // 点两下：先变成「确认切换」（固定出口组写明会换出口 IP）
    act(c, "/api/proxy/select", { group, name, ...(d.egress ? { confirm_egress: true } : {}) });
  });
}

export default { id: "proxy", load, render, mount };

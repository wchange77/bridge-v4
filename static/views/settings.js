// 「设置」页（新结构，总计划 M8；老的是 app.js 的 viewSettings）：告警阈值（agent-kit 的 net/settings.json，kit-status 按它出告警）；机器清单、扫描范围（只读）。
// GET /api/settings、POST /api/settings {values}（只收四台、X-Bridge；KitCommitter 15 秒后提交推送）。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T } from "../core/text.js";
import { part, empty, table, action } from "../core/ui.js";
import { commitText } from "../core/fmt.js";

const S = { res: null, busy: false, edit: {}, saving: false };
let ctx = null;

export function errors(vals, spec) {   // 每项的毛病（没有毛病的不在里面）
  const errs = {};
  for (const [k, , , lo, hi, step] of spec) {
    const s = String(vals[k] ?? "").trim(); const v = Number(s);
    if (!s || !Number.isFinite(v)) errs[k] = "要填数字";
    else if (step === 1 && !Number.isInteger(v)) errs[k] = "要填整数";
    else if (v < lo || v > hi) errs[k] = `要在 ${lo}–${hi} 之间`;
  }
  if (!errs.disk_crit_pct && !errs.disk_warn_pct && "disk_crit_pct" in vals && Number(vals.disk_crit_pct) <= Number(vals.disk_warn_pct)) errs.disk_crit_pct = "要比“磁盘偏紧”高";
  return errs;
}

async function load(c, force) {
  if (S.busy || (S.res && !force)) return;
  S.busy = true; c.rerender();
  try { S.res = await get("/api/settings"); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

function render() {
  const r = S.res;
  if (!r) return empty(S.busy ? "正在读取设置…" : T.notLoaded);
  if (r.ok === false) return part("设置", "", empty(r.error));
  const vals = { ...r.values, ...S.edit }, errs = errors(vals, r.spec);
  const changed = r.spec.filter(([k]) => Number(vals[k]) !== r.values[k]).length, bad = Object.keys(errs).length;
  const fields = r.spec.map(([k, name, unit, lo, hi, step, hint]) => html`<div class="setting${errs[k] ? " bad" : ""}${Number(vals[k]) !== r.values[k] ? " changed" : ""}">
    <label for="st-${k}">${name}</label>
    <span class="in"><input id="st-${k}" type="number" inputmode="decimal" data-st="${k}" min="${lo}" max="${hi}" step="${step}" value="${vals[k]}" aria-invalid="${!!errs[k]}"><span class="muted small">${unit}</span></span>
    <span class="small ${errs[k] ? "crit" : "muted"}">${errs[k] || hint}${!errs[k] && Number(vals[k]) !== r.defaults[k] ? `（默认 ${r.defaults[k]}）` : ""}</span></div>`);
  const hosts = table({ cols: [{ th: "机器" }, { th: "地址" }, { th: "登录用户" }, { th: "ssh 默认 shell", cls: "small" }],
    rows: (r.hosts || []).map((h) => [html`<b>${h.name}</b>`, html`<span class="mono">${h.ip}</span>`, html`<span class="mono">${h.user}</span>`, h.shell || html`<span class="muted">默认</span>`]) });
  const chips = (list, cls) => list.length ? list.map((p) => html`<span class="chip ${cls}">${p}</span>`) : html`<span class="muted">—</span>`;
  const scan = table({ cols: [{ th: "机器" }, { th: "扫描的根目录", wide: true }, { th: "不扫", wide: true }], rows: (r.scan || []).map((x) => [html`<b>${x.host}</b>`,
    html`<div class="chips">${chips(x.roots.filter((p) => !p.startsWith("!")), "")}</div>`, html`<div class="chips">${chips(x.roots.filter((p) => p.startsWith("!")).map((p) => p.slice(1)), "miss")}</div>`]) });
  return html`${part("告警阈值", { note: "改了保存，之后按新阈值出告警。", more: raw(`<p>保存后 15 秒内自动提交到 agent-kit。</p>${r.exists ? "" : "<p>现在用的是默认值。</p>"}`) },
      html`<form id="st-form" class="settings" novalidate>${fields}</form>
      <div class="filters">${action({ label: S.saving ? "正在保存…" : changed ? `保存 ${changed} 项改动` : "没有改动", kind: "primary", data: { "st-save": "1" }, disabled: !changed || !!bad || S.saving })}
        ${changed ? action({ label: "撤销改动", data: { "st-reset": "1" } }) : ""}
        ${r.spec.some(([k]) => Number(vals[k]) !== r.defaults[k]) ? action({ label: "全部填回默认值", kind: "quiet", data: { "st-defaults": "1" } }) : ""}
        <span class="muted small">${bad ? html`<span class="crit">有 ${bad} 项填得不对</span>` : commitText(r.commit)}</span></div>`)}
    ${part("机器清单", { note: "四台的地址。", more: raw(`<p>这里只读，要改在 agent-kit 的 <span class="mono">net/hosts.conf</span>。</p>`) }, hosts)}
    ${part("扫描范围", { note: "「文件」「空间」页扫哪些目录。", more: raw(`<p>这里只读，要改在 agent-kit 的 <span class="mono">net/scan.conf</span>。</p>`) }, scan)}`;
}

async function save(c) {
  const r = S.res, vals = { ...r.values, ...S.edit };
  if (Object.keys(errors(vals, r.spec)).length) { window.toast?.("有几项填得不对，改好再保存"); return c.rerender(); }
  const values = Object.fromEntries(r.spec.filter(([k]) => Number(vals[k]) !== r.values[k]).map(([k]) => [k, Number(vals[k])]));
  if (!Object.keys(values).length) return;
  S.saving = true; c.rerender();
  try {
    const j = await post("/api/settings", { values });
    Object.assign(r, { values: j.values, exists: j.exists, commit: j.commit }); S.edit = {};
    window.toast?.("已保存，15 秒内提交到 agent-kit；下次取数就按新阈值告警");
    setTimeout(() => { if (c.active()) load(c, true); }, 17000);
  } catch (e) { window.toast?.("没保存成功：" + e.message); }
  S.saving = false; c.rerender();
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("input", (e) => {   // 边填边检查（不重画整页，免得丢焦点：只在离开输入框时重画）
    if (c.active() && e.target.dataset?.st) S.edit[e.target.dataset.st] = e.target.value;
  });
  root.addEventListener("change", (e) => { if (c.active() && e.target.dataset?.st) c.rerender(); });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-st-save],[data-st-reset],[data-st-defaults]");
    if (!b) return;
    if ("stSave" in b.dataset) { document.querySelectorAll("[data-st]").forEach((i) => { S.edit[i.dataset.st] = i.value; }); return save(c); }
    S.edit = "stReset" in b.dataset ? {} : { ...S.res.defaults };
    c.rerender();
  });
  root.addEventListener("submit", (e) => { if (c.active() && e.target.id === "st-form") { e.preventDefault(); document.querySelector("[data-st-save]")?.click(); } });
}

export default { id: "settings", load, render, mount };

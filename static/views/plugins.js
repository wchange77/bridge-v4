// 「插件」页（阶段 2，计划 4.3、4.4）：10 个功能套件的开关。关掉一个套件，它的页面从导航里去掉，今天页上它的那几块也不出。
// GET /api/plugins、POST /api/plugins {suite, on}（Rust 内核；只收四台、X-Bridge、记 state/plugins_audit.jsonl）。「基础」不能关。
// 开关在 state/plugins.json：全新安装只开「基础」，已经在用的舰桥第一次起内核时全部打开。改完重新载入页面，导航按新的清单画。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T } from "../core/text.js";
import { part, pill, empty, action } from "../core/ui.js";

const S = { res: null, busy: false, saving: "", arm: "" };
let ctx = null;

async function load(c, force) {
  ctx = c;
  if (S.busy || (S.res && !force)) return;
  S.busy = true; c.rerender();
  try { S.res = await get("/api/plugins"); } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

const tabName = (id) => window.BridgeShell?.tabName?.(id) || id;

function render() {
  const r = S.res;
  if (!r) return empty(S.busy ? "正在读取插件…" : T.notLoaded);
  if (r.ok === false) return part("插件", "", empty(r.error || "这台舰桥还没有 Rust 内核，插件开关用不了"));
  const rows = r.suites.map((s) => {
    const pages = s.plugins.flatMap((p) => p.pages).map(tabName);
    const names = s.plugins.map((p) => p.name).join("、");
    const btn = s.required ? pill("idle", "不能关")
      : action({ label: s.on ? "关掉" : "打开", kind: s.on ? "" : "primary", data: { "pl-suite": s.id, "pl-on": String(!s.on) },
                 armed: S.arm === s.id, disabled: !!S.saving });
    return html`<article class="card" data-pl="${s.id}"><h3><span>${s.id}</span> ${pill(s.on ? "ok" : "idle", s.on ? "开着" : "关着")}</h3>
      <div class="small muted">${names}</div>
      <div class="small">${pages.length ? `页面：${pages.join("、")}` : "没有单独的页面（贡献到今天页等处）"}</div>
      <div class="part-act">${btn}</div></article>`;
  });
  return part("插件", { note: "按套件开关功能。关掉的套件，页面和今天页上的那几块都不出。", more: "<p>全新安装只开「基础」；已经在用的舰桥第一次起 Rust 内核时全部打开。</p><p>只能在四台机器上改，改动记审计。</p>" },
    html`<div class="grid4">${rows}</div>`);
}

async function toggle(b) {
  const suite = b.dataset.plSuite, on = b.dataset.plOn === "true";
  if (!on && S.arm !== suite) {   // 关掉要点两下
    S.arm = suite; ctx?.rerender();
    setTimeout(() => { if (S.arm === suite) { S.arm = ""; ctx?.rerender(); } }, 6000);
    return;
  }
  S.arm = ""; S.saving = suite; ctx?.rerender();
  try {
    const j = await post("/api/plugins", { suite, on });
    if (j.ok === false) throw new Error(j.error);
    S.res = j;
    window.toast?.(`${suite}已${on ? "打开" : "关掉"}，重新载入页面`);
    setTimeout(() => location.reload(), 600);
  } catch (e) {
    window.toast?.("没改成：" + e.message);
  }
  S.saving = ""; ctx?.rerender();
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("click", (e) => {
    const b = c.active() && e.target.closest("[data-pl-suite]");
    if (b) toggle(b);
  });
}

export default { id: "plugins", load, render, mount };

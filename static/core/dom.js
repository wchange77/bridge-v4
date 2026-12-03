// 舰桥前端新结构（总计划 M4）：DOM 小工具。html`…` 默认转义插进去的值，raw() 包起来的才原样；数组按顺序拼起来。
// 用法：import { html, raw, $, $$, on } from "./core/dom.js";
const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };

export class Raw {   // 已经是安全 HTML 的一段（html`` 的结果也是 Raw）
  constructor(s) { this.s = String(s ?? ""); }
  toString() { return this.s; }
}
export const raw = (s) => (s instanceof Raw ? s : new Raw(s));
export const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ESC[c]);
const part = (v) => (v == null || v === false ? "" : v instanceof Raw ? v.s : Array.isArray(v) ? v.map(part).join("") : esc(v));
export function html(strings, ...vals) {
  let out = strings[0];
  for (let i = 0; i < vals.length; i++) out += part(vals[i]) + strings[i + 1];
  return new Raw(out);
}
export const $ = (sel, el = document) => el.querySelector(sel);
export const $$ = (sel, el = document) => [...el.querySelectorAll(sel)];
export function on(root, event, sel, fn) {   // 事件委托：root 上听一次，命中 sel 的元素才调 fn(e, 元素)
  const h = (e) => { const t = e.target.closest?.(sel); if (t && root.contains(t)) fn(e, t); };
  root.addEventListener(event, h);
  return () => root.removeEventListener(event, h);
}

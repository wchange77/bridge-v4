// 趋势曲线（<svg class="spark" data-t0 data-t1 data-pts data-fmt>）和指上去的竖线、浮窗：环境页、监控页共用（计划 4.4，原来在 views/env.js）。
// 浮窗挂在 document 的 pointermove 上：哪页先 mount 谁装，只装一次（页面按需载入以后不能指望环境页一定载入过）。
import { html, raw } from "./dom.js";

export const SPARK = { w: 100, h: 28, py: 4 };
const sparkX = (t, t0, t1) => (t1 > t0 ? 2 + (t - t0) / (t1 - t0) * (SPARK.w - 4) : SPARK.w - 2);
export const when = (t) => new Date(t * 1000).toLocaleString("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
export const val = (v, fmt) => (fmt === "pct" ? v.toFixed(1) + "%" : v + " 个");
export function spark(pts, t0, t1, max, fmt, label) {   // 监控页的延迟曲线也用（fmt = "ms"）
  const y = (v) => SPARK.h - SPARK.py - Math.max(0, Math.min(1, v / max)) * (SPARK.h - 2 * SPARK.py);
  const xy = pts.map(([t, v]) => `${sparkX(t, t0, t1).toFixed(2)},${y(v).toFixed(2)}`);
  const dots = (pts.length <= 3 ? xy : xy.slice(-1)).map((p) => `<path class="ring" d="M${p}h0"/><path class="dot" d="M${p}h0"/>`).join("");
  return html`<svg class="spark" viewBox="0 0 ${SPARK.w} ${SPARK.h}" preserveAspectRatio="none" role="img" aria-label="${label}" data-t0="${t0}" data-t1="${t1}" data-fmt="${fmt}"
    data-pts="${pts.map(([t, v]) => `${t}:${+v.toFixed(2)}`).join(",")}">${raw(`<line class="frame" x1="0" x2="${SPARK.w}" y1="${y(max)}" y2="${y(max)}"/><line class="frame" x1="0" x2="${SPARK.w}" y1="${y(0)}" y2="${y(0)}"/>`
    + (pts.length > 1 ? `<polyline points="${xy.join(" ")}"/>` : "") + dots + `<line class="xh" x1="0" x2="0" y1="0" y2="${SPARK.h}" visibility="hidden"/>`)}</svg>`;
}

let tipOn = null;   // 指针正停在的那条曲线
const tipMs = (v) => (v >= 1000 ? (v / 1000).toFixed(2) + " 秒" : (v < 10 ? +v.toFixed(1) : Math.round(v)) + " ms");
function sparkTip(e) {   // 指到曲线上：竖线对到最近的一次记录，浮窗显示时间和值
  const svg = e.target.closest?.("svg.spark"), tip = document.getElementById("sparktip");
  if (tipOn && tipOn !== svg) { tipOn.querySelector(".xh")?.setAttribute("visibility", "hidden"); tipOn = null; if (tip) tip.hidden = true; }
  if (!svg) return;
  const r = svg.getBoundingClientRect(), t0 = +svg.dataset.t0, t1 = +svg.dataset.t1;
  const pts = svg.dataset.pts.split(",").map((p) => p.split(":").map(Number));
  const at = t1 > t0 ? t0 + ((e.clientX - r.left) / r.width * SPARK.w - 2) / (SPARK.w - 4) * (t1 - t0) : t1;   // sparkX 的反算
  const [t, v] = pts.reduce((best, p) => (Math.abs(p[0] - at) < Math.abs(best[0] - at) ? p : best), pts[0]);
  const xh = svg.querySelector(".xh"), x = sparkX(t, t0, t1);
  xh.setAttribute("x1", x); xh.setAttribute("x2", x); xh.setAttribute("visibility", "visible");
  let el = tip; if (!el) { el = document.createElement("div"); el.id = "sparktip"; el.className = "sparktip"; document.body.appendChild(el); }
  el.textContent = `${svg.dataset.fmt === "ms" ? tipMs(v) : val(v, svg.dataset.fmt)} · ${when(t)}`; el.hidden = false;
  el.style.left = Math.max(8, Math.min(innerWidth - el.offsetWidth - 8, e.clientX - el.offsetWidth / 2)) + "px";
  el.style.top = Math.max(8, r.top - el.offsetHeight - 6) + "px";
  tipOn = svg;
}

let installed = false;
export function installSparkTip(root) {
  if (installed) return;
  installed = true;
  root.addEventListener("pointermove", sparkTip);
}

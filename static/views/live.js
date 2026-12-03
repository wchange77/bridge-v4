// 「实时」页（总计划 M8 从老 static/live.js 搬过来）：调度观测台（01 机器扫描卡 + 事件流、02 运行星图、刚发生、频谱、03 负载流、04 告警观察），下面是长任务、GPU、机器明细。
// 数据来自 live.py：/api/live/stream（SSE：先一份快照，之后是增量）、/api/jobs（GPU 进程和 kit-job 任务）、POST /api/jobs 启动 / 停止。
// 排队提交对话框由项目页和实时页共用，通过 /api/jobs/prepare 准备工作目录，/api/jobs/submit 提交任务。
// "完成提醒"：长任务完成 / 失败时弹浏览器通知（https 或本机地址才有），否则页内提示；开着时每 30 秒问一次 /api/jobs/events。
// 只在这个页签可见时连着 SSE；切走、页面藏起来 30 秒后断开（服务端在最后一个人离开 2 分钟后停掉各机器的 kit-pulse）。
// 整页是一个常驻的 DOM 节点：每次 render() 回一个占位，下一个微任务把常驻的那块挂回去（动画、输入框内容、焦点都不丢）。
// 星图上的点通过 Spider.addProvider 交给蜘蛛（spider.js）：在跑的长任务、在线的机器是它要去的"运行节点"。
// 拼字符串、esc 转义的写法照旧；事件挂在自己的常驻节点上。app.js 的状态数据、告警隐藏规则、页眉重画经外壳的 BridgeShell.status / alertHidden / head 拿；
// 页眉那行数字（在线、在跑、排队、GPU 在用）由这里的 head() 给。
import { esc, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { pill, headNum, moreHtml } from "../core/ui.js";
import { copyBtn } from "../core/fmt.js";

let C = { active: () => false, rerender() {} };   // 外壳给的 ctx
const toast = (m) => window.toast?.(m);
const SD = () => globalThis.window?.BridgeShell?.status?.() || null;   // /api/status 的数据（app.js 每分钟取一次）
const alertHidden = (a) => !!window.BridgeShell?.alertHidden?.(a);   // 「知道了」「忽略 7 天」的告警不显示
const LEVEL = { crit: 0, warn: 1, info: 2 };
const part = (title, note, body, act = "", more = "") => (note && note.constructor === Object && ({ note, more = "" } = note),   // 拼字符串版（同老 app.js 的 part / table）
  `<div class="part"><div class="label"><h2>${esc(title)}</h2>${moreHtml(title, more)}${note ? `<p>${note}</p>` : ""}${act ? `<div class="part-act">${act}</div>` : ""}</div><div class="body">${body}</div></div>`);
const table = (head, rows) => `<div class="tbl-wrap"><table class="t"><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>`;

const S = {
  root: null, active: false, hidden: null,
  hosts: null, hub: "", interval: 5, nodes: Object.create(null), offset: 0, events: [], seq: 0, streaming: false, error: null,
  es: null, sse: "idle", jobs: null, jobsSeq: null, jobsBusy: false,
  raf: 0, last: 0, timer: 0, ro: null,
  alertsSeen: null, alertEvents: [], log: null, logTimer: 0, arm: null, busy: false, form: null,
  scanIdx: 0, scanTick: 0, scanHold: false, scanChanged: true, jobPulse: {}, jobSig: {},
};
const REDUCED = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");
const HISTORY = 600;
const machines = () => SD()?.machines || [];
// SSE 未送到快照时，先用外壳已有的状态数据。
const liveHosts = () => S.hosts ?? machines().map((m) => m.name);
const hubHost = () => (S.hosts?.includes(S.hub) ? S.hub : machines().find((m) => m.self)?.name || "");

// ---------- 格式 ----------
const pad = (n) => String(n).padStart(2, "0");
const pct = (v) => (v == null ? "—" : Math.round(v) + "%");
function rate(v) {
  if (v == null) return "—";
  const u = ["B/s", "KB/s", "MB/s", "GB/s"]; let i = 0;
  while (v >= 1024 && i < 3) { v /= 1024; i++; }
  return (i === 0 || v >= 100 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
}
function gb(b) { return b == null ? "—" : (b / 1073741824).toFixed(b >= 10 * 1073741824 ? 0 : 1); }
function dur(s) {
  if (s == null) return "—";
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, x = s % 60;
  return h ? `${h}:${pad(m)}:${pad(x)}` : `${m}:${pad(x)}`;
}
function span(s) {   // 口语的时长：45 秒 / 3 分钟 / 1 小时 20 分
  s = Math.max(0, Math.round(s || 0));
  if (s < 60) return s + " 秒";
  if (s < 3600) return Math.round(s / 60) + " 分钟";
  const h = Math.floor(s / 3600), m = Math.round((s % 3600) / 60);
  return h >= 48 ? Math.round(h / 24) + " 天" : `${h} 小时${m ? ` ${m} 分` : ""}`;
}
const clock = (ts) => { const d = new Date(ts * 1000); return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`; };
const now = () => Date.now() / 1000 + S.offset;   // 舰桥服务端的时钟（各机器的时钟可能差几十秒，一律不用）
const sev = (v) => (v == null ? "" : v >= 95 ? "crit" : v >= 85 ? "warn" : "");
const hostOs = (h) => SD()?.env?.[h]?.os?.pretty || "";
const isWin = (h) => /\bWindows\b/i.test(hostOs(h));

// ---------- 数据：快照与增量 ----------
function compact(row) {
  const g = row.gpus || [];
  return { ts: row.ts, cpu: row.cpu_pct, mem: row.mem_pct, rx: row.net_rx, tx: row.net_tx, dr: row.disk_read, dw: row.disk_write,
    g: g.map((x) => x.util), gm: g.map((x) => (x.mem_used != null && x.mem_total ? Math.round(1000 * x.mem_used / x.mem_total) / 10 : null)) };
}
function applySnap(d) {
  S.offset = d.now - Date.now() / 1000;
  const relayout = (d.hosts || []).join() !== liveHosts().join();
  S.hosts = d.hosts || []; S.hub = d.hub; S.interval = d.interval || 5; S.seq = d.seq; S.streaming = d.streaming; S.error = d.error;
  S.nodes = Object.create(null);
  for (const h of S.hosts) S.nodes[h] = { ...d.nodes?.[h], hist: d.nodes?.[h]?.hist || [] };
  S.events = d.events || [];
  if (relayout && S.root?.isConnected) resize();
  if (d.jobs_seq !== S.jobsSeq) loadJobs();
  paint();
}
function applyDelta(d) {
  S.offset = d.now - Date.now() / 1000; S.seq = d.seq; S.streaming = d.streaming;
  for (const [h, v] of Object.entries(d.nodes || {})) {
    const n = S.nodes[h] || (S.nodes[h] = { hist: [] });
    Object.assign(n, v);
    const tail = n.hist[n.hist.length - 1];
    if (v.last && (!tail || tail.ts !== v.last.ts)) {
      n.hist.push(compact(v.last));
      const cut = v.last.ts - HISTORY - S.interval;
      while (n.hist.length && n.hist[0].ts < cut) n.hist.shift();
    }
  }
  const seen = new Set(S.events.map((e) => e.seq));
  for (const e of d.events || []) if (!seen.has(e.seq)) S.events.push(e);
  if (S.events.length > 200) S.events.splice(0, S.events.length - 200);
  if (d.jobs_seq !== S.jobsSeq) loadJobs();
  for (const e of d.events || []) jobAlert(e);
  paint();
}

// ---------- SSE ----------
function connect() {
  if (S.es) return;
  S.sse = "connecting";
  const es = new EventSource("/api/live/stream");
  S.es = es;
  es.addEventListener("snap", (e) => { S.sse = "open"; applySnap(JSON.parse(e.data)); });
  es.addEventListener("delta", (e) => { S.sse = "open"; applyDelta(JSON.parse(e.data)); });
  es.onerror = () => { S.sse = es.readyState === EventSource.CLOSED ? "closed" : "retry"; paintStatus(); };   // 浏览器 5 秒后自己重连
  paintStatus();
}
function disconnect() {
  if (S.es) { S.es.close(); S.es = null; }
  S.sse = "idle";
}
function activate() {
  clearTimeout(S.hidden); S.hidden = null;
  if (S.active) return;
  S.active = true;
  connect();
  loadJobs();
  clearInterval(S.timer);
  S.timer = setInterval(tick, 5000);
  window.Spider?.addProvider(starProvider);
  startAnim();
}
function deactivate() {
  if (!S.active) return;
  S.active = false;
  disconnect();
  clearInterval(S.timer); S.timer = 0;
  clearTimeout(S.logTimer);
  window.Spider?.removeProvider(starProvider);
  stopAnim();
}
function tick() {
  if (motionOn() && !S.scanHold && ++S.scanTick % 2 === 0) { S.scanIdx++; S.scanChanged = true; }   // 01 机器：每 10 秒换下一台（鼠标停在上面时不换）
  paint(); renderJobs();
}

// ---------- 常驻 DOM：每次 render() 之后挂回去 ----------
function view() {
  if (!S.root) build();
  const a = document.activeElement;
  const focus = a && S.root.contains(a) ? { el: a, s: a.selectionStart, e: a.selectionEnd } : null;
  queueMicrotask(() => {
    const mount = document.getElementById("lv-mount-v");
    if (!mount) return;
    mount.replaceWith(S.root);
    if (focus) { focus.el.focus(); try { if (focus.s != null) focus.el.setSelectionRange(focus.s, focus.e); } catch {} }
    activate();
    resize(); paint(); renderJobs();
  });
  return `<div id="lv-mount-v"></div>`;
}

function build() {
  const root = document.createElement("div");
  root.className = "lv";
  const cap = (no, id, title, hint, extra = "") => `<header class="obs-cap">${no ? `<span class="no">${no} /</span>` : ""}<h3 id="${id}">${title}</h3>${hint ? `<span class="obs-hint">${hint}</span>` : ""}${extra}</header>`;
  root.innerHTML = [
    `<section class="obs" aria-label="调度观测台">
      <header class="obs-head"><b class="obs-title">调度观测台</b>
        <ol class="obs-steps" aria-label="这一块从左到右怎么读"><li><span>01</span>机器</li><li class="arr" aria-hidden="true">→</li><li><span>02</span>运行星图</li><li class="arr" aria-hidden="true">→</li><li><span>03</span>负载流</li><li class="arr" aria-hidden="true">→</li><li><span>04</span>告警观察</li></ol>
        <span class="grow"></span><span id="lv-status" class="lv-conn">正在连接…</span></header>
      <div class="obs-grid">
        <section class="obs-cell c-scan" aria-labelledby="lv-scan-h">
          ${cap("01", "lv-scan-h", "机器", `<span id="lv-scan-n"></span>`, `<span class="grow"></span><button type="button" class="obs-nav" data-lv-scan="-1" aria-label="上一台">‹</button><button type="button" class="obs-nav" data-lv-scan="1" aria-label="下一台">›</button>`)}
          <article class="scan" id="lv-scan" aria-live="polite"></article>
          <div class="obs-sub"><h4>事件流</h4><span class="obs-hint">刚发生的事，新的在上面</span></div>
          <ol id="lv-events" class="lv-events" role="log" aria-label="事件流"></ol>
        </section>
        <section class="obs-cell c-star" aria-labelledby="lv-star-h">
          ${cap("02", "lv-star-h", "运行星图", "", `<span class="grow"></span><span class="obs-hint">每条臂对应一台机器，点一个点看详情</span>`)}
          <div class="star" id="lv-starbox"><canvas id="lv-star" role="img" aria-label="运行星图：各机器的仓库、GPU 进程和长任务"></canvas>
            <div class="star-calls" id="lv-calls"></div><div class="star-tip" id="lv-tip" role="status" hidden></div></div>
        </section>
        <section class="obs-cell c-legs" aria-labelledby="lv-legs-h">
          ${cap("", "lv-legs-h", "八条腿 · 八个任务", "每条腿是一个在跑的任务，久没动静变红")}
          <ol id="lv-legs" class="legs" aria-label="每条腿绑的任务"></ol>
        </section>
        <section class="obs-cell c-spec" aria-labelledby="lv-spec-h">
          ${cap("", "lv-spec-h", "频谱", "每台最近 2 分钟的 GPU 占用")}
          <canvas id="lv-spectrum" role="img" aria-label="各机器最近两分钟的占用"></canvas>
        </section>
        <section class="obs-cell c-flow" aria-labelledby="lv-flow-h">
          ${cap("03", "lv-flow-h", "负载流", "最近 10 分钟：带子越粗越忙，点是事件")}
          <canvas id="lv-flow" role="img" aria-label="各机器最近十分钟的负载和事件"></canvas>
        </section>
        <section class="obs-cell c-watch" aria-labelledby="lv-watch-h">
          <div class="watch-l">${cap("04", "lv-watch-h", "告警观察", "")}<div id="lv-watch" class="watch"></div></div>
          <div class="watch-r"><div class="watch-legend" id="lv-watch-legend"></div><canvas id="lv-glow" aria-hidden="true"></canvas></div>
        </section>
        <div class="obs-cell c-tick"><b>告警</b><ol id="lv-alerts" class="tickrow" aria-label="还没处理的告警"></ol></div>
      </div>
    </section>`,
    part("长任务", { note: "在任意一台后台跑训练、转码这类长任务。", more: "<p>关掉页面、断网都不影响。</p>"
      + "<p>「排队提交」等显卡空了再跑。</p><p>下面的表单是马上启动，自己挑卡。</p>" },
      `<div class="lv-jobbar"><button type="button" class="btn primary" data-lv-run>排队提交（选 GPU 数、conda、同步数据）…</button>
        <span class="grow"></span><span id="lv-notify" class="lv-notify"></span></div>
      <form class="lv-form" id="lv-form" autocomplete="off">
        <label><span>在哪台跑</span><select id="lv-host" name="host"></select></label>
        <label><span>GPU</span><select id="lv-gpu" name="gpu"></select></label>
        <label class="wide"><span>工作目录</span><input id="lv-cwd" name="cwd" spellcheck="false"></label>
        <label class="full"><span>命令</span><input id="lv-cmd" name="cmd" spellcheck="false" required></label>
        <label><span>名称</span><input id="lv-name" name="name" placeholder="默认取脚本名" maxlength="80"></label>
        <div class="lv-go"><button class="btn primary" type="submit" id="lv-start">启动</button></div>
      </form>
      <div id="lv-jobs"></div><div id="lv-log"></div>`),
    part("GPU", { note: "每块卡的占用、显存、温度，和谁在用。", more: "<p>曲线是最近 10 分钟。</p>" }, `<div id="lv-gpus" class="lv-gpus"></div>`),
    part("机器明细", { note: "上面图的文字版，方便复制数字。", more: "<p>85% 变黄，95% 变红。</p>" }, `<div id="lv-table"></div>`),
  ].join("");
  S.root = root;
  S.form = loadForm();
  root.querySelector("#lv-form").addEventListener("submit", (e) => { e.preventDefault(); startJob(); });
  root.querySelector("#lv-host").addEventListener("change", (e) => { S.form.host = e.target.value; fillForm(); saveForm(); });
  for (const id of ["lv-cwd", "lv-cmd", "lv-gpu"]) root.querySelector("#" + id).addEventListener("change", readForm);
  root.addEventListener("click", onClick);
  root.addEventListener("pointermove", onSparkMove);
  root.addEventListener("pointerleave", onSparkLeave, true);
  const cv = root.querySelector("#lv-star");
  cv.addEventListener("pointerdown", starDown);
  cv.addEventListener("pointermove", starMove);
  cv.addEventListener("pointerup", starUp);
  cv.addEventListener("pointercancel", starUp);
  cv.addEventListener("pointerleave", () => { if (!ST.drag) { ST.hover = null; cv.style.cursor = ""; } });
  const scan = root.querySelector(".c-scan");
  scan.addEventListener("pointerenter", () => { S.scanHold = true; });
  scan.addEventListener("pointerleave", () => { S.scanHold = false; });
  S.ro = new ResizeObserver(() => { resize(); drawAll(); });
  for (const sel of ["#lv-starbox", ".c-flow", ".c-spec", ".watch-r"]) S.ro.observe(root.querySelector(sel));
}

function paint() {
  if (!S.root || !S.root.isConnected) return;
  paintStatus();
  trackPulses();
  renderScan();
  renderTicker();
  renderLegs();
  renderWatch();
  renderTable();
  renderGpus();
  fillHostOptions();
  renderNotify();
  ST.pts = starPoints();
  renderCalls();
  if (!S.raf) drawAll();
  if (C.active()) window.BridgeShell?.head?.();
}
function paintStatus() {
  const el = S.root?.querySelector("#lv-status");
  if (!el) return;
  const txt = { open: S.streaming ? `推送中 · 每 ${S.interval} 秒采样` : "已连接，各机器的连接已暂停", connecting: "正在连接…",
    retry: "和舰桥的连接断了，几秒后自动重连", closed: "连接已关闭，刷新页面重试", idle: "未连接" }[S.sse];
  el.className = "lv-conn " + (S.sse === "open" ? "ok" : S.sse === "connecting" ? "run" : "crit");
  el.textContent = S.error ? `${txt}（${S.error}）` : txt;
}
function stat() {   // 页眉数字行（app.js 的 headStat）
  const hs = liveHosts();
  let running = 0, queued = 0, gpus = 0, busy = 0;
  for (const d of Object.values(S.jobs?.hosts || {})) for (const j of d.jobs || []) { if (j.state === "running") running++; else if (j.state === "queued") queued++; }
  for (const h of hs) for (const g of S.nodes[h]?.last?.gpus || []) { gpus++; if ((g.util || 0) >= 20) busy++; }
  const online = S.hosts
    ? hs.filter((h) => S.nodes[h]?.state === "online").length
    : machines().filter((m) => m.reachable !== false).length;
  return { hosts: hs.length, online, running, queued, gpus, gpuBusy: busy };
}

// ---------- 动画：星图转、负载流往左走、频谱跳、告警光晕呼吸；"暂停动效"或系统减少动态效果时只在数据变化时画一帧 ----------
const motionOn = () => !document.documentElement.classList.contains("motion-off");
function startAnim() { if (!S.raf && S.active && motionOn() && !document.hidden) { S.last = 0; S.raf = requestAnimationFrame(frame); } }
function stopAnim() { cancelAnimationFrame(S.raf); S.raf = 0; }
function frame(t) {
  S.raf = requestAnimationFrame(frame);
  if (S.last && t - S.last < 32) return;   // 30 帧够了
  const dt = S.last ? Math.min(0.1, (t - S.last) / 1000) : 0;
  S.last = t;
  if (!ST.drag) ST.rot += dt * 0.07;
  drawAll(t);
}
function drawAll(t = performance.now()) {
  if (!S.root || !S.root.isConnected) return;
  drawStar(t); drawSpec(t); drawFlow(t); drawGlow(t);
}

// 画布：按设备像素比放大，尺寸由 resize() 量好（ResizeObserver 触发），画的时候不读布局
const CV = {};
const specColumns = (w) => Math.max(1, Math.floor(w / 120));
function fit(id, w, h) {
  const cv = S.root.querySelector("#" + id);
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  if (cv._w !== w || cv._h !== h || cv._dpr !== dpr) {
    cv._w = w; cv._h = h; cv._dpr = dpr;
    cv.width = Math.max(1, Math.round(w * dpr)); cv.height = Math.max(1, Math.round(h * dpr));
    cv.style.width = w + "px"; cv.style.height = h + "px";
  }
  CV[id] = { cv, ctx: cv.getContext("2d"), w, h, dpr };
}
function resize() {
  if (!S.root || !S.root.isConnected) return;
  const r = S.root, q = (s) => r.querySelector(s);
  const sw = q("#lv-starbox").clientWidth;
  ST.W = sw; ST.H = Math.round(Math.max(300, Math.min(470, sw * 0.58)));
  ST.narrow = sw < 560;
  q("#lv-starbox").classList.toggle("narrow", ST.narrow);   // 窄的时候不放标注卡
  fit("lv-star", sw, ST.H);
  const inner = (el) => { const cs = getComputedStyle(el); return el.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight); };
  const n = Math.max(1, liveHosts().length), specW = inner(q(".c-spec"));
  fit("lv-spectrum", specW, 150 * Math.ceil(n / specColumns(specW)));
  fit("lv-flow", inner(q(".c-flow")), 34 + n * 46);
  fit("lv-glow", q(".watch-r").clientWidth, 210);
}
function begin(id) {
  const c = CV[id];
  if (!c || !c.w) return null;
  c.ctx.setTransform(c.dpr, 0, 0, c.dpr, 0, 0);
  c.ctx.clearRect(0, 0, c.w, c.h);
  return c;
}
const PAL = { at: -1e9 };
function pal() {   // 画布用的颜色取自 app.css 的 token（深浅色切换后一秒内跟上）。第二个参数只在变量读不到时用：v11 第 5 批换成 app.css 现在的亮色值（原来是 v9 的）
  const t = performance.now();
  if (t - PAL.at < 1000) return PAL;
  const cs = getComputedStyle(document.documentElement), v = (n, d) => cs.getPropertyValue(n).trim() || d;
  Object.assign(PAL, { at: t, ink: v("--ink", "#000000"), ink2: v("--ink-2", "#000000"), muted: v("--muted", "#474747"), faint: v("--faint", "#474747"),
    rule: v("--rule", "#00000014"), soft: v("--rule-soft", "#00000014"), panel: v("--panel", "#ffffff"), hot: v("--hot", "#c0262c"),
    sys: v("--sys", "#0067ce"), ok: v("--ok", "#2f7d33"), warn: v("--warn", "#836700"), mono: v("--font-mono", "monospace"), body: v("--font-body", "sans-serif") });
  return PAL;
}
const levelColor = (lv) => ({ crit: pal().hot, warn: pal().warn, ok: pal().ok }[lv] || null);
const busyOf = (row) => (row.g && row.g.length ? Math.max(...row.g.map((x) => x || 0)) : row.cpu || 0);   // 有 GPU 看最忙的那块卡，没有看 CPU
function trackPulses() {   // 长任务"刚动了一下"：进度、状态、最后一行变了就记个时间，蜘蛛和星图据此去看它
  for (const [h, d] of Object.entries(S.jobs?.hosts || {})) for (const j of d.jobs || []) {
    const k = h + "|" + j.id, sig = `${j.state}|${j.progress?.pct != null ? Math.floor(j.progress.pct) : ""}|${j.last || ""}`;
    if (S.jobSig[k] !== sig) { if (S.jobSig[k] !== undefined) S.jobPulse[k] = Date.now(); else S.jobPulse[k] = S.jobPulse[k] || 0; S.jobSig[k] = sig; }
  }
}

// ---------- 01 机器：一张扫描卡，轮流看每台 ----------
function renderScan() {
  const box = S.root.querySelector("#lv-scan"), hs = liveHosts(), count = S.root.querySelector("#lv-scan-n");
  if (!hs.length) {
    box.removeAttribute("data-h");
    box.removeAttribute("data-node");
    box.removeAttribute("data-node-id");
    box.removeAttribute("data-pulse");
    count.textContent = "0 / 0 在线";
    box.innerHTML = `<div class="muted small">${S.error ? esc(S.error) : S.hosts ? "暂无主机，请先配置主机。" : "正在连接各机器…"}</div>`;
    return;
  }
  const i = ((S.scanIdx % hs.length) + hs.length) % hs.length, h = hs[i];
  const { n, l, gp, gpuMax } = nodeText(h), online = n.state === "online";
  const jobs = (S.jobs?.hosts?.[h]?.jobs || []).filter((j) => j.state === "running" || j.state === "queued");
  box.dataset.h = h; box.dataset.node = online ? "run" : ""; box.dataset.pulse = n.at ? Math.round(n.at * 1000) : ""; box.dataset.nodeId = "scan:" + h;
  const num = (k, v, cls) => `<div><dt>${k}</dt><dd class="${cls || ""}">${v}</dd></div>`;
  const kind = h === hubHost() ? "中枢" : hostOs(h) || "机器";
  box.style.setProperty("--hc", hostColor(h));
  box.innerHTML = `<div class="scan-top"><span class="scan-tag">${esc(kind)}</span><span class="scan-name">${esc(h)}</span><span class="grow"></span><time class="mono">${n.at ? clock(n.at) : "—"}</time></div>
    <h4 class="scan-title${S.scanChanged ? " sweep" : ""}">${esc(stateWord(n))}${online ? `<span class="muted"> · 最忙 ${pct(gp.length ? gpuMax : l.cpu_pct)}</span>` : ""}</h4>
    <dl class="scan-nums">${num("CPU", online ? pct(l.cpu_pct) : "—", sev(l.cpu_pct))}${num("内存", online ? pct(l.mem_pct) : "—", sev(l.mem_pct))}${num("GPU", online && gp.length ? gp.map((x) => pct(x.util)).join(" / ") : "—", sev(gpuMax))}</dl>
    ${online ? `<div class="scan-io small muted">网络 ↓ ${rate(l.net_rx)} ↑ ${rate(l.net_tx)} · 磁盘 读 ${rate(l.disk_read)} 写 ${rate(l.disk_write)}</div>` : n.error ? `<div class="small crit">${esc(n.error)}</div>` : ""}
    <ul class="scan-jobs">${jobs.length ? jobs.slice(0, 3).map((j) => `<li data-node="run" data-pulse="${S.jobPulse[h + "|" + j.id] || ""}"><b>${esc(j.name || j.id)}</b> <span class="muted small">${j.state === "queued" ? `排队 #${j.position}` : j.progress?.pct != null ? j.progress.pct.toFixed(0) + "%" : "在跑"}</span></li>`).join("") : `<li class="muted small">这台没有在跑的长任务</li>`}</ul>
    <footer class="scan-foot"><span class="mono">${i + 1} / ${hs.length}</span><button type="button" class="link" data-lv-goto="lv-jobs">长任务 →</button></footer>`;
  S.scanChanged = false;
  count.textContent = `${stat().online} / ${hs.length} 在线`;
}

// ---------- 八条腿 · 八个任务（app.js 轮询 /api/live/tasks，分好腿后广播 bridge:tasks；这里只画清单） ----------
function legGlyph(i, color) {   // 小蜘蛛剪影：第 i 条腿用这条腿的颜色描粗，其余淡
  const L = [[-9, -9], [-11, -3], [-11, 4], [-8, 10], [9, -9], [11, -3], [11, 4], [8, 10]];
  return `<svg class="legglyph" viewBox="-13 -13 26 26" aria-hidden="true"><circle cx="0" cy="1" r="3.2" fill="currentColor"/><circle cx="0" cy="-3.6" r="1.8" fill="currentColor"/>`
    + L.map(([x, y], k) => `<path d="M${x < 0 ? -2.5 : 2.5} ${y < 0 ? -1 : 2} L${x * 0.6} ${y * 0.6} L${x} ${y}" fill="none" stroke="${k === i ? color : "currentColor"}" stroke-width="${k === i ? 2.4 : 1}" stroke-linecap="round" opacity="${k === i ? 1 : 0.35}"/>`).join("") + `</svg>`;
}
function renderLegs() {
  const box = S.root.querySelector("#lv-legs"), legs = S.legs || (typeof LEGS !== "undefined" ? LEGS.legs : []) || [];
  const t = Date.now();
  const html = (legs.length ? legs : Array(8).fill(null)).map((l, i) => {
    if (!l) return `<li class="leg none"><span class="leg-no mono">${i + 1}</span>${legGlyph(i, "currentColor")}<span class="leg-name muted">空闲</span></li>`;
    const [word, cls] = (typeof LEG_STATE !== "undefined" && LEG_STATE[l.state]) || [l.state, "idle"];
    const ago = l.pulse ? span((t - l.pulse) / 1000) + "前" : "—";
    return `<li class="leg ${l.state}" style="--lc:${esc(l.color)}" data-node-id="${esc(l.node)}" data-node="${l.state === "running" || l.state === "stuck" ? "run" : ""}" data-pulse="${l.pulse || ""}">
      <span class="leg-no mono">${i + 1}</span>${legGlyph(i, l.color)}
      <span class="leg-main"><b class="leg-name">${esc(l.name)}</b><span class="small muted">${esc(l.detail || "")}</span></span>
      <span class="host-chip">${esc(l.host)}</span>${pill(cls, word)}<time class="small muted leg-ago">${ago}</time></li>`;
  }).join("");
  if (box.dataset.html !== html) { box.innerHTML = html; box.dataset.html = html; }
}

// ---------- 02 运行星图：每台一条旋臂，臂上的点是仓库、GPU 进程和长任务 ----------
const ST = { rot: 0.4, tilt: 0.4, pts: [], drawn: [], hover: null, pick: null, drag: null, W: 0, H: 0, narrow: false };
const ARM_TURN = 2.6;   // 每条旋臂从中心到外圈转过的弧度
function seed(s) { let h = 2166136261; for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); } return (h >>> 0) / 4294967296; }
const hostColor = (h) => `hsl(${Math.round(seed(h) * 4294967296) % 360} 58% 52%)`;
const armAngle = (index, count) => index * 2 * Math.PI / count + 0.3;
function starPoints() {
  const d = SD();
  const hs = liveHosts(), out = [], t = now();
  hs.forEach((h, k) => {
    const base = armAngle(k, hs.length);
    const n = S.nodes[h] || {}, online = n.state === "online", l = n.last || {}, gp = l.gpus || [];
    const busy = gp.length ? Math.max(...gp.map((x) => x.util || 0)) : (l.cpu_pct || 0);
    out.push({ id: "m:" + h, kind: "machine", host: h, base, t: 0, dr: 0, dth: 0, h: online ? 0.05 + busy / 100 * 0.32 : 0.02, size: 6, run: online,
      pulse: n.at ? n.at * 1000 : 0, name: h, info: online ? `${h === S.hub ? "中枢 · " : ""}CPU ${pct(l.cpu_pct)} · 内存 ${pct(l.mem_pct)}${gp.length ? " · GPU " + gp.map((x) => pct(x.util)).join(" / ") : ""}` : stateWord(n) });
    for (const r of (d?.projects_live?.[h]?.repos || []).slice(0, 90)) {
      const key = r.path || r.name || "";
      const ts = r.head_time || 0, age = ts ? (t - ts) / 86400 : 999, fresh = age < 30 ? 1 - age / 30 : 0;
      out.push({ id: "r:" + h + ":" + key, kind: "repo", host: h, base, t: 0.14 + 0.8 * seed(h + key), dr: (seed(key + "#") - 0.5) * 0.07, dth: (seed("~" + key) - 0.5) * 0.12,
        h: 0.012 + fresh * 0.34, size: r.dirty ? 2.6 : 2, run: false, dirty: !!r.dirty, name: r.name || key.split(/[\\/]/).pop() || key,
        info: `${h} 上的仓库${r.dirty ? " · 有未提交改动" : ""}${ts ? " · 最近提交 " + span(t - ts) + "前" : ""}` });
    }
    const jd = S.jobs?.hosts?.[h];
    for (const j of jd?.jobs || []) {
      const run = j.state === "running", q = j.state === "queued";
      if (!run && !q && !(j.ended && t - j.ended < 3600)) continue;
      const p = j.progress?.pct;
      out.push({ id: "j:" + h + ":" + j.id, kind: "job", host: h, base, t: 0.86 + seed(j.id) * 0.12, dr: (seed(j.id + "r") - 0.5) * 0.06, dth: 0,
        h: run ? 0.22 + (p != null ? p / 100 : 0.3) * 0.5 : 0.05, size: run ? 5 : 3.6, run, queued: q, ended: !run && !q, pulse: S.jobPulse[h + "|" + j.id] || 0, name: j.name || j.id, job: j,
        info: `${h} · 长任务 · ${(STATE[j.state] || [j.state])[0]}${p != null ? " · " + p.toFixed(0) + "%" : ""}${j.gpu != null ? " · GPU " + j.gpu : ""}` });
    }
    for (const pr of jd?.procs || []) {
      if (pr.job) continue;
      out.push({ id: "p:" + h + ":" + pr.pid, kind: "proc", host: h, base, t: 0.55 + seed(String(pr.pid)) * 0.25, dr: 0.03, dth: 0.05, h: 0.14, size: 3.4, run: true, pulse: 0,
        name: pr.name || "进程", info: `${h} · GPU${pr.gpu} 上的进程${pr.mem != null ? " · " + gb(pr.mem) + " GB" : ""}` });
    }
  });
  return out;
}
function project(p) {
  const r = 0.16 + 0.84 * p.t + p.dr, th = p.base + p.t * ARM_TURN + p.dth;
  const x = r * Math.cos(th), z = r * Math.sin(th), ca = Math.cos(ST.rot), sa = Math.sin(ST.rot);
  const xr = x * ca - z * sa, zr = x * sa + z * ca;
  const R = ST.R, sx = ST.cx + xr * R, sy0 = ST.cy + zr * R * ST.tilt;
  return { sx, sy0, sy: sy0 - p.h * R * 0.62, depth: zr };
}
function starGeom() {
  const W = ST.W, H = ST.H, calls = S.root.querySelector("#lv-calls").childElementCount;
  const callW = ST.narrow || !calls ? 0 : Math.min(230, W * 0.3);   // 没有标注卡时星图居中
  ST.callW = callW;
  ST.cx = callW + (W - callW) / 2; ST.cy = H * 0.56;
  ST.R = Math.max(0, Math.min(((W - callW) / 2 - 24) / 1.16, (H * 0.40) / ST.tilt, H * 0.95));   // 外圈刻度和旋臂名字也要放得下
}
function drawStar(t) {
  const c = begin("lv-star");
  if (!c) return;
  const ctx = c.ctx, P = pal();
  starGeom();
  const { cx, cy, R, tilt } = ST;
  // 轨道和刻度
  ctx.lineWidth = 1;
  for (const [k, dash] of [[0.36, [2, 5]], [0.68, [2, 5]], [1.0, []], [1.08, []]]) {
    ctx.setLineDash(dash); ctx.strokeStyle = P.rule; ctx.globalAlpha = k === 1.08 ? 0.5 : 0.9;
    ctx.beginPath(); ctx.ellipse(cx, cy, R * k, R * k * tilt, 0, 0, Math.PI * 2); ctx.stroke();
  }
  ctx.setLineDash([]);
  ctx.strokeStyle = P.faint; ctx.globalAlpha = 0.45;
  ctx.beginPath();
  for (let i = 0; i < 72; i++) {
    const a = i * Math.PI / 36 + ST.rot, long = i % 6 === 0, r1 = R * 1.08, r2 = R * (long ? 1.14 : 1.11);
    ctx.moveTo(cx + r1 * Math.cos(a), cy + r1 * Math.sin(a) * tilt); ctx.lineTo(cx + r2 * Math.cos(a), cy + r2 * Math.sin(a) * tilt);
  }
  ctx.stroke();
  // 中心：中枢的光
  const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, R * 0.22);
  g.addColorStop(0, P.hot); g.addColorStop(1, "transparent");
  ctx.globalAlpha = 0.16 + (motionOn() ? 0.05 * Math.sin(t / 900) : 0); ctx.fillStyle = g;
  ctx.beginPath(); ctx.ellipse(cx, cy, R * 0.22, R * 0.22 * tilt * 1.6, 0, 0, Math.PI * 2); ctx.fill();
  // 旋臂：每台一条从中心转出去的曲线
  const hs = liveHosts();
  hs.forEach((h, k) => {
    const base = armAngle(k, hs.length);
    ctx.strokeStyle = hostColor(h); ctx.lineWidth = 1.2; ctx.globalAlpha = 0.32;
    ctx.beginPath();
    for (let i = 0; i <= 50; i++) { const q = project({ base, t: i / 50, dr: 0, dth: 0, h: 0 }); i ? ctx.lineTo(q.sx, q.sy0) : ctx.moveTo(q.sx, q.sy0); }
    ctx.stroke();
  });
  // 点：从后往前画
  const drawn = ST.pts.map((p) => ({ p, ...project(p) })).sort((a, b) => a.depth - b.depth);
  const nowMs = Date.now();
  for (const d of drawn) {
    const p = d.p, col = hostColor(p.host), fade = 0.45 + 0.55 * (d.depth + 1.2) / 2.4;
    ctx.globalAlpha = (p.kind === "repo" ? 0.28 : 0.5) * fade; ctx.strokeStyle = col; ctx.lineWidth = 1;
    ctx.beginPath(); ctx.moveTo(d.sx, d.sy0); ctx.lineTo(d.sx, d.sy); ctx.stroke();
    ctx.globalAlpha = (p.kind === "repo" ? (p.dirty ? 0.85 : 0.6) : 1) * fade;
    ctx.fillStyle = p.ended ? P.faint : col;
    ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size * (ST.narrow ? 0.85 : 1), 0, Math.PI * 2); ctx.fill();
    if (p.run && (p.kind === "job" || p.kind === "proc")) {   // 在跑的：红圈，刚动过的再加一圈扩散
      ctx.globalAlpha = fade; ctx.strokeStyle = P.hot; ctx.lineWidth = 1.4;
      ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size + 3.5, 0, Math.PI * 2); ctx.stroke();
      const age = (nowMs - (p.pulse || 0)) / 1000;
      if (age < 6 && motionOn()) { ctx.globalAlpha = (1 - age / 6) * 0.8; ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size + 4 + age * 6, 0, Math.PI * 2); ctx.stroke(); }
    } else if (p.queued) {
      ctx.globalAlpha = fade; ctx.strokeStyle = col; ctx.setLineDash([2, 2]); ctx.lineWidth = 1;
      ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size + 3, 0, Math.PI * 2); ctx.stroke(); ctx.setLineDash([]);
    } else if (p.kind === "machine") {
      ctx.globalAlpha = fade; ctx.strokeStyle = col; ctx.lineWidth = 1.2;
      ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size + 3, 0, Math.PI * 2); ctx.stroke();
    }
    if (ST.hover && ST.hover.p === p) { ctx.globalAlpha = 1; ctx.strokeStyle = P.ink; ctx.lineWidth = 1.5; ctx.beginPath(); ctx.arc(d.sx, d.sy, p.size + 6, 0, Math.PI * 2); ctx.stroke(); }
  }
  ST.drawn = drawn;
  // 旋臂的名字：写在臂的末端外侧（沿着从中心出来的方向再推一点）
  ctx.globalAlpha = 1; ctx.font = `700 ${ST.narrow ? 12 : 13.5}px ${P.body}`; ctx.textBaseline = "middle";
  hs.forEach((h, k) => {
    const tip = project({ base: armAngle(k, hs.length), t: 1, dr: 0, dth: 0, h: 0 });
    const dx = tip.sx - cx, dy = (tip.sy0 - cy) / tilt, len = Math.hypot(dx, dy) || 1;
    const tw = ctx.measureText(h).width;
    let x = tip.sx + dx / len * 12;
    const left = dx < -8 ? x - tw : dx > 8 ? x : x - tw / 2;   // 不压到左边的标注卡、不出右边界
    x += Math.max(0, ST.callW + 6 - left) - Math.max(0, left + tw - (ST.W - 4));
    ctx.fillStyle = P.ink; ctx.textAlign = dx < -8 ? "right" : dx > 8 ? "left" : "center";
    ctx.fillText(h, x, tip.sy0 + dy / len * 12 * tilt + (Math.abs(dx) <= 8 ? (dy < 0 ? -8 : 8) : 0));
  });
  // 标注卡到点的连线
  if (!ST.narrow) {
    const box = S.root.querySelector("#lv-calls");
    ctx.lineWidth = 1;
    for (const el of box.children) {
      const d = drawn.find((x) => x.p.id === el.dataset.id);
      if (!d) continue;
      const y0 = el.offsetTop + el.offsetHeight / 2, x0 = el.offsetLeft + el.offsetWidth;
      ctx.globalAlpha = 0.55; ctx.strokeStyle = hostColor(d.p.host);
      ctx.beginPath(); ctx.moveTo(x0, y0); ctx.lineTo(x0 + 18, y0); ctx.lineTo(d.sx, d.sy); ctx.stroke();
    }
  }
  ctx.globalAlpha = 1;
}
function renderCalls() {   // 星图左边的标注卡：在跑的长任务优先，其次最忙的机器；最多 3 张
  const box = S.root.querySelector("#lv-calls");
  const jobs = ST.pts.filter((p) => p.kind === "job" && (p.run || p.queued)).sort((a, b) => (b.run - a.run) || (b.pulse - a.pulse));
  const machines = ST.pts.filter((p) => p.kind === "machine" && p.run).sort((a, b) => b.h - a.h);
  const pick = [...jobs, ...machines].slice(0, 3);
  const html = pick.map((p, i) => {
    const j = p.job, pr = j?.progress || {};
    const head = p.kind === "job" ? `长任务 · ${esc(p.host)}` : `机器${p.host === S.hub ? " · 中枢" : ""}`;
    const sub = p.kind === "job" ? (p.queued ? `排队第 ${j.position} 位 · ${esc(j.waiting || "等 GPU")}` : `${pr.pct != null ? pr.pct.toFixed(0) + "%" : "在跑"}${pr.eta != null ? " · 剩 " + dur(pr.eta) : ""}${j.gpu != null ? " · GPU " + esc(j.gpu) : ""}`) : esc(p.info);
    return `<div class="call" data-id="${esc(p.id)}" data-h="${esc(p.host)}" data-node="run" data-node-id="${esc(p.id)}" data-pulse="${p.pulse || ""}"><div class="call-k"><span>${head}</span><span class="mono">${i + 1}/${pick.length}</span></div>
      <b>${esc(p.name)}</b><div class="small muted">${sub}</div></div>`;
  }).join("");
  if (box.dataset.html !== html) { box.innerHTML = html; box.dataset.html = html; }
}
function starProvider() {   // 给蜘蛛：星图上每个点在视口里的位置；在跑的长任务、在线的机器是目的地
  if (!S.active || !ST.drawn.length) return [];
  const cv = S.root?.querySelector("#lv-star");
  if (!cv || !cv.isConnected) return [];
  const r = cv.getBoundingClientRect();
  if (r.bottom < 0 || r.top > innerHeight) return [];
  return ST.drawn.filter((d) => d.p.kind !== "repo" || d.depth > 0.2).map((d) => ({ id: d.p.id, x: r.left + d.sx, y: r.top + d.sy, run: !!d.p.run, pulse: d.p.pulse || 0 }));
}
function nearest(ev) {
  const r = ev.currentTarget.getBoundingClientRect(), x = ev.clientX - r.left, y = ev.clientY - r.top;
  let best = null, bd = 14 * 14;
  for (const d of ST.drawn) { const dd = (d.sx - x) ** 2 + (d.sy - y) ** 2; if (dd < bd) { bd = dd; best = d; } }
  return best;
}
function starDown(ev) { ST.drag = { x: ev.clientX, rot: ST.rot, moved: false }; ev.currentTarget.setPointerCapture?.(ev.pointerId); }
function starMove(ev) {
  if (ST.drag) {
    const dx = ev.clientX - ST.drag.x;
    if (Math.abs(dx) > 3) ST.drag.moved = true;
    ST.rot = ST.drag.rot + dx * 0.008;
    if (!S.raf) drawAll();
    return;
  }
  const hv = nearest(ev);
  if ((hv?.p || null) !== (ST.hover?.p || null)) { ST.hover = hv; ev.currentTarget.style.cursor = hv ? "pointer" : ""; if (!S.raf) drawAll(); }
}
function starUp(ev) {
  const dr = ST.drag; ST.drag = null;
  if (!dr || dr.moved) return;
  const hit = nearest(ev), tip = S.root.querySelector("#lv-tip");
  if (!hit) { tip.hidden = true; return; }
  const p = hit.p;
  tip.innerHTML = `<div class="call-k"><span>${{ machine: "机器", repo: "仓库", job: "长任务", proc: "GPU 进程" }[p.kind]} · ${esc(p.host)}</span></div><b>${esc(p.name)}</b><div class="small muted">${esc(p.info)}</div>`
    + (p.kind === "job" ? `<button type="button" class="link small" data-lv-log="${esc(p.job.id)}" data-host="${esc(p.host)}" data-name="${esc(p.name)}">看日志</button>` : "");
  tip.dataset.h = p.host;
  tip.hidden = false;
  const w = tip.offsetWidth, h = tip.offsetHeight;
  tip.style.left = Math.max(4, Math.min(ST.W - w - 4, hit.sx + 12)) + "px";
  tip.style.top = Math.max(4, Math.min(ST.H - h - 4, hit.sy - h - 10)) + "px";
  window.Spider?.poke(p.id);
}

// ---------- 频谱：每台一组柱子，一根柱子 = 一次采样，柱子由小方格堆成 ----------
function drawSpec(t) {
  const c = begin("lv-spectrum");
  if (!c) return;
  const ctx = c.ctx, P = pal(), hs = liveHosts(), N = 24, gap = 14;
  if (!hs.length) return;
  const columns = Math.min(hs.length, specColumns(c.w));
  const gw = (c.w - gap * (columns - 1)) / columns, colW = gw / N, cell = 3, step = 4;
  const cells = Math.floor((150 - 24) / step);
  ctx.font = `11px ${P.body}`; ctx.textAlign = "center"; ctx.textBaseline = "alphabetic";
  hs.forEach((h, k) => {
    const x0 = k % columns * (gw + gap), base = Math.floor(k / columns) * 150 + 130;
    const hist = (S.nodes[h]?.hist || []).slice(-N), col = hostColor(h);
    ctx.globalAlpha = 1; ctx.strokeStyle = P.rule; ctx.lineWidth = 1;
    ctx.beginPath(); ctx.moveTo(x0, base + 0.5); ctx.lineTo(x0 + gw, base + 0.5); ctx.stroke();
    hist.forEach((row, j) => {
      const v = Math.min(100, busyOf(row)), x = x0 + (N - hist.length + j) * colW + colW * 0.15, w = Math.max(1.5, colW * 0.7);
      let n = Math.round(v / 100 * cells);
      const last = j === hist.length - 1, age = (Date.now() - row.ts * 1000 - S.offset * 1000) / 1000;
      if (last && motionOn() && age < 0.6) n = Math.round(n * Math.min(1, 0.3 + age / 0.6 * 0.7));   // 新柱子"跳"上来
      for (let i = 0; i < n; i++) {
        ctx.globalAlpha = (0.3 + 0.7 * (j + 1) / hist.length) * (i === n - 1 ? 1 : 0.75);
        ctx.fillStyle = sev(v) === "crit" && i >= cells * 0.95 - 1 ? P.hot : col;
        ctx.fillRect(x, base - 2 - i * step - cell, w, cell);
      }
    });
    ctx.globalAlpha = 1; ctx.fillStyle = P.muted;
    ctx.fillText(h, x0 + gw / 2, base + 16, gw);
  });
}

// ---------- 03 负载流：最近 10 分钟，每台一条带子 ----------
function drawFlow(t) {
  const c = begin("lv-flow");
  if (!c) return;
  const ctx = c.ctx, P = pal(), hs = liveHosts(), labelW = ST.narrow ? 92 : 150, right = 10, top = 6, axis = 22;
  if (!hs.length) return;
  const laneH = (c.h - top - axis) / hs.length, t1 = now(), t0 = t1 - HISTORY;
  const X = (ts) => labelW + (ts - t0) / HISTORY * (c.w - labelW - right);
  // 时间刻度：每 2 分钟一条
  ctx.font = `11px ${P.mono}`; ctx.textAlign = "center"; ctx.textBaseline = "alphabetic"; ctx.lineWidth = 1;
  for (let m = 10; m >= 0; m -= 2) {
    const x = X(t1 - m * 60);
    ctx.globalAlpha = 0.7; ctx.strokeStyle = P.soft; ctx.beginPath(); ctx.moveTo(x, top); ctx.lineTo(x, c.h - axis + 2); ctx.stroke();
    ctx.globalAlpha = 1; ctx.fillStyle = P.faint; ctx.fillText(m ? `-${m} 分` : "现在", x, c.h - 5);
  }
  const evs = [...S.events, ...S.alertEvents].filter((e) => e.ts >= t0 && e.host);
  hs.forEach((h, i) => {
    const y = top + laneH * (i + 0.5), col = hostColor(h), n = S.nodes[h] || {}, hist = (n.hist || []).filter((r) => r.ts >= t0 - 10);
    const k = laneH * 0.4 / 100;
    // 名字和当前值
    ctx.globalAlpha = 1; ctx.textAlign = "left"; ctx.textBaseline = "middle";
    ctx.fillStyle = col; ctx.beginPath(); ctx.arc(5, y, 3.5, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = P.ink2; ctx.font = `13px ${P.body}`; ctx.fillText(h, 14, y, labelW - 59);
    const cur = hist.length ? busyOf(hist[hist.length - 1]) : null;
    ctx.textAlign = "right"; ctx.font = `12px ${P.mono}`; ctx.fillStyle = cur == null ? P.faint : P.muted;
    ctx.fillText(n.state === "online" && cur != null ? Math.round(cur) + "%" : "—", labelW - 10, y);
    // 基线
    ctx.strokeStyle = P.soft; ctx.globalAlpha = 1; ctx.beginPath(); ctx.moveTo(labelW, y + 0.5); ctx.lineTo(c.w - right, y + 0.5); ctx.stroke();
    // 带子
    if (hist.length > 1) {
      const pts = hist.map((r) => [X(Math.max(t0, r.ts)), Math.min(100, busyOf(r))]);
      ctx.beginPath();
      pts.forEach(([x, v], j) => (j ? ctx.lineTo(x, y - Math.max(0.8, v * k)) : ctx.moveTo(x, y - Math.max(0.8, v * k))));
      for (let j = pts.length - 1; j >= 0; j--) ctx.lineTo(pts[j][0], y + Math.max(0.8, pts[j][1] * k));
      ctx.closePath(); ctx.fillStyle = col; ctx.globalAlpha = 0.2; ctx.fill();
      ctx.globalAlpha = 0.55; ctx.strokeStyle = col; ctx.lineWidth = 1; ctx.stroke();
    }
    // 事件点
    for (const e of evs) {
      if (e.host !== h) continue;
      const x = X(e.ts), age = t1 - e.ts, lc = levelColor(e.level) || col;
      ctx.globalAlpha = 1; ctx.fillStyle = lc;
      ctx.beginPath(); ctx.arc(x, y, age < 20 ? 4.2 : 3, 0, Math.PI * 2); ctx.fill();
      if (age < 20) { ctx.globalAlpha = 1 - age / 20; ctx.strokeStyle = lc; ctx.lineWidth = 1.2; ctx.beginPath(); ctx.arc(x, y, 7 + age * 0.4, 0, Math.PI * 2); ctx.stroke(); }
    }
  });
  // 现在
  const xn = X(t1);
  ctx.globalAlpha = 0.18; ctx.fillStyle = P.hot; ctx.fillRect(xn - 6, top, 6, c.h - top - axis);
  ctx.globalAlpha = 1; ctx.strokeStyle = P.hot; ctx.lineWidth = 1.5; ctx.beginPath(); ctx.moveTo(xn, top); ctx.lineTo(xn, c.h - axis + 2); ctx.stroke();
}

// ---------- 04 告警观察：最严重的一条，右边一团按级别着色的光；底下一行是其余的 ----------
function topAlerts() {
  if (!SD()) return null;
  return (SD().alerts || []).filter((a) => (a.level === "crit" || a.level === "warn") && !alertHidden(a)).sort((a, b) => LEVEL[a.level] - LEVEL[b.level]);
}
function renderWatch() {
  const list = topAlerts(), box = S.root.querySelector("#lv-watch"), lg = S.root.querySelector("#lv-watch-legend"), tk = S.root.querySelector("#lv-alerts");
  if (!list) { box.innerHTML = `<div class="muted small">正在读取告警…</div>`; lg.innerHTML = ""; tk.innerHTML = ""; return; }
  const crit = list.filter((a) => a.level === "crit").length, warn = list.length - crit, hosts = new Set(list.map((a) => a.where).filter(Boolean)).size;
  const a = list[0];
  const html = a ? `<div class="watch-k">${a.level === "crit" ? "严重" : "注意"} <span class="mono">01</span></div>
      <h4 class="watch-title" data-node="${a.level === "crit" ? "run" : ""}">${esc(a.title)}</h4>
      <div class="small muted">${esc(a.where || "")}${a.detail ? " · " + esc(a.detail).slice(0, 120) : ""}</div>
      <button type="button" class="link small watch-go" data-go="overview">去「今天」页处理 ↗</button>`
    : `<div class="watch-k ok">一切正常</div><h4 class="watch-title">没有需要处理的告警</h4><div class="small muted">新的严重告警会先出现在这里和事件流里。</div>`;
  if (box.dataset.html !== html) { box.innerHTML = html; box.dataset.html = html; }
  lg.innerHTML = `<span><i class="ring crit"></i>严重 ${crit}</span><span><i class="ring warn"></i>注意 ${warn}</span><span class="mono">涉及 ${hosts} 台</span>`;
  const th = list.slice(0, 8).map((x, i) => `<li data-level="${x.level}"><span class="mono">${String(i + 1).padStart(2, "0")}</span>${esc(x.title)}</li>`).join("") || `<li class="muted">没有</li>`;
  if (tk.dataset.html !== th) { tk.innerHTML = th; tk.dataset.html = th; }
  ST.watchLevel = a ? a.level : "ok";
}
function drawGlow(t) {
  const c = begin("lv-glow");
  if (!c) return;
  const ctx = c.ctx, P = pal(), col = { crit: P.hot, warn: P.warn }[ST.watchLevel] || P.ok;
  const cx = Math.min(c.w * 0.32, 220), cy = c.h * 0.52, br = Math.min(70, c.h * 0.36) * (motionOn() ? 1 + 0.06 * Math.sin(t / 700) : 1);
  ctx.lineWidth = 1; ctx.strokeStyle = col;
  for (const [rx, ry, al] of [[Math.min(c.w * 0.3, 170), 72, 0.28], [Math.min(c.w * 0.16, 92), 38, 0.4]]) {
    ctx.globalAlpha = al; ctx.beginPath(); ctx.ellipse(cx + rx * 0.12, cy + 10, rx, ry, 0, 0, Math.PI * 2); ctx.stroke();
  }
  const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, br);
  g.addColorStop(0, col); g.addColorStop(0.35, col); g.addColorStop(1, "transparent");
  ctx.globalAlpha = 0.42; ctx.fillStyle = g; ctx.beginPath(); ctx.arc(cx, cy, br, 0, Math.PI * 2); ctx.fill();
  ctx.globalAlpha = 1; ctx.fillStyle = col; ctx.beginPath(); ctx.arc(cx, cy, 3.5, 0, Math.PI * 2); ctx.fill();
}

function nodeText(h) {
  const n = S.nodes[h] || {}, l = n.last || {}, gp = l.gpus || [];
  const gpuMax = gp.length ? Math.max(...gp.map((x) => x.util || 0)) : null;   // 最忙的那块：两块卡一块满载一块空闲时，平均数会骗人
  return { n, l, gp, gpuMax };
}
function stateWord(n) {
  if (!n.state || n.state === "idle") return n.route === "off" ? "未接入" : "未连接";
  if (n.state === "connecting") return "连接中…";
  if (n.state === "offline") return `离线 ${span(now() - (n.since || now()))}`;
  return "在线";
}

// ---------- 机器明细（星图和负载流的文字版，读屏和复制数字用） ----------
function renderTable() {
  const box = S.root.querySelector("#lv-table"), hosts = liveHosts();
  if (!hosts.length) { box.innerHTML = S.error ? `<div class="empty">${esc(S.error)}</div>` : ""; return; }
  const rows = hosts.map((h) => {
    const { n, l, gp } = nodeText(h), online = n.state === "online";
    const cls = n.state === "offline" ? "crit" : online ? "ok" : n.state === "connecting" ? "run" : "idle";
    const g = gp.map((x) => pct(x.util)).join(" / ") || "—";
    const td = (v, c = "") => `<td class="r ${c}">${online ? v : "—"}</td>`;
    return `<tr class="${online ? "" : "dim"}"><td class="nowrap"><b>${esc(h)}</b>${h === S.hub ? ` <span class="muted small">中枢</span>` : ""}</td>
      <td>${pill(cls, stateWord(n))}${n.state === "offline" && n.error ? `<div class="small muted lv-err">${esc(n.error)}</div>` : ""}</td>
      ${td(pct(l.cpu_pct), sev(l.cpu_pct))}${td(pct(l.mem_pct), sev(l.mem_pct))}${td(g)}
      ${td(l.load ? l.load.map((x) => x.toFixed(1)).join(" / ") : "—")}
      ${td(`${rate(l.net_rx)} / ${rate(l.net_tx)}`)}${td(l.disk_read == null && l.disk_write == null ? "—" : `${rate(l.disk_read)} / ${rate(l.disk_write)}`)}
      <td class="r muted">${n.at ? span(now() - n.at) + "前" : "—"}</td></tr>`;
  }).join("");
  box.innerHTML = table(`<th>机器</th><th>状态</th><th class="r">CPU</th><th class="r">内存</th><th class="r">GPU</th><th class="r">负载 1/5/15</th>
    <th class="r">网络 收 / 发</th><th class="r">磁盘 读 / 写</th><th class="r">更新</th>`, rows);
}

// ---------- 事件流 ----------
function syncAlerts() {
  if (!SD()) return;
  const list = (SD().alerts || []).filter((a) => (a.level === "crit" || a.level === "warn") && !alertHidden(a));
  const t = now();
  if (S.alertsSeen === null) {   // 第一次：严重的逐条列出，"注意"级的合成一条
    S.alertsSeen = new Set(list.map(alertKey));
    for (const a of list.filter((x) => x.level === "crit")) S.alertEvents.push({ ts: t, level: "crit", host: a.where, text: `告警：${a.title}${a.where ? `（${a.where}）` : ""}`, kind: "alert" });
    const w = list.filter((x) => x.level === "warn").length;
    if (w) S.alertEvents.push({ ts: t, level: "warn", text: `另有 ${w} 条注意，在「今天」看`, kind: "alert" });
    return;
  }
  for (const a of list) {
    const k = alertKey(a);
    if (S.alertsSeen.has(k)) continue;
    S.alertsSeen.add(k);
    S.alertEvents.push({ ts: t, level: a.level, host: a.where, text: `告警：${a.title}${a.where ? `（${a.where}）` : ""}`, kind: "alert" });
  }
}
function renderTicker() {
  syncAlerts();
  const box = S.root.querySelector("#lv-events");
  const all = [...S.events, ...S.alertEvents].sort((a, b) => b.ts - a.ts).slice(0, 120);
  const sig = all.map((e) => e.seq ?? e.ts).join(",");
  if (box.dataset.sig === sig) return;
  const fresh = box.dataset.sig ? new Set(box.dataset.sig.split(",")) : null;
  box.dataset.sig = sig;
  box.innerHTML = all.length ? all.map((e, i) => {   // 圆点是机器的识别色；最新一条是蜘蛛要去看的"运行节点"
    const key = String(e.seq ?? e.ts);
    return `<li class="lv-ev${fresh && !fresh.has(key) ? " new" : ""}" data-level="${e.level || "info"}" data-node="${i === 0 ? "run" : ""}" data-node-id="ev:${esc(key)}" data-pulse="${Math.round(e.ts * 1000)}">
      <i class="hdot" data-h="${esc(e.host || "")}" aria-hidden="true"></i><time datetime="${new Date(e.ts * 1000).toISOString()}">${clock(e.ts)}</time>
      <span class="lv-text">${e.kind === "alert" ? `<span class="lv-tag">告警</span>` : ""}${esc(e.kind === "alert" ? e.text.replace(/^告警：/, "") : e.text)}</span></li>`;
  }).join("") : `<li class="lv-ev empty">还没有事件。</li>`;
}

// ---------- GPU ----------
function procsFor(h, idx) {
  const d = S.jobs?.hosts?.[h];
  if (!d) return null;
  const jobs = Object.fromEntries((d.jobs || []).map((j) => [j.id, j]));
  const procs = (d.procs || []).filter((p) => p.gpu === idx).map((p) => ({ ...p, jobObj: p.job ? jobs[p.job] : null }));
  const pinned = (d.jobs || []).filter((j) => j.state === "running" && j.gpu && String(j.gpu).split(",").includes(String(idx)) && !procs.some((p) => p.job === j.id));
  return { procs, pinned, other: d.other_procs || 0 };
}
function sparkline(hist, i, key) {
  const W = 240, H = 40;
  if (!hist.length) return `<svg class="lv-spark" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true"></svg>`;
  const t1 = hist[hist.length - 1].ts, t0 = t1 - HISTORY;
  const pts = hist.filter((p) => p[key]?.[i] != null).map((p) => [((p.ts - t0) / HISTORY) * W, H - 1 - (Math.min(100, p[key][i]) / 100) * (H - 2)]);
  if (!pts.length) return `<svg class="lv-spark" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true"></svg>`;
  const line = pts.map((p, j) => `${j ? "L" : "M"}${p[0].toFixed(1)} ${p[1].toFixed(1)}`).join("");
  const area = `${line}L${pts[pts.length - 1][0].toFixed(1)} ${H}L${pts[0][0].toFixed(1)} ${H}Z`;
  return `<svg class="lv-spark" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true">
    <line x1="0" y1="${H - 0.5}" x2="${W}" y2="${H - 0.5}" class="lv-axis"/><line x1="0" y1="${(H / 2).toFixed(1)}" x2="${W}" y2="${(H / 2).toFixed(1)}" class="lv-grid"/>
    <path d="${area}" class="lv-area"/><path d="${line}" class="lv-line"/><line class="lv-cross" x1="0" x2="0" y1="0" y2="${H}"/></svg>`;
}
function renderGpus() {
  const box = S.root.querySelector("#lv-gpus");
  const cards = [];
  for (const h of liveHosts()) {
    const n = S.nodes[h] || {}, l = n.last || {}, online = n.state === "online";
    const known = (l.gpus && l.gpus.length ? l.gpus : (S.jobs?.hosts?.[h]?.gpus || []));
    for (const gpu of known) {
      const i = gpu.index, memPct = gpu.mem_used != null && gpu.mem_total ? (100 * gpu.mem_used) / gpu.mem_total : null;
      const pr = procsFor(h, i);
      let who = `<span class="muted">${S.jobs ? "没有计算进程" : "正在读取进程…"}</span>`;
      if (pr && (pr.procs.length || pr.pinned.length)) {
        who = [...pr.pinned.map((j) => `<div>${pill("run", "长任务")} <b>${esc(j.name)}</b> <span class="muted small">指定了这块卡</span></div>`),
          ...pr.procs.map((p) => p.jobObj
            ? `<div>${pill("run", "长任务")} <b>${esc(p.jobObj.name)}</b> <span class="muted small">${p.mem != null ? gb(p.mem) + " GB · " : ""}${p.jobObj.progress?.pct != null ? p.jobObj.progress.pct.toFixed(0) + "%" : "在跑"}</span></div>`
            : `<div><span class="mono">${esc(p.name || "?")}</span> <span class="muted small">pid ${p.pid}${p.mem != null ? ` · ${gb(p.mem)} GB` : ""}${p.elapsed != null ? ` · 已运行 ${span(p.elapsed)}` : ""}</span></div>`)].join("");
      } else if (pr && pr.other) who = `<span class="muted">没有计算进程（另有 ${pr.other} 个桌面程序在用显卡）</span>`;
      const inUse = !!(pr && (pr.procs.length || pr.pinned.length));
      cards.push(`<article class="card lv-gpu ${online ? "" : "dim"}" data-host="${esc(h)}" data-gpu="${i}" data-node="${online && inUse ? "run" : ""}" data-node-id="gpu:${esc(h)}:${i}" data-pulse="${online && n.at ? Math.round(n.at * 1000) : ""}">
        <h3><span><i class="hdot" style="--hc:${hostColor(h)}"></i> ${esc(h)} · GPU${i}</span>${online ? "" : pill(n.state === "offline" ? "crit" : "idle", stateWord(n))}</h3>
        <div class="muted small">${esc(gpu.name || "")}</div>
        <div class="lv-gnum"><b>${online ? pct(gpu.util) : "—"}</b><span class="muted small">占用 · 最近 10 分钟</span></div>
        <div class="lv-sparkbox" data-host="${esc(h)}" data-gpu="${i}">${sparkline(n.hist || [], gpu.index, "g")}<span class="lv-readout small"></span></div>
        <dl class="kv"><dt>显存</dt><dd><div class="meter ${sev(memPct)}"><i style="width:${(memPct || 0).toFixed(1)}%"></i></div>
          <span class="small muted">${gb(gpu.mem_used)} / ${gb(gpu.mem_total)} GB</span></dd>
          <dt>温度</dt><dd class="${gpu.temp >= 85 ? "warn" : ""}">${gpu.temp != null ? gpu.temp + " °C" : "—"}</dd>
          <dt>功耗</dt><dd>${gpu.power != null ? gpu.power.toFixed(0) + " W" : "—"}</dd>
          <dt>谁在用</dt><dd class="lv-who">${who}</dd></dl></article>`);
    }
  }
  const html = cards.length ? cards.join("") : `<div class="empty"><b class="empty-t">还没有 GPU 数据</b><p>各台连上以后，这里列出每块卡的占用、显存、温度和谁在用。</p>`
    + `<button type="button" class="btn" data-lv-goto="lv-table">看各台连没连上</button></div>`;   // 空状态：标题 + 一句 + 下一步（Astryx EmptyState，v11 第 5 批）
  if (S.gpuHtml !== html) { box.innerHTML = html; S.gpuHtml = html; if (S.hover) showHover(); }
}
function onSparkMove(e) {
  const sb = e.target.closest?.(".lv-sparkbox");
  if (!sb) return;
  const r = sb.getBoundingClientRect();
  S.hover = { host: sb.dataset.host, gpu: sb.dataset.gpu, fx: Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) };
  showHover();
}
function showHover() {   // 十字线和读数：鼠标停着不动、卡片每几秒重画一次也还在
  const hv = S.hover;
  const sb = S.root.querySelector(`.lv-sparkbox[data-host="${CSS.escape(hv.host)}"][data-gpu="${CSS.escape(hv.gpu)}"]`);
  if (!sb) return;
  const h = hv.host, i = Number(hv.gpu), hist = S.nodes[h]?.hist || [], fx = hv.fx;
  if (!hist.length) return;
  const t1 = hist[hist.length - 1].ts, t = t1 - HISTORY + fx * HISTORY;
  let best = null;
  for (const p of hist) if (p.g?.[i] != null && (!best || Math.abs(p.ts - t) < Math.abs(best.ts - t))) best = p;
  if (!best) return;
  const x = ((best.ts - (t1 - HISTORY)) / HISTORY) * 240;
  const cross = sb.querySelector(".lv-cross");
  cross.setAttribute("x1", x.toFixed(1)); cross.setAttribute("x2", x.toFixed(1));
  cross.classList.add("on");
  const ago = t1 - best.ts;
  const ro = sb.querySelector(".lv-readout");
  ro.textContent = `${ago < 3 ? "现在" : span(ago) + "前"} ${pct(best.g[i])}`;
  ro.classList.toggle("left", x > 120);   // 读数放在十字线的另一侧，不挡住它
}
function onSparkLeave(e) {
  const sb = e.target.closest?.(".lv-sparkbox");
  if (!sb || !sb.isConnected || sb.contains(e.relatedTarget)) return;   // 卡片重画时旧节点被移走也会触发 leave：不算
  S.hover = null;
  const cross = sb.querySelector(".lv-cross");
  if (cross) cross.classList.remove("on");
  const ro = sb.querySelector(".lv-readout");
  if (ro) ro.textContent = "";
}

// ---------- 任务 ----------
async function loadJobs(force) {
  if (S.jobsBusy) { if (force) S.jobsAgain = true; return; }
  S.jobsBusy = true;
  try {
    const j = await get("/api/jobs" + (force ? "?force=1" : ""));
    if (j.ok) { S.jobs = j; S.jobsSeq = j.seq; }
  } catch (e) { /* 网络问题：保留上一次的 */ }
  finally { S.jobsBusy = false; }
  if (S.root?.isConnected) { renderJobs(); renderGpus(); fillHostOptions(); }
  if (S.jobsAgain) { S.jobsAgain = false; loadJobs(true); }
}
const STATE = { queued: ["排队", "idle"], running: ["在跑", "run"], finished: ["完成", "ok"], failed: ["失败", "crit"], stopped: ["已停止", "warn"], cancelled: ["已取消", "idle"] };
const ORDER = { running: 0, queued: 1 };
const envLabel = (v) => (/[\\/]/.test(v) ? v.split(/[\\/]/).filter(Boolean).pop() : v);
function shortSpec(spec) {   // "机器:很长的路径" → "机器:…\最后两级"（完整的放在 title 里）
  const i = spec.indexOf(":"), host = spec.slice(0, i), path = spec.slice(i + 1);
  const parts = path.split(/[\\/]/).filter(Boolean), sep = path.includes("\\") ? "\\" : "/";
  return path.length <= 24 || parts.length <= 2 ? spec : `${host}:…${sep}${parts.slice(-2).join(sep)}`;
}
function specChips(j) {   // submit 的参数：几块卡、conda、同步数据、回传
  const c = [];
  if (j.gpus != null) c.push(`<span class="chip">${j.gpus ? `GPU × ${j.gpus}` : "不用 GPU"}</span>`);
  if (j.env) c.push(`<span class="chip" title="conda 环境 ${esc(j.env)}">conda ${esc(envLabel(j.env))}</span>`);
  if (j.sync_in) c.push(`<span class="chip" title="开始前同步到这台（$KIT_JOB_DATA）：${esc(j.sync_in)}${j.data ? " → " + esc(j.data) : ""}">数据 ${esc(shortSpec(j.sync_in))}</span>`);
  if (j.sync_out) c.push(`<span class="chip" title="成功后把结果目录 $KIT_JOB_OUT 送到 ${esc(j.sync_out)}">回传 → ${esc(shortSpec(j.sync_out))}</span>`);
  return c.length ? `<div class="chips lv-spec">${c.join("")}</div>` : "";
}
function postText(j) {   // 结束后的收尾：回传结果（详情在 title 里）
  const ps = j.post;
  if (!ps) return "";
  if (ps.phase === "sync-out") return `<div class="small run">回传结果中…</div>`;
  const so = ps.sync_out;
  if (!so) return "";
  const [cls, word] = so.ok ? ["ok", "已回传"] : so.ok === false ? ["crit", "回传失败"] : ["muted", "没回传"];
  const brief = so.ok ? (so.msg || "").split("：").pop() : (so.msg || "");   // "送到 机器:路径：传了 2 个文件，2.9 KB" → 只留数量
  return `<div class="small ${cls} lv-post" title="${esc(so.msg || "")}">${word}${brief ? "：" + esc(brief.slice(0, 60)) : ""}</div>`;
}
const armed = (key) => S.arm && S.arm.key === key && Date.now() - S.arm.at < 6000;
function renderJobs() {
  const box = S.root?.querySelector("#lv-jobs");
  if (!box) return;
  if (!S.jobs) { box.innerHTML = `<div class="empty">正在读取各机器的长任务…</div>`; return; }
  const age = now() - (S.jobs.at || now());
  const all = [], errs = [];
  for (const h of S.jobs.order || []) {
    const d = S.jobs.hosts?.[h];
    if (!d) continue;
    if (d.error) errs.push(`<div class="small ${d.stale ? "muted" : "warn"}">${esc(h)}：读不到长任务（${esc(d.error.slice(0, 200))}）${d.stale ? "，下面是上一次的" : ""}</div>`);
    for (const j of d.jobs || []) all.push({ ...j, host: h });
  }
  all.sort((a, b) => (ORDER[a.state] ?? 2) - (ORDER[b.state] ?? 2) || (a.state === "queued" ? (a.position || 0) - (b.position || 0) : 0)
    || (b.started || b.ended || 0) - (a.started || a.ended || 0));
  const rows = all.slice(0, 50).map((j) => {
    const [word, cls] = STATE[j.state] || [j.state, "idle"];
    const run = j.state === "running", q = j.state === "queued", p = j.progress || {};
    const rt = run ? (j.runtime || 0) + age : q ? (j.waited || 0) + age : j.runtime;
    const eta = run && p.eta != null && !j.phase ? Math.max(0, p.eta - age) : null;
    let prog = q ? `<span class="small muted">${esc(j.waiting || "等空闲的 GPU")}</span>`
      : run && j.phase === "sync-in" ? `<span class="small run">同步数据中…</span><div class="small muted path">${esc(j.phase_msg || "")}</div>`
      : p.pct != null
        ? `<div class="meter"><i style="width:${Math.min(100, p.pct).toFixed(1)}%"></i></div><span class="small">${p.pct.toFixed(1)}%${p.cur != null && p.total ? ` · ${p.cur}/${p.total}` : ""}${p.rate ? ` · ${esc(p.rate)}` : ""}</span>`
        : p.cur != null ? `<span class="small">第 ${p.cur} 次${p.src === "iter" ? "迭代" : ""}</span>` : `<span class="muted small">—</span>`;
    prog += postText(j);
    const code = (j.state === "failed" || j.state === "stopped") && j.code != null ? `<div class="small muted">退出码 ${j.code}</div>` : "";
    const gpu = q ? `要 ${j.gpus} 块 GPU` : j.gpu != null ? `GPU ${esc(j.gpu)}` : "";
    const k = `${j.host}|${j.id}`;
    const acts = [
      q ? "" : `<button type="button" class="link" data-lv-log="${esc(j.id)}" data-host="${esc(j.host)}" data-name="${esc(j.name || "")}">日志</button>`,
      run || q ? `<button type="button" class="link ${armed("stop|" + k) ? "crit" : ""}" data-lv-stop="${esc(j.id)}" data-host="${esc(j.host)}">${armed("stop|" + k) ? (q ? "确认取消？" : "确认停止？") : q ? "取消" : "停止"}</button>` : "",
      !run && !q ? `<button type="button" class="link ${armed("rerun|" + k) ? "crit" : ""}" data-lv-rerun="${esc(j.id)}" data-host="${esc(j.host)}" title="同样的参数再来一次${j.gpus != null ? "（排队）" : "（马上开始）"}">${armed("rerun|" + k) ? "确认重跑？" : "重跑"}</button>` : "",
    ].filter(Boolean).join(" ");
    return `<tr class="${run || q ? "" : "dim"}" data-node="${run ? "run" : ""}" data-node-id="j:${esc(j.host)}:${esc(j.id)}" data-pulse="${S.jobPulse[j.host + "|" + j.id] || ""}"><td class="lv-c-state">${q ? pill("idle", `排队 #${j.position}`) : pill(cls, word)}${code}</td>
      <td class="lv-task"><b>${esc(j.name || j.id)}</b><div class="path muted lv-cmd" title="${esc(j.cmd || "")}">${esc(j.cmd || "")}</div>${specChips(j)}</td>
      <td class="lv-c-host"><span class="host-chip">${esc(j.host)}</span>${gpu ? ` <span class="small muted">${gpu}</span>` : ""}</td>
      <td class="lv-prog">${prog}</td><td class="r lv-c-rt" data-label="${q ? "已等" : "已运行"}">${q ? `<span class="small muted lv-wait">已等</span> ` : ""}${dur(rt)}</td>
      <td class="r lv-c-eta" data-label="预计剩余">${eta != null ? dur(eta) : "—"}</td>
      <td class="lv-lastline"><span class="path" title="${esc(j.last || "")}">${esc((j.last || "").slice(0, 160))}</span></td>
      <td class="nowrap lv-c-act">${acts}</td></tr>`;
  }).join("");
  const head = `<th>状态</th><th>长任务</th><th>机器</th><th>进度</th><th class="r">已运行</th><th class="r">预计剩余</th><th>日志最后一行</th><th></th>`;
  const nq = all.filter((j) => j.state === "queued").length;
  box.innerHTML = (rows ? `<div class="tbl-wrap"><table class="t lv-jobtable"><thead><tr>${head}</tr></thead><tbody>${rows}</tbody></table></div>` : `<div class="empty"><b class="empty-t">现在没有长任务</b><p>点上面的「排队提交」，或者用表单马上启动一个。</p></div>`)
    + errs.join("") + `<div class="small muted lv-jobs-at">${nq ? `排队 ${nq} 个，显卡空了按顺序开始。` : ""}${span(age)}前更新</div>`;
}
function onClick(e) {
  const sc = e.target.closest("[data-lv-scan]");
  if (sc) { S.scanIdx += Number(sc.dataset.lvScan); S.scanChanged = true; renderScan(); return; }
  const gt = e.target.closest("[data-lv-goto]");
  if (gt) { S.root.querySelector("#" + gt.dataset.lvGoto)?.scrollIntoView({ block: "start", behavior: motionOn() ? "smooth" : "auto" }); return; }
  const lg = e.target.closest("[data-lv-log]");
  if (lg) { openLog(lg.dataset.host, lg.dataset.lvLog, lg.dataset.name); return; }
  const st = e.target.closest("[data-lv-stop]"), rr = e.target.closest("[data-lv-rerun]");
  if (st || rr) {   // 停止 / 取消 / 重跑：点两下（6 秒内）才执行
    const b = st || rr, host = b.dataset.host, id = st ? b.dataset.lvStop : b.dataset.lvRerun, key = `${st ? "stop" : "rerun"}|${host}|${id}`;
    if (!armed(key)) { S.arm = { key, at: Date.now() }; renderJobs(); return; }
    S.arm = null;
    if (st) stopJob(host, id); else rerunJob(host, id);
    return;
  }
  if (e.target.closest("[data-lv-run]")) { runDialog({}); return; }
  if (e.target.closest("[data-lv-notify]")) { toggleNotify(); return; }
  if (e.target.closest("[data-lv-log-close]")) { S.log = null; clearTimeout(S.logTimer); S.root.querySelector("#lv-log").dataset.key = ""; renderLog(); return; }
  if (e.target.closest("[data-lv-log-refresh]")) { if (S.log) fetchLog(); }
}
async function rerunJob(host, id) {
  try {
    const r = await post("/api/jobs/rerun", { host, id });
    const j = r.job || {};
    toast(j.state === "queued" ? `已重新提交「${j.name}」，排队第 ${j.position} 位` : j.state === "running" ? `已重跑「${j.name}」` : `「${j.name}」一启动就结束了，看日志`);
  } catch (e) { toast("没重跑起来：" + e.message); }
  loadJobs(true);
}
async function stopJob(host, id) {
  try { const r = await post("/api/jobs/stop", { host, id }); toast(r.result?.msg || "已停止"); }
  catch (e) { toast("没停下来：" + e.message); }
  loadJobs(true);
}

function openLog(host, id, name) {
  S.log = { host, id, name, lines: null, state: null, err: null, follow: true };
  renderLog();
  fetchLog();
  S.root.querySelector("#lv-log").scrollIntoView({ block: "nearest", behavior: REDUCED?.matches ? "auto" : "smooth" });
}
async function fetchLog() {
  const lg = S.log;
  if (!lg) return;
  clearTimeout(S.logTimer);
  try {
    const j = await get(`/api/jobs/log?host=${encodeURIComponent(lg.host)}&id=${encodeURIComponent(lg.id)}&n=300`);
    if (S.log !== lg) return;
    if (j.ok) { lg.lines = j.lines; lg.state = j.state; lg.err = null; } else lg.err = j.error;
  } catch (e) { lg.err = e.message; }
  if (S.log !== lg) return;
  renderLog();
  if (lg.state === "running" && S.active) S.logTimer = setTimeout(fetchLog, 4000);
}
function renderLog() {
  const box = S.root.querySelector("#lv-log");
  const lg = S.log;
  if (!lg) { box.innerHTML = ""; return; }
  const key = lg.host + "|" + lg.id;
  if (box.dataset.key !== key || !box.querySelector("pre")) {
    box.dataset.key = key;
    box.innerHTML = `<section class="lv-log" aria-label="长任务日志"><header><h3>日志 · ${esc(lg.name || lg.id)}</h3><span class="host-chip">${esc(lg.host)}</span>
      <span class="lv-log-state"></span><span class="grow"></span>
      <button type="button" class="link" data-lv-log-refresh>刷新</button><button type="button" class="link" data-lv-log-close>关闭</button></header>
      <div class="lv-log-err"></div><pre tabindex="0">正在读取…</pre></section>`;
  }
  const [word, cls] = STATE[lg.state] || ["", "idle"];
  box.querySelector(".lv-log-state").innerHTML = (lg.state ? pill(cls, word) : "") + (lg.state === "running" ? ` <span class="muted small">每 4 秒刷新</span>` : "");
  box.querySelector(".lv-log-err").innerHTML = lg.err ? `<div class="banner">${esc(lg.err)}</div>` : "";
  if (lg.lines) {
    const pre = box.querySelector("pre");
    const atBottom = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 24, top = pre.scrollTop;
    pre.textContent = lg.lines.join("\n") || "（还没有输出）";
    pre.scrollTop = atBottom ? pre.scrollHeight : top;
  }
}

// ---------- 启动表单 ----------
function loadForm() {
  try { return { host: "", cwd: {}, cmd: {}, gpu: {}, ...JSON.parse(localStorage.getItem("bridge.live.form") || "{}") }; }
  catch { return { host: "", cwd: {}, cmd: {}, gpu: {} }; }
}
function saveForm() { try { localStorage.setItem("bridge.live.form", JSON.stringify(S.form)); } catch {} }
function readForm() {
  const f = S.form, h = S.root.querySelector("#lv-host").value;
  f.host = h;
  f.cwd[h] = S.root.querySelector("#lv-cwd").value;
  f.cmd[h] = S.root.querySelector("#lv-cmd").value;
  f.gpu[h] = S.root.querySelector("#lv-gpu").value;
  saveForm();
}
function hostOptions() {
  const hosts = liveHosts(), routes = S.jobs?.routes || Object.fromEntries(hosts.map((h) => [h, S.nodes[h]?.route]));
  return (S.jobs?.order || hosts).filter((h) => routes[h] && routes[h] !== "off");
}
function fillHostOptions() {
  const sel = S.root?.querySelector("#lv-host");
  if (!sel) return;
  const hosts = hostOptions();
  const sig = hosts.join();
  if (sel.dataset.sig !== sig) {
    sel.dataset.sig = sig;
    sel.innerHTML = hosts.map((h) => `<option value="${esc(h)}">${esc(h)}${h === S.hub ? "（中枢）" : ""}</option>`).join("");
    sel.value = hosts.includes(S.form.host) ? S.form.host : (hosts.includes(S.hub) ? S.hub : hosts[0] || "");
    fillForm(true);
  } else fillGpuOptions();
}
function fillForm(keepTyping) {
  const h = S.root.querySelector("#lv-host").value, f = S.form;
  const cwd = S.root.querySelector("#lv-cwd"), cmd = S.root.querySelector("#lv-cmd");
  if (!(keepTyping && document.activeElement === cwd)) cwd.value = f.cwd[h] ?? "";
  if (!(keepTyping && document.activeElement === cmd)) cmd.value = f.cmd[h] ?? "";
  cwd.placeholder = isWin(h) ? "D:\\work\\projects\\<项目>（空着 = 家目录）" : "~/work/projects/<项目>（空着 = 家目录）";
  cmd.placeholder = isWin(h) ? "python train.py -s D:\\work\\data\\garden --iterations 30000" : "python train.py -s ~/work/data/garden --iterations 30000";
  fillGpuOptions();
}
function fillGpuOptions() {
  const sel = S.root.querySelector("#lv-gpu"), h = S.root.querySelector("#lv-host").value;
  const gpus = S.nodes[h]?.last?.gpus || S.jobs?.hosts?.[h]?.gpus || [];
  const opts = [["", gpus.length ? "不指定（全部可见）" : "这台没有 NVIDIA 显卡"],
    ...gpus.map((g) => [String(g.index), `${g.index} 号 ${g.name.replace(/^NVIDIA (GeForce )?/, "")}（${g.util == null ? "?" : g.util < 10 ? "空闲" : `占用约 ${Math.round(g.util / 10) * 10}%`}，显存 ${gb(g.mem_total)} GB）`])];
  if (gpus.length > 1) opts.push([gpus.map((g) => g.index).join(","), "全部 " + gpus.map((g) => g.index).join(",")]);
  const sig = h + "|" + opts.map((o) => o.join(":")).join("|");
  if (sel.dataset.sig === sig || document.activeElement === sel) return;
  const keep = sel.dataset.sig?.startsWith(h + "|") ? sel.value : (S.form.gpu[h] ?? "");
  sel.dataset.sig = sig;
  sel.innerHTML = opts.map(([v, t]) => `<option value="${esc(v)}">${esc(t)}</option>`).join("");
  sel.value = opts.some((o) => o[0] === keep) ? keep : "";
}
async function startJob() {
  if (S.busy) return;
  readForm();
  const q = (id) => S.root.querySelector("#" + id);
  const body = { host: q("lv-host").value, gpu: q("lv-gpu").value, cwd: q("lv-cwd").value.trim(), cmd: q("lv-cmd").value.trim(), name: q("lv-name").value.trim() };
  if (!body.host) { toast("请先配置可运行任务的主机。"); return; }
  if (!body.cmd) { q("lv-cmd").focus(); toast("要填命令"); return; }
  S.busy = true;
  const btn = q("lv-start"); btn.disabled = true; btn.textContent = "启动中…";
  try {
    const r = await post("/api/jobs", body);
    const j = r.job || {};
    if (j.state === "running") toast(`已在 ${body.host} 启动「${j.name}」`);
    else { toast(`「${j.name}」一启动就${(STATE[j.state] || [j.state])[0]}了，看日志`); openLog(body.host, j.id, j.name); }
    q("lv-name").value = "";
    loadJobs(true);
  } catch (e) { toast("没启动起来：" + e.message); }
  finally { S.busy = false; btn.disabled = false; btn.textContent = "启动"; }
}

// ---------- 完成提醒：长任务完成 / 失败时弹浏览器通知；浏览器不让（不是 https 也不是本机地址）就页内提示 ----------
// 开着时每 30 秒问一次 /api/jobs/events（哪个页签都一样）；实时页的推送里也有，同一条事件只提醒一次。
const NT = { on: false, since: null, timer: 0, seen: new Set(), unread: 0, title: "", info: null };   // title：mount 时记下页面原来的标题
try { NT.on = localStorage.getItem("bridge.notify") === "1"; } catch {}
const sysNotify = () => "Notification" in window && window.isSecureContext;
const notifyMode = () => (!NT.on ? "off" : sysNotify() && Notification.permission === "granted" ? "system" : "page");
async function toggleNotify() {
  if (NT.on) {
    NT.on = false; clearInterval(NT.timer);
    try { localStorage.setItem("bridge.notify", "0"); } catch {}
    renderNotify(); toast("已关闭完成提醒"); return;
  }
  if (sysNotify() && Notification.permission === "default") { try { await Notification.requestPermission(); } catch {} }
  NT.on = true;
  try { localStorage.setItem("bridge.notify", "1"); } catch {}
  startPoll(); renderNotify();
  toast(notifyMode() === "system" ? "已开启：长任务完成 / 失败时弹系统通知（这个浏览器开着舰桥时）" : "已开启：开着舰桥时在页内提示，标签页标题带未读数");
}
function startPoll() { clearInterval(NT.timer); NT.since = null; pollEvents(); NT.timer = setInterval(pollEvents, 30000); }
async function pollEvents() {
  if (!NT.on) return;
  try {
    const j = await get("/api/jobs/events" + (NT.since != null ? `?since=${NT.since}` : ""));
    if (!j.ok) return;
    if (NT.since != null) for (const e of j.events || []) jobAlert(e);
    NT.since = j.seq;
  } catch { /* 网络问题：下次再问 */ }
}
function goLive() {
  window.BridgeShell?.go("live");
  setTimeout(() => S.root?.querySelector("#lv-jobs")?.scrollIntoView({ block: "start", behavior: REDUCED?.matches ? "auto" : "smooth" }), 80);
}
function jobAlert(e) {
  const jb = e && e.job;
  if (!NT.on || !jb || NT.seen.has(e.seq) || !["finished", "failed"].includes(jb.state)) return;
  NT.seen.add(e.seq);
  const title = `${jb.name} ${jb.state === "finished" ? "完成" : "失败"}`;
  const body = [`${e.host || ""} · 用时 ${dur(jb.runtime)}${jb.code != null ? ` · 退出码 ${jb.code}` : ""}`, jb.last || ""].filter(Boolean).join("\n");
  if (notifyMode() === "system") {
    try {   // tag：同一个任务在几个标签页里只留一条
      const n = new Notification(title, { body, tag: `bridge-job-${e.host}-${jb.id}`, icon: "/icon.svg" });
      n.onclick = () => { window.focus(); goLive(); n.close(); };
      return;
    } catch { /* 有的浏览器只许 Service Worker 发通知：退回页内提示 */ }
  }
  toast(`长任务「${title}」· ${e.host || ""}`);
  if (document.hidden) { NT.unread++; document.title = `(${NT.unread}) ${NT.title}`; }
}
function renderNotify() {
  const box = S.root?.querySelector("#lv-notify");
  if (!box) return;
  if (!NT.info) { NT.info = { loading: true }; get("/api/jobs/notify").then((j) => { NT.info = j; renderNotify(); }).catch(() => { NT.info = { ok: false }; }); }
  const mode = notifyMode(), denied = sysNotify() && Notification.permission === "denied";
  const txt = mode === "system" ? `<span class="ok">完成提醒已开（系统通知）</span>`
    : mode === "page" ? `<span class="ok">完成提醒已开（页内提示）</span>${sysNotify() ? (denied ? `<span class="muted">：浏览器拒绝了通知权限，可在地址栏左边的网站设置里改</span>` : "") : `<span class="muted" title="浏览器只在 https 或本机地址（127.0.0.1）上允许网页通知">：这个地址不是 https，浏览器不弹系统通知</span>`}`
    : `<span class="muted">长任务完成 / 失败时提醒</span>`;
  const phone = NT.info?.ok ? ` · <span class="muted">手机：ntfy 订阅</span> <span class="mono lv-ntfy">${esc(NT.info.subscribe)}</span>${copyBtn(NT.info.subscribe)}` : "";
  const html = `${txt} <button type="button" class="link" data-lv-notify>${NT.on ? "关闭" : "开启"}</button>${phone}`;
  if (box.dataset.html !== html) { box.innerHTML = html; box.dataset.html = html; }
}

// ---------- 项目页和实时页共用的排队提交对话框 ----------
// 从中枢的采集数据读取副本和 conda 环境。每个项目上次填写的参数保存在浏览器。
const RUN_KEY = "bridge.run";
const R = { p: null, host: "", clone: "", busy: false };
function runPrefs() { try { return JSON.parse(localStorage.getItem(RUN_KEY) || "{}") || {}; } catch { return {}; } }
function saveRunPrefs(key, v) { try { const all = runPrefs(); all[key] = v; localStorage.setItem(RUN_KEY, JSON.stringify(all)); } catch {} }
function envOptions(envs) {   // kit-env 的列表：名字，或"base（路径）"（conda 本身、或用 -p 建在别处的环境）
  const out = [["", "不用 conda（登录 shell 里的 python）"]];
  let root = false;
  for (const e of envs || []) {
    const m = /^base（(.+)）$/.exec(e);
    if (m && !root) { root = true; out.push(["base", `base（${m[1]}）`]); }
    else if (m) out.push([m[1], `${envLabel(m[1])}（${m[1]}）`]);
    else out.push([e, e]);
  }
  return out;
}
const pathHint = (h) => (isWin(h) ? "D:\\data\\garden" : "~/datasets/garden");
async function runDialog(p = {}) {
  const snap = !hubHost() && !S.hosts ? await get("/api/live?peek=1").catch(() => null) : null;
  const host = hubHost() || (snap?.hosts?.includes(snap.hub) ? snap.hub : "");
  if (!host) { toast("没有可用的中枢，请先配置主机。"); return; }
  if (!S.jobs) await loadJobs();
  let dlg = document.getElementById("lv-run-v");
  if (!dlg) {
    dlg = document.createElement("dialog");
    dlg.id = "lv-run-v"; dlg.className = "lv-dlg"; dlg.setAttribute("aria-labelledby", "lv-run-v-title");
    document.body.appendChild(dlg);
    dlg.addEventListener("click", (e) => {
      if (e.target === dlg || e.target.closest("[data-dlg-close]")) { dlg.close(); return; }
      const pick = e.target.closest("[data-cwd]");
      if (pick) { const i = dlg.querySelector("#rd-cwd"); i.value = pick.dataset.cwd; cwdNote(); i.focus(); }
      if (e.target.closest("[data-dlg-live]")) { dlg.close(); goLive(); }
      const g = e.target.closest("[data-gpus]");
      if (g) { dlg.querySelectorAll("[data-gpus]").forEach((b) => b.setAttribute("aria-checked", String(b === g))); gpuHint(); }
    });
    dlg.addEventListener("input", (e) => { if (e.target.id === "rd-cwd") cwdNote(); });
    dlg.addEventListener("change", (e) => { if (/^rd-(in|out)-host$/.test(e.target.id)) syncState(); });
    dlg.addEventListener("submit", (e) => { e.preventDefault(); runSubmit(); });
  }
  const d = SD() || {};
  const copies = (p.copies || []).filter((c) => c.host === host).sort((a, b) => (b.head_time || 0) - (a.head_time || 0));
  Object.assign(R, { p, host, clone: p.server ? `~/work/runs/${p.server}` : "", busy: false });
  const pref = runPrefs()[p.key || "_"] || {};
  const cwd = pref.cwd || copies[0]?.path || R.clone || "";
  const envs = envOptions(d.env?.[host]?.conda_envs);
  const ngpu = (S.jobs?.hosts?.[host]?.gpus || d.env?.[host]?.gpu || []).length;
  const gpus = Math.min(pref.gpus ?? 1, ngpu);
  const hosts = S.jobs ? hostOptions() : S.hosts ?? snap?.hosts ?? liveHosts();
  const hostSel = (id, cur, none) => `<select id="${id}" aria-label="${none}"><option value="">${none}</option>${hosts.map((h) => `<option value="${esc(h)}" ${cur === h ? "selected" : ""}>${esc(h)}</option>`).join("")}</select>`;
  const opts = [...copies.map((c) => `<button type="button" class="chipbtn" data-cwd="${esc(c.path)}" title="${esc(host)} 上已有的副本">${esc(c.path)}</button>`),
    R.clone ? `<button type="button" class="chipbtn" data-cwd="${esc(R.clone)}" title="提交时从 /srv/git/${esc(p.server)}.git 克隆（已有就 git pull）">${esc(R.clone)}（从正本克隆）</button>` : ""].join("");
  dlg.innerHTML = `<form class="lv-dlg-form" novalidate>
    <header class="lv-dlg-head"><h2 id="lv-run-v-title">在 ${esc(host)} 跑${p.name ? `<span> · ${esc(p.name)}</span>` : ""}</h2>
      <button type="button" class="link" data-dlg-close>关闭</button></header>
    <div class="lv-dlg-body">
      <label class="full"><span>工作目录（${esc(host)} 上）</span><input id="rd-cwd" spellcheck="false" autocomplete="off" value="${esc(cwd)}" required></label>
      <div class="full lv-cwd"><div class="chips">${opts}</div><div class="small muted" id="rd-cwd-note"></div></div>
      <label><span>conda 环境</span><select id="rd-env">${envs.map(([v, t]) => `<option value="${esc(v)}" ${(pref.env ?? "") === v ? "selected" : ""}>${esc(t)}</option>`).join("")}</select></label>
      <div class="lv-gpupick"><span id="rd-gpu-label">要几块 GPU</span><span class="seg" role="radiogroup" aria-labelledby="rd-gpu-label">${Array.from({ length: ngpu + 1 }, (_, i) =>
        `<button type="button" role="radio" data-gpus="${i}" aria-checked="${i === gpus}">${i}</button>`).join("")}</span></div>
      <div class="full small" id="rd-gpu-hint" role="status"></div>
      <label class="full"><span>命令</span><input id="rd-cmd" spellcheck="false" autocomplete="off" value="${esc(pref.cmd || "")}" placeholder="python train.py -s $KIT_JOB_DATA -m $KIT_JOB_OUT --iterations 30000" required></label>
      <p class="full small muted lv-dlg-hint">在 ${esc(host)} 的登录 shell 里执行，可以用 &amp;&amp; | &gt;。$KIT_JOB_DATA = 同步过来的输入数据；$KIT_JOB_OUT = 结果目录（成功后回传的就是它）。</p>
      <fieldset class="full lv-sync"><legend>输入数据（可选）：开始前同步到 ${esc(host)}</legend>
        ${hostSel("rd-in-host", pref.inHost || "", "不同步")}<input id="rd-in-path" spellcheck="false" autocomplete="off" aria-label="输入数据的路径" value="${esc(pref.inPath || "")}"></fieldset>
      <fieldset class="full lv-sync"><legend>结果回传（可选）：成功后把 $KIT_JOB_OUT 送到</legend>
        ${hostSel("rd-out-host", pref.outHost || "", "不回传")}<input id="rd-out-path" spellcheck="false" autocomplete="off" aria-label="结果送到哪个目录" value="${esc(pref.outPath || "")}"></fieldset>
      <p class="full small muted lv-dlg-hint">同步只传有变化的文件。已用 Syncthing 同步的目录无需重复复制。</p>
      <label><span>名称</span><input id="rd-name" maxlength="80" autocomplete="off" value="${esc(pref.name || "")}" placeholder="默认取脚本名"></label>
    </div>
    <footer class="lv-dlg-foot"><div id="rd-status" class="small" role="status" aria-live="polite"></div>
      <span class="grow"></span><button type="button" class="btn" data-dlg-close>取消</button><button type="submit" class="btn primary" id="rd-go">提交</button></footer>
  </form>`;
  cwdNote(); syncState(); gpuHint();
  dlg.showModal();
  (pref.cmd ? dlg.querySelector("#rd-go") : dlg.querySelector("#rd-cmd")).focus();
}
function cwdNote() {
  const dlg = document.getElementById("lv-run-v"), v = dlg.querySelector("#rd-cwd").value.trim(), el = dlg.querySelector("#rd-cwd-note");
  dlg.querySelectorAll("[data-cwd]").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.cwd === v)));
  el.textContent = R.clone && v === R.clone ? `提交时从正本 /srv/git/${R.p.server}.git 克隆到 ${R.host} 的这个目录（已经有了就 git pull --ff-only）`
    : (R.p.copies || []).some((c) => c.host === R.host && c.path === v) ? `${R.host} 上已有的副本，原样使用（不会 pull）`
    : !v ? (R.p.key ? `${R.host} 上没有这个项目的副本，也没有找到正本：填一个 ${R.host} 上的目录` : `${R.host} 上的目录，例如 ~/work/runs/<项目>`) : "";
}
function syncState() {
  const dlg = document.getElementById("lv-run-v");
  for (const k of ["in", "out"]) {
    const h = dlg.querySelector(`#rd-${k}-host`).value, i = dlg.querySelector(`#rd-${k}-path`);
    i.disabled = !h;
    i.placeholder = h ? (k === "in" ? pathHint(h) : isWin(h) ? "D:\\results\\garden" : "~/results/garden") : "先选机器";
  }
}
function gpuHint() {
  const dlg = document.getElementById("lv-run-v");
  if (!dlg?.open && !dlg?.querySelector("#rd-gpu-hint")) return;
  const el = dlg.querySelector("#rd-gpu-hint"), n = Number(dlg.querySelector('[data-gpus][aria-checked="true"]')?.dataset.gpus ?? 1);
  const sc = S.jobs?.hosts?.[R.host]?.sched;
  if (!sc) { el.className = "full small muted"; el.textContent = S.jobs ? `读不到 ${R.host} 的 GPU 状态，提交后由 ${R.host} 自己判断` : "正在读取 GPU 状态…"; return; }
  const busy = Object.entries(sc.busy || {}).map(([i, why]) => `${i} 号：${why}`).join("；");
  const now_ = `现在空闲 ${sc.free.length} 块${sc.free.length ? `（${sc.free.join("、")} 号）` : ""}${busy ? `；${busy}` : ""}${sc.queued ? `；已有 ${sc.queued} 个在排队` : ""}。`;
  const fits = n === 0 || (n <= sc.free.length && !sc.queued);
  el.className = "full small " + (fits ? "ok" : "warn");
  el.textContent = now_ + (n === 0 ? "不用 GPU：马上开始（程序看不到显卡）。" : fits ? "提交后马上开始。" : "提交后排队，等卡空出来按顺序开始。");
}
async function runSubmit() {
  const dlg = document.getElementById("lv-run-v");
  if (R.busy || !dlg) return;
  const v = (id) => dlg.querySelector("#" + id).value.trim();
  const f = { cwd: v("rd-cwd"), env: v("rd-env"), cmd: v("rd-cmd"), name: v("rd-name"), gpus: Number(dlg.querySelector('[data-gpus][aria-checked="true"]')?.dataset.gpus ?? 1),
    inHost: v("rd-in-host"), inPath: v("rd-in-path"), outHost: v("rd-out-host"), outPath: v("rd-out-path") };
  const status = dlg.querySelector("#rd-status"), go = dlg.querySelector("#rd-go");
  const bad = !f.cwd ? ["rd-cwd", "要填工作目录"] : !f.cmd ? ["rd-cmd", "要填命令"] : f.inHost && !f.inPath ? ["rd-in-path", "输入数据要填路径"]
    : f.outHost && !f.outPath ? ["rd-out-path", "结果回传要填路径"] : null;
  if (bad) { status.className = "small crit"; status.textContent = bad[1]; dlg.querySelector("#" + bad[0]).focus(); return; }
  R.busy = true; go.disabled = true;
  const say = (t, cls = "run") => { status.className = "small " + cls; status.textContent = t; };
  try {
    let cwd = f.cwd, note = "";
    if (R.clone && cwd === R.clone) {
      say(`正在从正本克隆 / 更新 ${R.p.server}…`);
      const w = (await post("/api/jobs/prepare", { host: R.host, repo: R.p.server })).workdir || {};
      cwd = w.path || cwd;
      note = `${{ cloned: "已克隆", updated: "已更新到", unchanged: "已是最新" }[w.action] || ""} ${w.head || ""} ${w.subject || ""}`.trim() + (w.warning ? `（${w.warning}）` : "");
    }
    say("正在提交…");
    const r = await post("/api/jobs/submit", { host: R.host, cwd, cmd: f.cmd, gpus: f.gpus, env: f.env, name: f.name,
      sync_in: f.inHost ? `${f.inHost}:${f.inPath}` : "", sync_out: f.outHost ? `${f.outHost}:${f.outPath}` : "" });
    saveRunPrefs(R.p.key || "_", f);
    const j = r.job || {};
    const head = j.state === "queued" ? `已排队：第 ${j.position} 位，${j.waiting || "等空闲的 GPU"}`
      : j.state === "running" ? `已开始${j.gpu ? `（GPU ${j.gpu}）` : ""}${j.phase === "sync-in" ? "，先同步数据" : ""}`
      : j.state === "finished" ? "已经跑完了（退出码 0）" : `一提交就${(STATE[j.state] || [j.state])[0]}了，看日志`;
    const good = ["queued", "running", "finished"].includes(j.state);
    dlg.querySelector(".lv-dlg-foot").innerHTML = `<div class="lv-dlg-done ${good ? "ok" : "crit"}" role="status"><b>「${esc(j.name || f.name)}」${esc(head)}</b>
      ${note ? `<div class="small muted">工作目录 ${esc(cwd)}：${esc(note)}</div>` : ""}<div class="small muted">完成 / 失败会出现在实时页的事件里${NT.on ? "，并提醒你" : "；在实时页可以开“完成提醒”"}。</div></div>
      <span class="grow"></span><button type="button" class="btn" data-dlg-close>关闭</button><button type="button" class="btn primary" data-dlg-live>去实时页看</button>`;
    dlg.querySelector("[data-dlg-live]").focus();
    loadJobs(true);
  } catch (e) {
    say("没提交上：" + e.message, "crit");
  } finally { R.busy = false; go.disabled = false; }
}


function mount(root, c) {
  C = c;
  NT.title = document.title;
  document.addEventListener("bridge:tab", (e) => { if (e.detail?.tab !== "live") deactivate(); });
  document.addEventListener("bridge:motion", () => { stopAnim(); startAnim(); drawAll(); });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) { clearTimeout(S.hidden); S.hidden = setTimeout(deactivate, 30000); }
    else if (C.active()) activate();
  });
  document.addEventListener("bridge:tasks", (e) => { S.legs = e.detail.legs; if (S.root?.isConnected) renderLegs(); });
  document.addEventListener("visibilitychange", () => { if (!document.hidden && NT.unread) { NT.unread = 0; document.title = NT.title; } });
  setTimeout(() => { if (NT.on) startPoll(); }, 1500);   // 页面刚打开时晚一点再开始问
}

export { runDialog, stat };
export default {
  id: "live",
  load: () => {},   // 取数在 view 挂上去之后（activate：连 SSE、取长任务）
  render: (c) => { C = c; return raw(view()); },
  mount,
  stat,
  runDialog,
  head: () => { const s = stat(); return [`在线${headNum(s.online)}/ ${s.hosts} 台`, `在跑${headNum(s.running)}个长任务`, `排队${headNum(s.queued)}个`, `GPU 在用${headNum(s.gpuBusy)}/ ${s.gpus} 块`]; },
};

// 舰桥的蜘蛛：一只八条腿的程序化蜘蛛，一直在页面上爬，往"正在运行"的节点去，脚踩在页面真实的字和节点上。
// 做法参照 cyohei9907/web-crawlers 的说明自己实现（那个仓库没有开源许可，代码一行没用）：
//   8 条腿 + 2 根触肢；每条腿两节（股节、胫节），两段反向运动学，膝盖往哪边弯每条腿固定；
//   近似四足交替的步态：脚离理想落点超过阈值才迈，偏得太多或腿快伸直了就不等步态马上迈；
//   脚抓住页面上的元素（elementFromPoint / caretRangeFromPoint 找到的字），每帧跟着元素走，元素被重排"瞬移"了就松脚；
//   踩到的元素短暂"变异"（spider.css 的 .sp-g-*，只改颜色、描边、阴影、滤镜，不动排版），字的回声画在覆盖层上。
// 往哪爬：data-node="run" 的元素和 addProvider 给的画布上的点（run: true）。data-pulse（毫秒时间戳）新的先去，
// 没有新动静就轮流去，一个运行节点都没有时在附近的字上闲逛。身体到每个看得见的运行节点拉一根丝，刚有动静的丝上跑数据包。
// 八条腿 = 八个长任务（setTasks）：0–3 是左边从前到后，4–7 是右边从前到后，脚边标着 1–8。腿是任务所在机器的颜色
// （卡住 / 失败是砖红，完成是绿，空闲的腿是淡灰）。任务一有动静（pulse 变大），这条腿马上抬起来踩一下、脚上的圈闪一下；
// 卡住的腿不点、拖着走；失败的腿蜷起来。每条腿从脚拉一根丝到它的任务节点（data-node-id 相同的元素，侧栏图例也算；
// 或者画布上 id 相同的点），有动静时一个包沿丝跑到脚上。设了任务以后，先去最近有动静、还没看过的任务，读的时候那条腿踩在它上面。
// 帧纪律：每帧先读（DOM 位置、命中测试），再画（只画画布），最后 commit() 一次写完所有 class 变化，浏览器每帧只排一次版。
// 接口：window.Spider = { init, setPaused, isPaused, addProvider, removeProvider, poke, setTasks, where }；不依赖 app.js。
// 默认：系统设了"减少动态效果"时一开始是暂停的（还画着，不动）；标签页藏起来时整个循环停掉。
"use strict";
(() => {
  if (window.Spider) return;
  const DEBUG = !!window.SPIDER_DEBUG;
  const RM = window.matchMedia ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;
  const TAU = Math.PI * 2;
  const T = {
    reach: 64,            // 腿长（桌面，px）；窄屏 ×0.8
    cruise: 70,           // 去运行节点的速度 px/s
    fast: 150,            // 目标很远时最快
    wander: 46,           // 闲逛
    turn: 5.5,            // 最大转向角速度 rad/s
    stepFrac: 0.36,       // 脚离理想落点超过 腿长×这个 就迈
    urgentFrac: 0.62,     // 超过这个：不等步态
    overExt: 0.97,        // 脚到髋超过腿长×这个：马上收回
    stepMin: 0.1, stepMax: 0.2,   // 一步的时长（秒），走得越快越短
    lead: 0.2,            // 落点往前提的时间（秒）
    read: [2000, 4000],   // 在运行节点上"读"多久
    idle: [800, 2200],    // 闲逛时停多久
    arrive: 16,
    gather: 300,          // 多久重新收集一次 data-node
    jump: 40,             // 锚点一帧内跳动超过这个：松脚
    fresh: 10000,         // pulse 在这么多毫秒内：丝上跑数据包
    threads: 24,
    tapGap: 35,           // 几条腿同时有动静：一条接一条，间隔 35 ms（八条都点完也不到 300 ms）
    tapKeep: 2500,        // 一时点不了（正在垂丝下来）：最多等这么久，过了就算了
    pkt: 750,             // 丝上的包从任务节点跑到脚上要多久（毫秒）
    flash: 700,           // 脚上的圈闪多久
  };
  // 腿（身体坐标：x 朝前，y 朝右；乘 sc）：髋的位置、静止时脚的方向（离正前方的角度）、腿长（×reach）、静止落脚距离（×腿长）
  const HIP_X = [2.2, 0.9, -0.5, -1.7], HIP_Y = [1.5, 2.0, 2.0, 1.6];
  const LEG_A = [38, 78, 112, 148].map((d) => d * Math.PI / 180);
  const LEG_LEN = [1.0, 0.86, 0.8, 0.95], LEG_R = [0.8, 0.76, 0.74, 0.8], FEM = 0.48;
  const GENERIC = "td,th,li,dt,dd,b,strong,em,time,h1,h2,h3,h4,p,a,code,label,span,.chip,.pill,.mono,.num";
  const BLOCK = "input,textarea,select,option,[contenteditable],dialog,[role=dialog],[aria-modal=true],.toast,[data-spider-skip],canvas,video,iframe";
  const NOGLITCH = "button,input,textarea,select,option,label,[contenteditable],html,body,main";
  // 禁入区（用户 11-11：蜘蛛全站保留，但不许压标题和输入框）：页标题量字的范围，输入框量整个框；外扩 ZONE_M px。
  // 身体不进（进了就推到最近的边外——走着走着就沿边绕过去）、目的地和落脚点不在里面、垂丝下来的那一列避开。
  const ZONE_TEXT = ".page-head h2";
  const ZONE_BOX = "input:not([type=checkbox]):not([type=radio]):not([type=hidden]),textarea,select,.search,[data-spider-zone]";
  const ZONE_M = 12;
  const SEG = typeof Intl !== "undefined" && Intl.Segmenter ? new Intl.Segmenter(undefined, { granularity: "word" }) : null;
  const STATES = new Set(["running", "queued", "stuck", "done", "failed"]);
  const MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";   // 读不到 --font-mono 时才用：脚边的编号、回声字的字体跟 app.css 的 --font-mono（v11 第 5 批）

  const S = {
    inited: false, paused: false, pauseSet: null, raf: 0, idle: 0, last: 0,
    cv: null, cx: null, dpr: 1, W: 0, H: 0, sx: 0, sy: 0, sc: 1, reach: 64, opts: { scale: 1, zIndex: 40 },
    b: { x: 0, y: 0, a: Math.PI / 2, abd: Math.PI / 2, sp: 0, vx: 0, vy: 0, mode: "walk", landY: 0 },
    legs: [], silk: null,
    tgt: null, readUntil: 0, shuffleAt: 0, retargetAt: 0, lastKey: "", offAt: 0,
    dom: [], byId: new Map(), needGather: false, gatherAt: 0, pts: new Map(), ptById: new Map(), provs: [], provN: 0,
    taskSpec: null, tasksApplied: false, tasksMode: false,
    seen: new Map(), visit: new Map(), pokes: new Map(), pokeEls: new WeakMap(), keys: new WeakMap(), fixed: new WeakMap(),
    glitch: new Map(), q: [], cool: new WeakMap(), lastGlitch: 0, overAt: 0, overI: 0,
    rings: [], echoes: [], col: null, colAt: 0, rect: new Map(), zones: [],
    st: DEBUG ? { frames: 0, ft: [], plants: { run: 0, node: 0, text: 0, ptRun: 0, pt: 0, free: 0 }, letgo: 0, gAdd: 0, gDel: 0, echo: 0, descend: 0, visits: 0,
      taskVisits: 0, taps: 0, tapQ: 0, tapLeg: [0, 0, 0, 0, 0, 0, 0, 0], tapLat: [], reach: 0, thr: 0, nums: 0 } : null,
  };

  const clamp = (v, a, b) => (v < a ? a : v > b ? b : v);
  const wrap = (a) => { while (a > Math.PI) a -= TAU; while (a < -Math.PI) a += TAU; return a; };
  const rnd = (a, b) => a + Math.random() * (b - a);
  const ease = (u) => u * u * (3 - 2 * u);
  const pick = (arr) => arr[(Math.random() * arr.length) | 0];
  const onScreen = (r, m = 0) => r.width >= 2 && r.height >= 2 && r.bottom > -m && r.right > -m && r.top < S.H + m && r.left < S.W + m;

  // ---------- 读：视口、颜色、节点 ----------
  function readView() {
    const de = document.documentElement;
    const W = de.clientWidth || innerWidth, H = de.clientHeight || innerHeight, dpr = Math.min(2, window.devicePixelRatio || 1);
    if (W !== S.W || H !== S.H || dpr !== S.dpr) {
      S.W = W; S.H = H; S.dpr = dpr;
      S.cv.width = Math.round(W * dpr); S.cv.height = Math.round(H * dpr);
      S.cv.style.width = W + "px"; S.cv.style.height = H + "px";
    }
    S.sx = window.scrollX; S.sy = window.scrollY;
    S.sc = (Number(S.opts.scale) || 1) * (W < 600 ? 0.8 : 1);
    S.reach = T.reach * S.sc;
  }
  function readColors() {
    const cs = getComputedStyle(document.documentElement);
    const v = (n, d) => cs.getPropertyValue(n).trim() || d;   // 第二个参数只在变量读不到时用：v11 第 5 批换成 app.css 现在的亮色值（原来是 v9 的）
    S.col = { ink: v("--ink", "#000000"), muted: v("--muted", "#474747"), rule: v("--rule", "#00000014"), paper: v("--paper", "#f1f1f1"),
      hot: v("--hot", "#c0262c"), sys: v("--sys", "#0067ce"), ok: v("--ok", "#2f7d33"), mono: v("--font-mono", MONO) };
    for (const L of S.legs) if (L.task) L.task.rc = resolveColor(L.task.color, cs);   // var(--h-…) 跟着深浅色变
  }
  function resolveColor(str, cs) {   // 任务的颜色：var(--x) 取 :root 上的值；画布认不出的颜色返回 null（改用 --sys）
    if (!str || !S.cx) return null;
    let s = str;
    const m = /^var\(\s*(--[\w-]+)\s*(?:,\s*([^)]*))?\)$/.exec(s);
    if (m) s = cs.getPropertyValue(m[1]).trim() || (m[2] || "").trim();
    if (!s) return null;
    const c = S.cx, probe = "#010203";
    c.fillStyle = probe; c.fillStyle = s;
    return c.fillStyle !== probe || s.toLowerCase() === probe ? s : null;
  }
  function rectOf(el) {   // 每帧缓存一次
    let r = S.rect.get(el);
    if (!r) { r = el.getBoundingClientRect(); S.rect.set(el, r); }
    return r;
  }
  function keyOf(el) {
    let k = S.keys.get(el);
    if (!k) {
      k = el.getAttribute("data-node-id") || el.id || `${el.tagName}|${(el.textContent || "").replace(/\s+/g, " ").trim().slice(0, 24)}`;
      S.keys.set(el, k);
    }
    return k;
  }
  const pulseOf = (el, key) => Math.max(Number(el.getAttribute("data-pulse")) || 0, S.pokeEls.get(el) || 0, S.pokes.get(key) || 0);
  function readZones() {   // 禁入区（文档坐标）：每次 gather 时重读；固定在屏幕上的（侧栏、顶栏）不算，蜘蛛不在那里走
    const z = [], add = (r) => { if (r.width >= 2 && r.height >= 2 && r.bottom > -120 && r.top < S.H + 120)
      z.push({ l: r.left - ZONE_M + S.sx, t: r.top - ZONE_M + S.sy, r: r.right + ZONE_M + S.sx, b: r.bottom + ZONE_M + S.sy }); };
    for (const el of document.querySelectorAll(ZONE_TEXT)) {   // 标题是整行宽的块：量字实际占的范围
      if (fixedish(el)) continue;
      const rg = document.createRange(); rg.selectNodeContents(el); add(rg.getBoundingClientRect());
    }
    for (const el of document.querySelectorAll(ZONE_BOX)) if (!fixedish(el)) add(rectOf(el));
    S.zones = z;
  }
  function inZone(x, y, pad) {   // 文档坐标这一点在哪个禁入区里（外扩 pad）
    for (const z of S.zones) if (x > z.l - pad && x < z.r + pad && y > z.t - pad && y < z.b + pad) return z;
    return null;
  }
  function pushOut(p, pad) {   // 点在禁入区里：推到最近的那条边外；推出去又落进别的区就再推，最多三次
    for (let i = 0; i < 3; i++) {
      const z = inZone(p.x, p.y, pad);
      if (!z) return p;
      const dl = p.x - (z.l - pad), dr = z.r + pad - p.x, dt = p.y - (z.t - pad), db = z.b + pad - p.y, m = Math.min(dl, dr, dt, db);
      if (m === dl) p.x = z.l - pad - 0.5; else if (m === dr) p.x = z.r + pad + 0.5; else if (m === dt) p.y = z.t - pad - 0.5; else p.y = z.b + pad + 0.5;
    }
    return p;
  }
  const bodyPad = () => 15 * S.sc;   // 身体（头胸 + 腹部）离中心最远约 14 × sc
  function gather(now) {
    S.gatherAt = now; S.needGather = false;
    readZones();
    const out = [], list = document.querySelectorAll("[data-node]");
    for (let i = 0; i < list.length && out.length < 300; i++) {
      const el = list[i], r = rectOf(el);
      if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.right < 0 || r.top > S.H || r.left > S.W) continue;
      if (el.closest(BLOCK) || fixedish(el)) continue;   // 侧栏、顶栏里的不当目的地（滚动时它们相对页面在动）
      out.push({ el, run: el.getAttribute("data-node") === "run", key: keyOf(el) });
    }
    S.dom = out;
    const want = new Set(), by = new Map();   // 各条腿的任务节点在页面上的元素：任务行、侧栏图例……（固定容器里的也要，丝要拉过去）
    for (const L of S.legs) if (L.task && L.task.node) want.add(L.task.node);
    if (want.size) {
      const ids = document.querySelectorAll("[data-node-id]");
      for (let i = 0; i < ids.length; i++) {
        const el = ids[i], id = el.getAttribute("data-node-id");
        if (!want.has(id)) continue;
        const a = by.get(id);
        if (!a) by.set(id, [el]); else if (a.length < 6) a.push(el);
      }
    }
    S.byId = by;
  }
  function readProviders() {
    S.pts.clear(); S.ptById.clear();
    for (const p of S.provs) {
      let arr = null;
      try { arr = p.fn(); } catch (e) { if (DEBUG) console.warn("spider provider", e); }
      if (!arr || !arr.length) continue;
      for (const q of arr) {
        if (!q || !Number.isFinite(q.x) || !Number.isFinite(q.y)) continue;
        const id = String(q.id), key = `p${p.n}:${id}`;
        const pt = { key, id, x: q.x, y: q.y, run: !!q.run, pulse: Math.max(Number(q.pulse) || 0, S.pokes.get("id:" + id) || 0) };
        S.pts.set(key, pt); S.ptById.set(id, pt);
      }
    }
  }
  function fixedish(el) {   // 在 position: fixed / sticky 的容器里（侧栏、顶栏）：滚动时会相对页面移动，不当落脚点
    for (let e = el, i = 0; e && e !== document.body && i < 14; e = e.parentElement, i++) {
      let v = S.fixed.get(e);
      if (v === undefined) { const p = getComputedStyle(e).position; v = p === "fixed" || p === "sticky"; S.fixed.set(e, v); }
      if (v) return true;
    }
    return false;
  }
  function gripAt(x, y) {   // 视口坐标这一点下面能抓住什么：data-node 优先，其次是像字的元素
    let e = document.elementFromPoint(x, y);
    if (!e || e === S.cv || e === document.body || e === document.documentElement) return null;
    if (e.closest(BLOCK)) return null;
    const host = e.closest("[data-node]");
    if (host) return { el: e, host, run: host.getAttribute("data-node") === "run", node: true };
    for (let i = 0; e && i < 5; e = e.parentElement, i++) {
      if (e === document.body || e === document.documentElement) return null;
      if (e.matches(GENERIC)) return fixedish(e) ? null : { el: e, host: e, run: false, node: false };
    }
    return null;
  }
  function snapText(x, y, el) {   // 落在字上：找到这一点下的那个词（中文也行），脚踩在词的中间偏下
    let tn = null, off = 0;
    if (document.caretRangeFromPoint) { const cr = document.caretRangeFromPoint(x, y); if (cr) { tn = cr.startContainer; off = cr.startOffset; } }
    else if (document.caretPositionFromPoint) { const cp = document.caretPositionFromPoint(x, y); if (cp) { tn = cp.offsetNode; off = cp.offset; } }
    if (!tn || tn.nodeType !== 3 || !el.contains(tn) || !tn.data.trim()) return null;
    const n = tn.data.length;
    let s = clamp(off, 0, n - 1), e = s + 1;
    if (SEG) {   // 只切这一点前后各 24 个字符
      const w0 = Math.max(0, s - 24), part = tn.data.slice(w0, Math.min(n, s + 24));
      for (const seg of SEG.segment(part)) {
        const a = w0 + seg.index, b = a + seg.segment.length;
        if (a <= s && s < b) { if (seg.segment.trim()) { s = a; e = b; } break; }
      }
    }
    if (e - s > 16) { s = clamp(off - 8, s, e - 16); e = s + 16; }
    if (!tn.data.slice(s, e).trim()) return null;
    const rg = document.createRange();
    rg.setStart(tn, s); rg.setEnd(tn, e);
    let rc = null;
    for (const q of rg.getClientRects()) if (x >= q.left - 6 && x <= q.right + 6 && y >= q.top - 6 && y <= q.bottom + 6) { rc = q; break; }
    if (!rc || rc.width < 1) return null;
    return { x: clamp(x, rc.left + 1, rc.right - 1), y: rc.top + rc.height * 0.62, word: { tn, s, e } };
  }

  // ---------- 落脚点 ----------
  function ancPos(a) {   // 锚点现在在哪（文档坐标）；抓不住了返回 null
    if (a.kind === "el") {
      if (!a.el.isConnected) return null;
      const r = rectOf(a.el);
      if (!r.width && !r.height) return null;
      return { x: r.left + Math.min(a.ox, r.width) + S.sx, y: r.top + Math.min(a.oy, r.height) + S.sy };
    }
    if (a.kind === "pt") { const p = S.pts.get(a.key); return p ? { x: p.x + S.sx, y: p.y + S.sy } : null; }
    return { x: a.x, y: a.y };
  }
  function foothold(ax, ay, radius, hx, hy, len) {   // 在 (ax, ay)（文档坐标）附近找能踩的地方
    const vx = ax - S.sx, vy = ay - S.sy, lim = len * 0.96;
    let best = null;
    for (const p of S.pts.values()) {   // 画布上的点
      const d = Math.hypot(p.x - vx, p.y - vy);
      if (d > Math.max(radius * 1.4, 0.55 * len) || Math.hypot(p.x + S.sx - hx, p.y + S.sy - hy) > lim) continue;
      const score = d - (p.run ? 34 : 14);
      if (!best || score < best.score) best = { score, anc: { kind: "pt", key: p.key, run: p.run }, x: p.x + S.sx, y: p.y + S.sy };
    }
    const r1 = radius * 0.55, samples = [[0, 0], [r1, 0], [-r1, 0], [0, r1 * 0.6], [0, -r1 * 0.6]];
    let dom = null;
    for (const [ox, oy] of samples) {
      const x = vx + ox, y = vy + oy;
      if (x < 1 || y < 1 || x > S.W - 2 || y > S.H - 2) continue;
      if (Math.hypot(x + S.sx - hx, y + S.sy - hy) > lim) continue;
      if (inZone(x + S.sx, y + S.sy, 0)) continue;
      const g = gripAt(x, y);
      if (!g) continue;
      const score = Math.hypot(ox, oy) - (g.run ? 30 : g.node ? 18 : 6);
      if (!dom || score < dom.score) dom = { score, g, x, y };
    }
    if (dom && (!best || dom.score < best.score)) {
      const g = dom.g, snap = snapText(dom.x, dom.y, g.el);
      const x = snap ? snap.x : dom.x, y = snap ? snap.y : dom.y, r = rectOf(g.el);
      best = { score: dom.score, x: x + S.sx, y: y + S.sy,
        anc: { kind: "el", el: g.el, host: g.host, run: g.run, node: g.node, ox: x - r.left, oy: y - r.top, word: snap ? snap.word : null } };
    }
    return best || { anc: { kind: "free", x: ax, y: ay }, x: ax, y: ay };
  }

  // ---------- 八条腿 = 八个长任务 ----------
  function normTask(e) {
    if (!e || typeof e !== "object" || e.id == null || e.id === "") return null;
    const pr = e.progress == null ? NaN : Number(e.progress);
    return { id: String(e.id), name: String(e.name ?? e.id), host: String(e.host ?? ""), state: STATES.has(e.state) ? e.state : "running",
      pulse: Number(e.pulse) || 0, progress: Number.isFinite(pr) ? clamp(pr, 0, 1) : null,
      node: e.node == null || e.node === "" ? null : String(e.node), color: typeof e.color === "string" ? e.color.trim() : "", rc: null };
  }
  const tapState = (t) => t.state === "running" || t.state === "queued" || t.state === "done";   // 卡住的不点（像冻住了），失败的蜷着
  function applyTasks(now) {
    const spec = S.taskSpec || [], first = !S.tasksApplied, cs = getComputedStyle(document.documentElement);
    S.tasksApplied = true;
    let k = 0;   // 同时有几条腿要点：一条接一条
    for (const L of S.legs) {
      const e = spec[L.i] || null, prev = L.task;
      if (e) e.rc = resolveColor(e.color, cs);
      if (!e) { if (prev) { L.task = null; release(L, prev); } continue; }
      L.task = e;
      if (!prev || prev.id !== e.id) {   // 新接上的任务：踩一下、丝上跑一个包（第一次设置时不点，免得几条腿一起抬）
        if (prev) release(L, prev);
        L.tPulse = e.pulse; L.visited = 0; L.pkt = 0;
        if (!first && tapState(e)) { queueTap(L, now, k++); L.pkt = now; }
        continue;
      }
      if (e.pulse > L.tPulse) {   // 有动静
        L.tPulse = e.pulse;
        if (tapState(e)) { queueTap(L, now, k++); L.pkt = now; }
      } else if (e.pulse < L.tPulse) L.tPulse = e.pulse;
      if (prev.state !== e.state) {
        if (prev.state === "failed") L.lost = true;   // 蜷着的腿伸开
        if (e.state === "done" && !L.tap) { queueTap(L, now, k++); L.pkt = now; }
        if (!tapState(e)) L.tap = null;
      }
    }
    S.tasksMode = S.legs.some((L) => L.task);
    S.needGather = true;   // 任务节点可能换了：下一帧重新收集
    if (S.paused) { for (const L of S.legs) L.tap = null; poseFailed(now); }
    kick();
  }
  function release(L, prev) {   // 任务从这条腿上摘掉
    if (prev.state === "failed") L.lost = true;
    L.tap = null; L.reach = null; L.held = false;
  }
  function queueTap(L, now, k) {
    if (S.paused || !S.inited) return;
    L.tap = { at: now + T.tapGap * k, until: now + T.tapKeep, q: now };
    if (S.st) S.st.tapQ++;
  }
  function curl(L, now) {   // 失败的任务：这条腿蜷到身体边上（短、弯），跟着身体轻轻晃，不着地
    const b = S.b, fx = Math.cos(b.a), fy = Math.sin(b.a), rx = -fy, ry = fx;
    const ang = LEG_A[L.k] * 0.5 + Math.PI / 4 + (S.paused ? 0 : 0.12 * Math.sin(now / 380 + L.i * 1.3));
    const ca = Math.cos(ang), sa = Math.sin(ang) * L.side, r = 0.4 * L.len;
    L.foot.x = L.hip.x + (fx * ca + rx * sa) * r; L.foot.y = L.hip.y + (fy * ca + ry * sa) * r;
    L.anc = null; L.run = false; L.held = false; L.lift = 0;
  }
  function poseFailed(now) {   // 暂停时也要马上蜷起来
    if (S.b.mode !== "walk" || !S.legs.length) return;
    legPose();
    for (const L of S.legs) if (L.task && L.task.state === "failed") { L.step = null; curl(L, now); }
  }
  function legStyle(L) {   // 腿的样子：颜色、腿的不透明度、丝的不透明度、丝的虚线
    const t = L.task, col = S.col;
    if (!t) return S.tasksApplied ? { c: col.muted, a: 0.35, ta: 0 } : { c: col.ink, a: 0.92, ta: 0, plain: true };
    if (t.state === "stuck") return { c: col.hot, a: 0.95, ta: 0.45, dash: [1.5, 3] };
    if (t.state === "failed") return { c: col.hot, a: 0.85, ta: 0.4 };
    if (t.state === "done") return { c: col.ok, a: 0.95, ta: 0.32 };
    if (t.state === "queued") return { c: t.rc || col.sys, a: 0.6, ta: 0.3, dash: [4, 4] };
    return { c: t.rc || col.sys, a: 0.95, ta: 0.45 };
  }
  function nodeEls(id) {   // 页面上 data-node-id = id 的元素；有被换掉的就下一帧重新收集
    const a = S.byId.get(id);
    if (!a) return [];
    for (const el of a) if (!el.isConnected) { S.needGather = true; break; }
    return a;
  }
  function legEnd(L, fx, fy) {   // 这条腿的丝拉到哪：任务节点看得见的各处里离脚最近、又没踩在上面的那一处（视口坐标）
    const node = L.task && L.task.node;
    if (!node) return null;
    let best = null, bd = Infinity;
    for (const el of nodeEls(node)) {
      if (!el.isConnected) continue;
      const r = rectOf(el);
      if (!onScreen(r)) continue;
      const ix = Math.min(3, r.width / 2), iy = Math.min(3, r.height / 2);
      const x = clamp(fx, r.left + ix, r.right - ix), y = clamp(fy, r.top + iy, r.bottom - iy), d = Math.hypot(x - fx, y - fy);
      if (d >= 14 && d < bd) { bd = d; best = { x, y }; }
    }
    const p = S.ptById.get(node);
    if (p && p.x > -20 && p.y > -20 && p.x < S.W + 20 && p.y < S.H + 20) {
      const d = Math.hypot(p.x - fx, p.y - fy);
      if (d >= 14 && d < bd) best = { x: p.x, y: p.y };
    }
    return best;
  }
  function taskDest(t) {   // 任务节点在主内容里看得见的那一处（离身体最近的；侧栏、顶栏不算）：页面元素或画布上的点
    const bx = S.b.x - S.sx, by = S.b.y - S.sy;
    let best = null, bd = Infinity;
    for (const el of nodeEls(t.node)) {
      if (!el.isConnected) continue;
      const r = rectOf(el);
      if (!onScreen(r) || el.closest(BLOCK) || fixedish(el)) continue;
      const d = Math.hypot(clamp(bx, r.left, r.right) - bx, clamp(by, r.top, r.bottom) - by);
      if (d < bd) { bd = d; best = { kind: "el", el }; }
    }
    const p = S.ptById.get(t.node);
    if (p && p.x >= 0 && p.y >= 0 && p.x <= S.W && p.y <= S.H && Math.hypot(p.x - bx, p.y - by) < bd) best = { kind: "pt", ptKey: p.key };
    return best;
  }
  function taskCands() {
    const out = [];
    for (const L of S.legs) {
      const t = L.task;
      if (!t || !t.node) continue;
      const d = taskDest(t);
      if (d) out.push({ kind: d.kind, el: d.el, ptKey: d.ptKey, key: "task:" + t.id, leg: L.i, tid: t.id, node: t.node, pulse: t.pulse, visited: L.visited || 0 });
    }
    return out;
  }
  function taskTarget(skip) {   // 最近有动静、还没去看过的任务（刚读完的那个先让别的）
    const c = taskCands().filter((x) => x.pulse > x.visited);
    const pool = c.length > 1 ? c.filter((x) => x.key !== skip) : c;
    let best = null;
    for (const x of pool) if (!best || x.pulse > best.pulse) best = x;
    return best;
  }
  function adopt(t) {   // 去画布上的任务点时：停在让这条腿正好够得着它的地方（点落在这条腿的自然落脚处）
    if (!t || t.leg == null || t.kind !== "pt") return t;
    const p = S.pts.get(t.ptKey), L = S.legs[t.leg];
    if (!p) return t;
    let ux = p.x + S.sx - S.b.x, uy = p.y + S.sy - S.b.y;
    const d = Math.hypot(ux, uy) || 1;
    ux /= d; uy /= d;
    const rx = -uy, ry = ux, k = L.k, ca = Math.cos(LEG_A[k]), sa = Math.sin(LEG_A[k]) * L.side, R = LEG_R[k] * LEG_LEN[k] * S.reach * 0.9;
    t.bx = -(ux * HIP_X[k] + rx * L.side * HIP_Y[k]) * S.sc - (ux * ca + rx * sa) * R;
    t.by = -(uy * HIP_X[k] + ry * L.side * HIP_Y[k]) * S.sc - (uy * ca + ry * sa) * R;
    t.ox = t.bx; t.oy = t.by;
    return t;
  }
  function refind(t) {   // 任务节点的元素被页面重画换掉了：重新找（必要时马上重新收集一次）
    const L = S.legs[t.leg];
    if (!L || !L.task || L.task.id !== t.tid) return false;
    let d = taskDest(L.task);
    if (!d && S.needGather && performance.now() - S.gatherAt > 30) { gather(performance.now()); d = taskDest(L.task); }
    if (!d) return false;
    t.kind = d.kind; t.el = d.el; t.ptKey = d.ptKey; t.ox = t.oy = null;
    if (d.kind === "pt") adopt(t);
    return true;
  }
  function reachPoint(L) {   // 读这条腿的任务时，脚往哪踩：节点上离它自然落脚处最近、又够得着的一点（文档坐标）
    const t = S.tgt, d = destOf(t);
    if (!d) return null;
    const lo = 0.32 * L.len, hi = 0.93 * L.len, ok = (x, y) => { const q = Math.hypot(x - L.hip.x, y - L.hip.y); return q >= lo && q <= hi; };
    if (t.kind === "pt") {
      const p = S.pts.get(t.ptKey);
      if (!p) return null;
      const x = p.x + S.sx, y = p.y + S.sy;
      return ok(x, y) ? { x, y, anc: { kind: "pt", key: p.key, run: true } } : null;
    }
    const r = d.r, ix = Math.min(6, r.width / 2), iy = Math.min(5, r.height / 2), my = (r.top + r.bottom) / 2 + S.sy;
    const cand = [[clamp(L.want.x - S.sx, r.left + ix, r.right - ix) + S.sx, clamp(L.want.y - S.sy, r.top + iy, r.bottom - iy) + S.sy]];
    for (const k of [0.75, 0.5]) for (const s of [1, -1]) cand.push([clamp(L.hip.x - S.sx + s * k * L.len, r.left + ix, r.right - ix) + S.sx, my]);
    let best = null, bd = Infinity;
    for (const [x, y] of cand) {
      if (!ok(x, y)) continue;
      const q = Math.hypot(x - L.want.x, y - L.want.y);
      if (q < bd) { bd = q; best = { x, y }; }
    }
    return best;
  }

  // ---------- 目标：往哪个运行节点去 ----------
  function candidates() {
    const c = [];
    for (const n of S.dom) if (n.run && n.el.isConnected) c.push({ kind: "el", el: n.el, key: n.key, pulse: pulseOf(n.el, n.key) });
    for (const p of S.pts.values()) if (p.run && p.x >= 0 && p.y >= 0 && p.x <= S.W && p.y <= S.H) c.push({ kind: "pt", key: p.key, pulse: p.pulse });
    return c;
  }
  function freshest(c, skip) {   // 有新动静（pulse 比上次来看时新）的：最新的那个
    let best = null;
    for (const x of c) if (x.key !== skip && x.pulse > (S.seen.get(x.key) || 0) && (!best || x.pulse > best.pulse)) best = x;
    return best;
  }
  function choose(now) {
    if (S.tasksMode) { const t = taskTarget(S.lastKey); if (t) return t; }   // 设了任务：先去最近有动静、还没看过的任务
    const c = candidates();
    let best = freshest(c, c.length > 1 ? S.lastKey : "");
    if (!best && c.length) {   // 没有新动静：轮流去，最久没去过的先；只有刚读完的那一个时，先在附近转转
      const pool = c.length > 1 ? c.filter((x) => x.key !== S.lastKey) : c;
      for (const x of pool) { x.at = S.visit.get(x.key) || 0; if (!best || x.at < best.at) best = x; }
      if (best && best.key === S.lastKey && now - (S.visit.get(best.key) || 0) < 9000 && Math.random() < 0.6) best = null;
    }
    return best || wanderTarget();
  }
  function textAt(x, y) {   // 视口坐标这一点压在字上吗（前后 10 px 内有字形就算）
    let tn = null, off = 0;
    if (document.caretRangeFromPoint) { const cr = document.caretRangeFromPoint(x, y); if (cr) { tn = cr.startContainer; off = cr.startOffset; } }
    else if (document.caretPositionFromPoint) { const cp = document.caretPositionFromPoint(x, y); if (cp) { tn = cp.offsetNode; off = cp.offset; } }
    if (!tn || tn.nodeType !== 3 || !tn.data.trim()) return false;
    const rg = document.createRange(), o = clamp(off, 0, tn.data.length - 1);
    rg.setStart(tn, o); rg.setEnd(tn, o + 1);
    for (const q of rg.getClientRects()) if (x >= q.left - 10 && x <= q.right + 10 && y >= q.top - 8 && y <= q.bottom + 8) return true;
    return false;
  }
  const clearAt = (x, y) => ![[0, 0], [12, 0], [-12, 0], [0, 10], [0, -10]].some(([dx, dy]) => {   // 输入框、按钮上也不停（占位文字不是文本节点）
    const e = document.elementFromPoint(x + dx, y + dy);
    return (e && e.closest("input,textarea,select,button,a,[data-spider-skip]")) || textAt(x + dx, y + dy);
  });
  function wanderTarget() {   // 附近字旁边的空白处（离边至少 70 px）：身体不压字，脚去够旁边的字
    const b = S.b, m = 70;
    for (let i = 0; i < 14; i++) {
      const a = b.a + rnd(-1.7, 1.7), d = rnd(90, 300);
      const x = b.x - S.sx + Math.cos(a) * d, y = b.y - S.sy + Math.sin(a) * d;
      if (x < m || y < m || x > S.W - m || y > S.H - m) continue;
      if (clearAt(x, y) || i > 11) return { kind: "free", key: "", x: x + S.sx, y: y + S.sy };
    }
    return { kind: "free", key: "", x: S.sx + rnd(0.25, 0.75) * S.W, y: S.sy + rnd(0.25, 0.75) * S.H };
  }
  function reacquire(key) {
    if (!key) return null;
    let hit = S.dom.find((n) => n.key === key && n.el.isConnected);
    if (!hit && performance.now() - S.gatherAt > 50) { gather(performance.now()); hit = S.dom.find((n) => n.key === key && n.el.isConnected); }
    return hit ? hit.el : null;
  }
  function destOf(t) {   // 目标点（文档坐标）；目标没了 / 滚出去了返回 null；落在禁入区里的推到边外
    const d = destRaw(t);
    return d ? pushOut(d, bodyPad()) : null;
  }
  function destRaw(t) {
    if (!t) return null;
    if (t.kind === "el") {
      if (!t.el || !t.el.isConnected) {   // 页面重画了：找同一个节点的新元素
        if (t.leg != null) { if (!refind(t)) return null; if (t.kind !== "el") return destRaw(t); }
        else { const n = reacquire(t.key); if (!n) return null; t.el = n; }
      }
      const r = rectOf(t.el);
      if ((!r.width && !r.height) || r.bottom < -60 || r.top > S.H + 60) return null;
      let x, y;
      if (t.ox != null) { x = r.left + t.ox; y = r.top + t.oy; }
      else { x = S.b.x - S.sx; y = S.b.y - S.sy; }
      // 身体停在元素左边或右边（离得近的那边）外 22 px，只把脚伸进去读，不压字（11-02：甲板工位卡、角色卡、代理表格行、协作室结论卡都被压过；
      // 停上下边会压到相邻那一行；22 px 盖过常见的卡片内边距，元素在卡片里时身体也落在卡片外沿）
      return { x: (x - r.left < r.right - x ? r.left - 22 : r.right + 22) + S.sx, y: clamp(y, r.top + 4, Math.max(r.top + 4, r.bottom - 4)) + S.sy, r };
    }
    if (t.kind === "pt") {
      let p = S.pts.get(t.ptKey || t.key);
      if (!p && t.node) { p = S.ptById.get(t.node); if (p) t.ptKey = p.key; }
      return p ? { x: p.x + S.sx + (t.ox || 0), y: p.y + S.sy + (t.oy || 0) } : null;
    }
    return { x: t.x, y: t.y };
  }

  // ---------- 身体 ----------
  function startDescend(now) {   // 从视口顶上垂丝下来（刚出现、或者跑到视口外太远）；有任务时落在最近有动静的任务附近
    const b = S.b;
    let x = S.W * rnd(0.3, 0.7), y = S.H * rnd(0.3, 0.45);
    const tc = S.tasksMode ? taskCands() : [], c = tc.length ? tc : candidates();
    if (c.length) {
      const t = tc.length ? tc.reduce((m, q) => (q.pulse > m.pulse ? q : m)) : pick(c), d = destOf(t);
      if (d) { x = d.x - S.sx; y = d.y - S.sy - 50; }
    }
    const pad = bodyPad(), land = pushOut({ x: clamp(x, 50, S.W - 50) + S.sx, y: clamp(y, 90, S.H - 70) + S.sy }, pad);
    const crosses = (cx) => S.zones.some((z) => cx > z.l - pad && cx < z.r + pad && z.b > S.sy && z.t < land.y);
    for (let i = 0; i < 8 && crosses(land.x); i++) land.x = S.sx + rnd(0.08, 0.92) * S.W;   // 这一列穿过标题 / 输入框：换一列
    b.mode = "descend"; b.x = land.x; b.y = S.sy - 26; b.landY = land.y;
    b.a = b.abd = Math.PI / 2; b.sp = b.vx = b.vy = 0;
    for (const L of S.legs) { L.step = null; L.anc = null; L.lost = true; L.run = false; L.held = false; L.reach = null; }
    S.tgt = null; S.readUntil = 0; S.offAt = 0; S.silk = null;
    if (S.st) S.st.descend++;
  }
  function placeStill() {   // 暂停着出生：直接停在右下方，腿摆好
    const b = S.b;
    b.mode = "walk"; b.x = S.sx + S.W * 0.82; b.y = S.sy + S.H * 0.74; b.a = b.abd = -Math.PI * 0.75;
    legPose();
    for (const L of S.legs) { L.foot.x = L.want.x; L.foot.y = L.want.y; L.anc = { kind: "free", x: L.want.x, y: L.want.y }; L.lost = false; L.step = null; }
  }
  function descend(now, dt) {
    const b = S.b, remain = b.landY - b.y, v = clamp(remain * 2.2, 40, 260);
    b.y += Math.min(remain, v * dt); b.vx = 0; b.vy = 0; b.sp = 0;
    b.a += wrap(Math.PI / 2 - b.a) * Math.min(1, dt * 6); b.abd = b.a;
    legPose();
    for (const L of S.legs) {   // 腿收着，轻轻划动
      const k = 0.3 + 0.06 * Math.sin(now / 130 + L.k * 1.7 + L.side);
      L.foot.x = L.hip.x + (L.want.x - L.hip.x) * k / LEG_R[L.k]; L.foot.y = L.hip.y + (L.want.y - L.hip.y) * k / LEG_R[L.k];
    }
    if (remain < 1) { b.mode = "walk"; S.silk = { x: b.x, top: S.sy, y: b.y, t: now }; S.readUntil = 0; }
  }
  function think(now, dt) {
    const b = S.b;
    if (b.mode === "descend") return descend(now, dt);
    const vx = b.x - S.sx, vy = b.y - S.sy, out = Math.max(-vx, vx - S.W, -vy, vy - S.H);
    if (out > 140) {   // 跑到视口外太远（滚动、切页）：从顶上重新垂下来
      if (!S.offAt) S.offAt = now;
      else if (now - S.offAt > 400) return startDescend(now);
    } else S.offAt = 0;
    let d = destOf(S.tgt);
    if (!d) { S.tgt = null; S.readUntil = 0; }
    if (!S.tgt || (S.readUntil && now > S.readUntil)) {
      if (S.tgt && S.tgt.key) S.lastKey = S.tgt.key;
      S.tgt = adopt(choose(now)); S.readUntil = 0; S.retargetAt = now + 1200;
      d = destOf(S.tgt);
    } else if (now > S.retargetAt) {   // 别处有新动静、手上这个没有：改去那边（正在读的不打断）
      S.retargetAt = now + 1200;
      const cur = S.tgt, busy = S.readUntil && now < S.readUntil - 1200 && cur.kind !== "free";
      if (!busy) {
        let f = S.tasksMode ? taskTarget(cur.key || "") : null;   // 任务优先；手上已经是任务的，只换更新的
        if (f && cur.leg != null && f.pulse <= (cur.pulse || 0)) f = null;
        if (!f && cur.leg == null && !(cur.key && cur.pulse != null && pulseNow(cur) > (S.seen.get(cur.key) || 0))) f = freshest(candidates(), cur.key || "");
        if (f && f.key !== cur.key) { if (cur.key) S.lastKey = cur.key; S.tgt = adopt(f); S.readUntil = 0; d = destOf(S.tgt); }
      }
    }
    let want = 0, tx = Math.cos(b.a), ty = Math.sin(b.a);
    if (d) {
      const dx = d.x - b.x, dy = d.y - b.y, dist = Math.hypot(dx, dy);
      if (dist > T.arrive || (S.readUntil && dist > 4)) {
        const base = S.tgt.kind === "free" ? T.wander : T.cruise;
        want = Math.min(T.fast, base + Math.max(0, dist - 250) * 0.35) * Math.min(1, dist / 60);
        want = Math.max(want, S.readUntil ? 10 : 18);
        tx = dx / dist; ty = dy / dist;
      }
      if (dist <= T.arrive && !S.readUntil) arrive(now, d);
      if (S.readUntil && now > S.shuffleAt) shuffle(now, d);
    }
    const ta = Math.atan2(ty, tx), da = wrap(ta - b.a);
    if (want > 0) b.a = wrap(b.a + clamp(da, -T.turn * dt, T.turn * dt));
    b.sp += (want - b.sp) * Math.min(1, dt * 4);
    const align = Math.max(0.15, Math.cos(wrap(ta - b.a)));
    const sp = b.sp * align, fx = Math.cos(b.a) * 0.65 + tx * 0.35, fy = Math.sin(b.a) * 0.65 + ty * 0.35, fl = Math.hypot(fx, fy) || 1;
    const mx = fx / fl * sp * dt, my = fy / fl * sp * dt;
    b.x += mx; b.y += my;
    pushOut(b, bodyPad());
    b.vx = dt ? mx / dt : 0; b.vy = dt ? my / dt : 0;
    b.abd = wrap(b.abd + wrap(b.a - b.abd) * Math.min(1, dt * 5));
  }
  function pulseNow(t) {
    if (t.leg != null) { const L = S.legs[t.leg]; return L && L.task && L.task.id === t.tid ? L.task.pulse : 0; }
    if (t.kind === "el") return pulseOf(t.el, t.key);
    if (t.kind === "pt") { const p = S.pts.get(t.ptKey || t.key); return p ? p.pulse : 0; }
    return 0;
  }
  function arrive(now, d) {
    const t = S.tgt;
    if (t.kind === "free") { S.readUntil = now + rnd(T.idle[0], T.idle[1]); S.shuffleAt = now + 500; return; }
    S.readUntil = now + rnd(T.read[0], T.read[1]); S.shuffleAt = now + rnd(500, 900);
    if (t.kind === "el" && d.r) { t.ox = d.x - S.sx - d.r.left; t.oy = d.y - S.sy - d.r.top; }
    S.visit.set(t.key, now);
    S.seen.set(t.key, pulseNow(t));
    if (t.leg != null) {   // 到了某条腿的任务：记下看过了；读的时候这条腿伸过去踩在它上面
      const L = S.legs[t.leg];
      if (L.task && L.task.id === t.tid) { L.visited = L.task.pulse; L.reach = { until: S.readUntil, next: now + 120 }; }
      if (S.st) S.st.taskVisits++;
    }
    if (S.st) S.st.visits++;
  }
  function shuffle(now, d) {   // 读的时候在节点上挪两步，脚换着踩它的各个部分
    S.shuffleAt = now + rnd(600, 1000);
    const t = S.tgt;
    if (t.kind === "el" && d.r) {
      const r = d.r, iy = Math.min(10, r.height / 3);   // 只上下挪：身体停在元素侧边外，横着挪会跨过元素换到另一边
      t.oy = clamp((t.oy ?? r.height / 2) + rnd(-10, 10), iy, Math.max(iy, r.height - iy));
    } else if (t.kind === "pt") {
      if (t.leg != null) { t.ox = (t.bx || 0) + rnd(-6, 6); t.oy = (t.by || 0) + rnd(-6, 6); }   // 任务点：只在够得着它的地方附近挪
      else { t.ox = rnd(-14, 14); t.oy = rnd(-14, 14); }
    } else { t.x += rnd(-30, 30); t.y += rnd(-20, 20); }
  }

  // ---------- 腿 ----------
  function makeLegs() {
    S.legs = [];
    for (const side of [-1, 1]) for (let k = 0; k < 4; k++) {   // 下标 0–3：左边从前到后；4–7：右边从前到后（和 setTasks 一致）
      S.legs.push({ i: S.legs.length, side, k, grp: (k + (side > 0 ? 1 : 0)) % 2, len: 0,
        hip: { x: 0, y: 0 }, want: { x: 0, y: 0 }, foot: { x: 0, y: 0 }, anc: null, step: null, lift: 0, lost: true, run: false,
        fidget: 0, kx: 0, ky: 0, latx: 0, laty: 1,
        task: null, tPulse: 0, visited: 0, tap: null, pkt: 0, flash: 0, reach: null, held: false, sty: null });
    }
  }
  function legPose() {   // 髋和理想落点（随身体朝向转，按速度往前提）
    const b = S.b, fx = Math.cos(b.a), fy = Math.sin(b.a), rx = -fy, ry = fx, sc = S.sc;
    for (const L of S.legs) {
      const len = LEG_LEN[L.k] * S.reach;
      L.len = len;
      L.hip.x = b.x + fx * HIP_X[L.k] * sc + rx * L.side * HIP_Y[L.k] * sc;
      L.hip.y = b.y + fy * HIP_X[L.k] * sc + ry * L.side * HIP_Y[L.k] * sc;
      L.latx = rx * L.side; L.laty = ry * L.side;
      const ca = Math.cos(LEG_A[L.k]), sa = Math.sin(LEG_A[L.k]) * L.side;
      let lx = b.vx * T.lead, ly = b.vy * T.lead;
      const ll = Math.hypot(lx, ly), lm = 0.4 * len;
      if (ll > lm) { lx *= lm / ll; ly *= lm / ll; }
      L.want.x = L.hip.x + (fx * ca + rx * sa) * LEG_R[L.k] * len + lx;
      L.want.y = L.hip.y + (fy * ca + ry * sa) * LEG_R[L.k] * len + ly;
    }
  }
  function legs(now, dt) {
    if (S.b.mode !== "walk") return;
    legPose();
    let air = 0;
    for (const L of S.legs) {
      if (L.tap && now > L.tap.until) L.tap = null;
      if (L.reach && (now > L.reach.until || !S.tgt || S.tgt.leg !== L.i || !L.task || L.task.id !== S.tgt.tid)) { L.reach = null; L.held = false; }
      if (L.step) { advance(L, now); if (L.step) air++; continue; }
      if (L.anc && L.anc.kind !== "free") {   // 跟着抓住的东西走；它瞬移了 / 没了就松脚
        const p = ancPos(L.anc);
        if (!p || Math.abs(p.x - L.foot.x) + Math.abs(p.y - L.foot.y) > T.jump) { L.anc = null; L.lost = true; L.run = false; L.held = false; if (S.st) S.st.letgo++; }
        else { L.foot.x = p.x; L.foot.y = p.y; }
      }
    }
    const sp = Math.hypot(S.b.vx, S.b.vy);
    for (const L of S.legs) L.err = Math.hypot(L.foot.x - L.want.x, L.foot.y - L.want.y);
    const order = S.legs.slice().sort((a, b) => b.err - a.err);
    for (const L of order) {
      if (L.step) continue;
      const st = L.task ? L.task.state : "";
      if (st === "failed") { curl(L, now); continue; }   // 失败的任务：这条腿蜷着，不着地
      if (L.tap && now >= L.tap.at) {   // 任务有动静：马上抬起来踩一下，不等步态
        if (S.st) S.st.tapLat.push(now - L.tap.q);
        L.tap = null;
        startStep(L, now, sp, { tap: true });
        air++;
        continue;
      }
      if (L.reach && !L.held && now >= L.reach.next) {   // 正在读这条腿的任务：伸过去踩在它的节点上
        L.reach.next = now + 700;
        const p = reachPoint(L);
        if (p) { startStep(L, now, sp, { reach: p }); air++; continue; }
      }
      const ext = Math.hypot(L.foot.x - L.hip.x, L.foot.y - L.hip.y);
      const over = ext > T.overExt * L.len || ext < 0.28 * L.len;   // 伸太直、缩太近都马上迈
      if (L.held && !over) continue;   // 踩在任务节点上的脚：读完之前不挪
      const stuck = st === "stuck";   // 卡住的任务：这条腿不点、不挪，拖到不得不迈才迈（看着像冻住了）
      const urgent = L.lost || over || L.err > T.urgentFrac * L.len;
      let go = urgent || (!stuck && L.err > T.stepFrac * L.len);
      if (!go && !stuck && sp < 12 && now > L.fidget && L.err > 0.1 * L.len) go = true;   // 停着也不老实：时不时挪一下脚
      if (!go) continue;
      if (!urgent && (air >= 4 || S.legs.some((M) => M.step && M.grp !== L.grp))) continue;   // 两组交替：另一组还在空中就等
      startStep(L, now, sp);
      air++;
      L.fidget = now + rnd(1200, 3200);
    }
  }
  function startStep(L, now, sp, mode) {
    const b = S.b;
    let dur = clamp(T.stepMax - sp * 0.0005, T.stepMin, T.stepMax), f;
    if (L.task && L.task.state === "stuck") dur = 0.3;   // 卡住的腿：僵硬、慢
    if (mode && mode.reach) {   // 读任务节点：伸过去踩在上面
      const p = mode.reach;
      dur = 0.24;
      f = p.anc ? { anc: p.anc, x: p.x, y: p.y } : foothold(p.x, p.y, 10, L.hip.x, L.hip.y, L.len);
    } else if (mode && mode.tap) {   // 有动静：抬高再踩下去，落点就在附近（看得见是"点了一下"）
      dur = 0.26;
      const ax = L.foot.x + (L.want.x - L.foot.x) * 0.5 + rnd(-5, 5), ay = L.foot.y + (L.want.y - L.foot.y) * 0.5 + rnd(-5, 5);
      f = foothold(ax, ay, 0.22 * L.len, L.hip.x, L.hip.y, L.len);
    } else {
      const t = dur;
      let ax = L.want.x + b.vx * t * 0.8, ay = L.want.y + b.vy * t * 0.8;
      const hx = L.hip.x + b.vx * t, hy = L.hip.y + b.vy * t;
      const dx = ax - hx, dy = ay - hy, d = Math.hypot(dx, dy), lim = 0.9 * L.len;
      if (d > lim) { ax = hx + dx / d * lim; ay = hy + dy / d * lim; }
      f = foothold(ax, ay, 0.34 * L.len, hx, hy, L.len);
    }
    L.step = { t0: now, dur: dur * 1000, fx: L.foot.x, fy: L.foot.y, anc: f.anc, tx: f.x, ty: f.y, tap: !!(mode && mode.tap), reach: !!(mode && mode.reach) };
    L.lost = false; L.held = false;
  }
  function advance(L, now) {
    const s = L.step, u = clamp((now - s.t0) / s.dur, 0, 1);
    if (s.anc.kind !== "free") {
      const p = ancPos(s.anc);
      if (p) { s.tx = p.x; s.ty = p.y; } else s.anc = { kind: "free", x: s.tx, y: s.ty };   // 半路上目标没了：落在原地
    }
    const e = ease(u);
    L.foot.x = s.fx + (s.tx - s.fx) * e; L.foot.y = s.fy + (s.ty - s.fy) * e;
    L.lift = Math.sin(Math.PI * u) * (s.tap ? 2.6 : s.reach ? 1.6 : 1);
    if (u >= 1) land(L, now);
  }
  function land(L, now) {
    const s = L.step;
    L.step = null; L.lift = 0; L.foot.x = s.tx; L.foot.y = s.ty;
    L.anc = s.anc; L.run = !!s.anc.run;
    const lc = legStyle(L).c;
    if (s.tap) {   // 任务的动静：脚上的圈闪一下，一圈大涟漪（任务的颜色）
      L.flash = now;
      S.rings.push({ x: s.tx, y: s.ty, t: now, c: lc, a: 0.85, big: true });
      if (S.st) { S.st.taps++; S.st.tapLeg[L.i]++; }
    } else if (s.anc.kind !== "free") {   // 踩实了（字、节点、画布上的点）才有涟漪；空白处没有
      S.rings.push({ x: s.tx, y: s.ty, t: now, c: L.run ? (S.tasksApplied ? lc : S.col.hot) : S.col.muted, a: L.run ? 0.55 : 0.32 });
    }
    if (S.rings.length > 40) S.rings.shift();
    if (s.reach) { L.held = s.anc.kind !== "free"; if (S.st && L.held) S.st.reach++; }
    if (S.st) { const a = s.anc; S.st.plants[a.kind === "pt" ? (a.run ? "ptRun" : "pt") : a.kind === "el" ? (a.run ? "run" : a.node ? "node" : "text") : "free"]++; }
    if (s.anc.kind === "el") touch(s.anc, now);
  }

  // ---------- 踩到的东西"变异" ----------
  function canGlitch(el, now) {
    if (!el || !el.isConnected || el.matches(NOGLITCH) || el.closest(BLOCK)) return false;
    const a = document.activeElement;
    if (a && a !== document.body && (el === a || el.contains(a))) return false;
    return now - (S.cool.get(el) || 0) > 700 && !S.glitch.has(el);
  }
  function compact(el) {   // 小东西：自己的字不超过 24 个、面积不大
    const t = el.textContent || "";
    if (t.length > 60 || t.trim().length > 24) return false;
    const r = rectOf(el);
    return r.width * r.height <= 14000;
  }
  const MS = { a: 1000, b: 900, c: 800, d: 1100, e: 600, f: 900, g: 900 };
  function touch(anc, now) {
    if (now - S.lastGlitch > 160 && Math.random() < 0.75) {
      let el = null, v = null;
      if (anc.node && anc.host && anc.host !== anc.el && Math.random() < 0.55) {   // 节点本身：大的只闪细框 / 底色
        el = anc.host;
        v = compact(el) ? (anc.run ? pick(["a", "c", "b"]) : pick(["b", "a"])) : anc.run ? pick(["f", "g"]) : "f";
      } else if (compact(anc.el)) {   // 踩到的小东西
        el = anc.el;
        const r = rectOf(el);
        v = anc.run ? pick(["a", "c", "b"]) : r.width * r.height < 5000 ? pick(["e", "b", "c", "d", "a"]) : pick(["b", "c", "d"]);
      }
      if (el && canGlitch(el, now)) { S.q.push({ el, cls: "sp-g-" + v, ms: MS[v] }); S.cool.set(el, now); S.lastGlitch = now; }
    }
    if (anc.word && S.echoes.length < 28 && Math.random() < 0.85) echo(anc.word, now, anc.run);   // 字的变异画在画布上，长段落只有这个
  }
  function echo(w, now, hot, kind) {   // 字的回声画在覆盖层上：错位的残影、等宽放大、色条、方框
    const tn = w.tn;
    if (!tn.isConnected || !tn.parentElement) return;
    const rg = document.createRange();
    rg.setStart(tn, w.s); rg.setEnd(tn, Math.min(w.e, tn.data.length));
    const rc = rg.getClientRects()[0];
    if (!rc || !rc.width) return;
    const cs = getComputedStyle(tn.parentElement);
    S.echoes.push({ txt: tn.data.slice(w.s, w.e), font: `${cs.fontStyle} ${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`, fs: parseFloat(cs.fontSize) || 14,
      x: rc.left + S.sx, y: rc.top + S.sy, w: rc.width, h: rc.height, t: now, dur: rnd(700, 1100), hot,
      k: kind || pick(["ghost", "ghost", "bar", "bar", "mono", "box"]) });
    if (S.st) S.st.echo++;
  }
  function overBody(now) {   // 身体和胫节底下经过的字也会闪一下
    const b = S.b;
    if (now - S.overAt < 260 || b.mode !== "walk" || b.sp < 8) return;
    S.overAt = now;
    S.overI = (S.overI + 1) % 9;
    let x = b.x - S.sx, y = b.y - S.sy;
    if (S.overI < 8) { const L = S.legs[S.overI]; x = (L.kx + L.foot.x) / 2 - S.sx; y = (L.ky + L.foot.y) / 2 - S.sy; }
    if (x < 1 || y < 1 || x > S.W - 2 || y > S.H - 2 || Math.random() < 0.45) return;
    const g = gripAt(x, y);
    if (!g) return;
    if (compact(g.el)) {
      if (!canGlitch(g.el, now)) return;
      const v = Math.random() < 0.5 ? "b" : "d";
      S.q.push({ el: g.el, cls: "sp-g-" + v, ms: MS[v] }); S.cool.set(g.el, now);
    } else if (S.echoes.length < 28) {
      const sn = snapText(x, y, g.el);
      if (sn) echo(sn.word, now, false, pick(["box", "bar"]));
    }
  }
  function commit(now) {   // 每帧唯一写 DOM 的地方
    for (const [el, g] of S.glitch) if (now >= g.until) { el.classList.remove("sp-g", g.cls); S.glitch.delete(el); if (S.st) S.st.gDel++; }
    for (const q of S.q) {
      if (!q.el.isConnected || S.glitch.has(q.el)) continue;
      q.el.classList.add("sp-g", q.cls);
      S.glitch.set(q.el, { cls: q.cls, until: now + q.ms + 40 });
      if (S.st) S.st.gAdd++;
    }
    S.q.length = 0;
  }

  // ---------- 画 ----------
  function knee(L) {
    // 两段反向运动学放在过髋和脚的竖直平面里（髋离地 0.14 腿长，膝盖往上拱），再俯视投影：
    // 沿腿方向的位置 xk；膝盖的高度 zk 换成往身体外侧的偏移——偏多少看这条腿偏前 / 偏后的程度（横着的腿几乎是直的），
    // 所以每条腿的膝盖永远凸向外侧，前后相邻的腿不会交叉。抬脚时膝盖拱得更高。
    let dx = L.foot.x - L.hip.x, dy = L.foot.y - L.hip.y;
    const d = Math.hypot(dx, dy) || 0.001, a = L.len * FEM, b = L.len * (1 - FEM), h0 = 0.14 * L.len;
    dx /= d; dy /= d;
    const D = clamp(Math.hypot(d, h0), Math.abs(a - b) + 0.01, a + b - 0.01);
    const th = Math.atan2(-h0, d), be = Math.acos(clamp((a * a + D * D - b * b) / (2 * a * D), -1, 1));
    const xk = Math.max(0.15 * a, a * Math.cos(th + be)), zk = h0 + a * Math.sin(th + be) + L.lift * 0.1 * L.len;
    const lx = L.latx, ly = L.laty, along = dx * lx + dy * ly;   // 身体外侧方向去掉沿腿的分量
    const nx = lx - dx * along, ny = ly - dy * along;
    L.kx = L.hip.x + dx * xk + nx * 0.55 * zk;
    L.ky = L.hip.y + dy * xk + ny * 0.55 * zk;
  }
  function quad(c, ax, ay, bx, by) {   // 丝：中点往"下方那一侧"弯（横着的丝下垂，竖着的丝往右弓），一眼看得出是丝不是线
    const dx = bx - ax, dy = by - ay, d = Math.hypot(dx, dy) || 1;
    let px = -dy / d, py = dx / d;
    if (py < 0 || (Math.abs(py) < 0.2 && px < 0)) { px = -px; py = -py; }
    const k = d * 0.12, mx = (ax + bx) / 2 + px * k, my = (ay + by) / 2 + py * k;
    c.moveTo(ax, ay); c.quadraticCurveTo(mx, my, bx, by);
    return [mx, my];
  }
  function draw(now) {
    const c = S.cx, col = S.col, ox = -S.sx, oy = -S.sy, sc = S.sc, b = S.b, wall = Date.now();
    c.setTransform(S.dpr, 0, 0, S.dpr, 0, 0);
    c.clearRect(0, 0, S.W, S.H);
    c.lineCap = "round"; c.lineJoin = "round";
    const bx = b.x + ox, by = b.y + oy;
    for (const L of S.legs) L.sty = legStyle(L);
    if (S.tasksMode) {   // 每条有任务的腿：从脚拉一根丝到它的任务节点；有动静时一个包从节点沿丝跑到脚上
      let n = 0;
      for (const L of S.legs) {
        if (!L.task) continue;
        const st = L.sty, fx = L.foot.x + ox, fy = L.foot.y + oy - L.lift * 2 * sc, e = legEnd(L, fx, fy);
        if (!e) continue;
        const cur = S.tgt && S.tgt.leg === L.i;
        c.globalAlpha = Math.min(1, st.ta * (cur ? 1.3 : 1)); c.strokeStyle = st.c; c.lineWidth = cur ? 1.2 : 0.9;
        if (st.dash) c.setLineDash(st.dash);
        c.beginPath();
        const [mx, my] = quad(c, fx, fy, e.x, e.y);
        c.stroke();
        if (st.dash) c.setLineDash([]);
        n++;
        const u = (now - L.pkt) / T.pkt;
        if (L.pkt && u >= 0 && u < 1 && !S.paused) {   // 曲线参数：0 在脚上，1 在节点上；包从 1 走到 0
          const t = 1 - ease(u), w = 1 - t;
          c.globalAlpha = 0.95; c.fillStyle = st.c;
          c.beginPath(); c.arc(w * w * fx + 2 * w * t * mx + t * t * e.x, w * w * fy + 2 * w * t * my + t * t * e.y, 2.4, 0, TAU); c.fill();
        }
      }
      if (S.st) S.st.thr = n;
    } else if (b.mode === "walk") {
      if (S.st) S.st.thr = 0;   // 没有任务：身体到每个看得见的运行节点；刚有动静的，丝上跑数据包
      const ends = [];
      for (const n of S.dom) {
        if (!n.run || !n.el.isConnected) continue;
        const r = rectOf(n.el);
        if (!r.width || r.bottom < 0 || r.top > S.H) continue;
        ends.push({ x: clamp(bx, r.left + 4, r.right - 4), y: clamp(by, r.top + 3, r.bottom - 3), key: n.key, pulse: pulseOf(n.el, n.key) });
      }
      for (const p of S.pts.values()) if (p.run) ends.push({ x: p.x, y: p.y, key: p.key, pulse: p.pulse });
      for (const e of ends) e.d = Math.hypot(e.x - bx, e.y - by);
      ends.sort((a, b) => a.d - b.d);
      c.lineWidth = 0.8; c.strokeStyle = col.sys;
      for (let i = 0; i < ends.length && i < T.threads; i++) {
        const e = ends[i];
        if (e.d < 14) continue;
        const cur = S.tgt && S.tgt.key === e.key, far = clamp(1.4 - e.d / 700, 0.3, 1);   // 远的丝更淡
        c.globalAlpha = (cur ? 0.5 : 0.22) * far; c.lineWidth = cur ? 1.1 : 0.8; c.strokeStyle = col.sys;
        c.beginPath();
        const [mx, my] = quad(c, bx, by, e.x, e.y);
        c.stroke();
        const age = wall - e.pulse;
        if (!S.paused && e.pulse && age >= 0 && age < T.fresh) {   // 数据包：从节点往蜘蛛走
          const u = ((now + i * 377) % 1300) / 1300, v = 1 - u;
          const px = v * v * e.x + 2 * v * u * mx + u * u * bx, py = v * v * e.y + 2 * v * u * my + u * u * by;
          c.globalAlpha = 0.85 * (1 - age / T.fresh); c.fillStyle = col.hot;
          c.beginPath(); c.arc(px, py, 2, 0, TAU); c.fill();
        }
      }
    }
    // 落脚的涟漪（点一下的那种大一圈、任务的颜色）
    for (let i = S.rings.length - 1; i >= 0; i--) {
      const g = S.rings[i], u = (now - g.t) / (g.big ? 750 : 520);
      if (u >= 1 || S.paused) { S.rings.splice(i, 1); continue; }
      c.globalAlpha = g.a * (1 - u); c.strokeStyle = g.c; c.lineWidth = g.big ? 1.4 : 1;
      c.beginPath(); c.arc(g.x + ox, g.y + oy, 2 + (g.big ? 15 : 9) * u * sc, 0, TAU); c.stroke();
    }
    // 字的回声
    for (let i = S.echoes.length - 1; i >= 0; i--) {
      const e = S.echoes[i], u = (now - e.t) / e.dur;
      if (u >= 1 || S.paused) { S.echoes.splice(i, 1); continue; }
      const x = e.x + ox, y = e.y + oy, f = 1 - u;
      if (e.k === "ghost") {
        c.font = e.font; c.textBaseline = "middle";
        c.globalAlpha = 0.55 * f; c.fillStyle = col.sys; c.fillText(e.txt, x + 3 + 14 * u, y + e.h / 2);
        c.globalAlpha = 0.35 * f; c.fillStyle = col.hot; c.fillText(e.txt, x - 3 - 8 * u, y + e.h / 2);
      } else if (e.k === "mono") {
        c.font = `600 ${(e.fs * (1.15 + 0.55 * u)).toFixed(1)}px ${col.mono}`;
        c.textBaseline = "middle"; c.textAlign = "center";
        c.globalAlpha = 0.6 * f; c.fillStyle = e.hot ? col.hot : col.ink; c.fillText(e.txt, x + e.w / 2, y + e.h / 2 - 6 * u);
        c.textAlign = "start";
      } else if (e.k === "bar") {
        c.globalAlpha = 0.26 * f; c.fillStyle = e.hot ? col.hot : col.sys;
        c.fillRect(x - 2, y + e.h * 0.22, e.w + 4 + 40 * u, e.h * 0.56);
      } else {
        c.globalAlpha = 0.8 * f; c.strokeStyle = col.sys; c.lineWidth = 1;
        c.strokeRect(x - 2.5, y - 1.5, e.w + 5, e.h + 3);
      }
    }
    // 垂丝：下降时从视口顶上拉下来；落地后收回去
    if (b.mode === "descend") {
      c.globalAlpha = 0.55; c.strokeStyle = col.muted; c.lineWidth = 0.8;
      c.beginPath(); c.moveTo(bx, 0); c.lineTo(bx, by - 5 * sc); c.stroke();
    } else if (S.silk) {   // 落地后：丝断开，从下往上收回到顶边
      const u = (now - S.silk.t) / 600;
      if (u >= 1 || S.paused) S.silk = null;
      else {
        const x = S.silk.x + ox, top = S.silk.top + oy, end = S.silk.y + oy - 5 * sc;
        c.globalAlpha = 0.55 * (1 - u); c.strokeStyle = col.muted; c.lineWidth = 0.8;
        c.beginPath(); c.moveTo(x, top); c.lineTo(x, end - (end - top) * ease(u)); c.stroke();
      }
    }
    drawSpider(c, col, ox, oy, sc, now);
    c.globalAlpha = 1;
  }
  function drawSpider(c, col, ox, oy, sc, now) {
    const b = S.b, bx = b.x + ox, by = b.y + oy;
    for (const L of S.legs) knee(L);
    const lw = Math.sqrt(sc);
    const lifted = (L) => L.lift * 2 * sc;   // 抬起的脚往"上"挪一点，看得出在迈
    for (const L of S.legs) {   // 腿：任务的颜色（空闲的淡灰）；失败的腿细一点
      const st = L.sty, thin = L.task && L.task.state === "failed" ? 0.8 : 1;
      const kx = L.kx + ox, ky = L.ky + oy - lifted(L) * 0.6, fx = L.foot.x + ox, fy = L.foot.y + oy - lifted(L);
      c.globalAlpha = st.a; c.strokeStyle = st.c; c.fillStyle = st.c;
      c.lineWidth = 1.5 * lw * thin;   // 股节
      c.beginPath(); c.moveTo(L.hip.x + ox, L.hip.y + oy); c.lineTo(kx, ky); c.stroke();
      c.lineWidth = 1.1 * lw * thin;   // 胫节
      c.beginPath(); c.moveTo(kx, ky); c.lineTo(fx, fy); c.stroke();
      c.beginPath(); c.arc(kx, ky, 1.25 * sc, 0, TAU); c.fill();   // 膝
    }
    for (const L of S.legs) {   // 脚：踩在运行节点上的带圈（没设任务时是红圈）；点一下时圈闪
      const st = L.sty, x = L.foot.x + ox, y = L.foot.y + oy - lifted(L);
      if (L.run && !L.step) {
        const rc = S.tasksApplied ? st.c : col.hot;
        c.globalAlpha = st.plain ? 1 : Math.min(1, st.a + 0.05); c.strokeStyle = rc; c.lineWidth = 1.2;
        c.beginPath(); c.arc(x, y, 2.7 * sc, 0, TAU); c.stroke();
        c.fillStyle = rc; c.beginPath(); c.arc(x, y, 1.1 * sc, 0, TAU); c.fill();
      } else {
        c.globalAlpha = (L.step ? 0.6 : 0.95) * (st.plain ? 1 : st.a); c.fillStyle = st.c;
        c.beginPath(); c.arc(x, y, 1.35 * sc, 0, TAU); c.fill();
      }
      const fu = (now - L.flash) / T.flash;
      if (L.flash && fu >= 0 && fu < 1) {
        c.globalAlpha = 0.95 * (1 - fu); c.strokeStyle = st.c; c.lineWidth = 1.6;
        c.beginPath(); c.arc(x, y, (3.2 + 4 * ease(fu)) * sc, 0, TAU); c.stroke();
      }
    }
    // 身体：头胸部 + 圆鼓鼓的腹部（黑寡妇），腹部背上一个红沙漏
    const fa = Math.cos(b.a), fb = Math.sin(b.a), ga = Math.cos(b.abd), gb = Math.sin(b.abd);
    const cr = 3.4 * sc, ar = 5.3 * sc;
    const ax = bx - ga * (cr + ar * 0.8), ay = by - gb * (cr + ar * 0.8);
    c.globalAlpha = 0.13; c.fillStyle = col.ink;   // 影子
    c.beginPath(); c.ellipse(ax + 1.6, ay + 2.4, ar * 1.15, ar * 0.95, b.abd, 0, TAU); c.fill();
    c.beginPath(); c.ellipse(bx + 1.4, by + 2, cr * 1.1, cr * 0.9, b.a, 0, TAU); c.fill();
    c.globalAlpha = 1;
    c.beginPath(); c.ellipse(ax, ay, ar * 1.12, ar * 0.94, b.abd, 0, TAU); c.fill();
    c.globalAlpha = 0.18; c.fillStyle = col.paper;   // 高光
    c.beginPath(); c.ellipse(ax + ga * ar * 0.35 - gb * ar * 0.3, ay + gb * ar * 0.35 + ga * ar * 0.3, ar * 0.42, ar * 0.22, b.abd, 0, TAU); c.fill();
    c.globalAlpha = 1; c.fillStyle = col.hot;   // 沙漏：两个三角尖对尖
    const hs = ar * 0.52, hw = ar * 0.34, nx = -gb, ny = ga;
    c.beginPath();
    for (const s of [1, -1]) {
      c.moveTo(ax + ga * 0.4 * s, ay + gb * 0.4 * s);
      c.lineTo(ax + ga * hs * s + nx * hw, ay + gb * hs * s + ny * hw);
      c.lineTo(ax + ga * hs * s - nx * hw, ay + gb * hs * s - ny * hw);
      c.closePath();
    }
    c.fill();
    c.fillStyle = col.ink;   // 头胸部
    c.beginPath(); c.ellipse(bx, by, cr * 1.12, cr * 0.92, b.a, 0, TAU); c.fill();
    c.strokeStyle = col.ink; c.lineWidth = 1.15 * lw;   // 触肢：会抖
    const tw = S.paused ? 0 : Math.sin(now / 90) * 0.12;
    c.beginPath();
    for (const s of [1, -1]) {
      const px = bx + fa * cr * 0.9 - fb * s * cr * 0.45, py = by + fb * cr * 0.9 + fa * s * cr * 0.45;
      const ang = b.a + s * (0.38 + tw * s), l = 4.2 * sc;
      c.moveTo(px, py); c.lineTo(px + Math.cos(ang) * l, py + Math.sin(ang) * l);
    }
    c.stroke();
    c.globalAlpha = 0.75; c.fillStyle = col.paper;   // 眼睛
    c.beginPath();
    for (const s of [1, -1]) { const ex = bx + fa * cr * 0.55 - fb * s * cr * 0.38, ey = by + fb * cr * 0.55 + fa * s * cr * 0.38; c.moveTo(ex + 0.7 * sc, ey); c.arc(ex, ey, 0.7 * sc, 0, TAU); }
    c.fill();
    if (S.tasksMode) {   // 腿号 1–8：在脚外侧，和图例对得上；空闲的腿不标
      c.font = `600 9px ${col.mono}`; c.textAlign = "center"; c.textBaseline = "middle";
      let n = 0;
      for (const L of S.legs) {
        if (!L.task) continue;
        const x0 = L.foot.x + ox, y0 = L.foot.y + oy - lifted(L);
        let dx = x0 - bx, dy = y0 - by;
        const d = Math.hypot(dx, dy) || 1;
        dx /= d; dy /= d;
        const x = x0 + dx * 8.5, y = y0 + dy * 8.5, s = String(L.i + 1);
        c.globalAlpha = 0.85; c.lineWidth = 3; c.strokeStyle = col.paper; c.strokeText(s, x, y);   // 纸色描边：压在字上也读得出
        c.globalAlpha = 1; c.fillStyle = L.sty.c; c.fillText(s, x, y);
        n++;
      }
      c.textAlign = "start";
      if (S.st) S.st.nums = n;
    } else if (S.st) S.st.nums = 0;
  }

  // ---------- 循环 ----------
  function frame() {
    S.raf = 0;
    if (!S.inited || document.hidden) return;
    const t0 = performance.now(), dt = S.last ? Math.min(0.05, (t0 - S.last) / 1000) : 1 / 60;
    S.last = t0;
    S.rect.clear();
    readView();
    if (!S.col || t0 - S.colAt > 1000) { S.colAt = t0; readColors(); }
    readProviders();
    if (t0 - S.gatherAt > T.gather || S.needGather) gather(t0);
    if (!S.paused) { think(t0, dt); legs(t0, dt); overBody(t0); }
    draw(t0);
    commit(t0);
    if (S.st) {
      S.st.frames++; S.st.ft.push(performance.now() - t0); if (S.st.ft.length > 1200) S.st.ft.shift();
      if (S.b.mode === "walk" && !S.paused) for (const L of S.legs) if (!L.step && !(L.task && L.task.state === "failed")) {   // 腿的姿态：缩得太近 / 伸得太直的比例
        const r = Math.hypot(L.foot.x - L.hip.x, L.foot.y - L.hip.y) / L.len;
        S.st.geoN = (S.st.geoN || 0) + 1; if (r < 0.3) S.st.fold = (S.st.fold || 0) + 1; if (r > 1.02) S.st.over = (S.st.over || 0) + 1;
      }
    }
    if (!S.paused) S.raf = requestAnimationFrame(frame);
  }
  function kick() { if (S.inited && !S.raf && !document.hidden) S.raf = requestAnimationFrame(frame); }
  function applyPause(v) {
    if (S.paused === v && S.inited) return;
    S.paused = v;
    if (!S.inited) return;
    if (v) {
      for (const L of S.legs) {
        if (L.step) { const s = L.step; L.step = null; L.lift = 0; L.foot.x = s.tx; L.foot.y = s.ty; L.anc = s.anc; L.run = !!s.anc.run; }
        L.tap = null;
      }
      if (S.b.mode === "descend") placeStill();
      poseFailed(performance.now());
      for (const g of S.glitch.values()) g.until = 0;   // 下一帧 commit 时摘掉
      clearInterval(S.idle); S.idle = setInterval(kick, 1500);   // 暂停时每 1.5 秒画一次（跟上重排）；滚动时另画
    } else { clearInterval(S.idle); S.idle = 0; S.last = 0; }
    kick();
  }
  function init(opts) {
    if (opts) Object.assign(S.opts, opts);
    if (S.inited) { if (S.cv) S.cv.style.zIndex = String(S.opts.zIndex ?? 40); kick(); return api; }
    if (!document.body) { document.addEventListener("DOMContentLoaded", () => init(), { once: true }); return api; }
    S.inited = true;
    const cv = document.createElement("canvas");
    cv.className = "sp-overlay";
    cv.setAttribute("aria-hidden", "true");
    cv.style.zIndex = String(S.opts.zIndex ?? 40);
    document.body.appendChild(cv);
    S.cv = cv; S.cx = cv.getContext("2d");
    makeLegs();
    readView(); readColors();
    if (S.pauseSet === null) S.paused = !!(RM && RM.matches);
    if (S.paused) { placeStill(); S.idle = setInterval(kick, 1500); } else startDescend(performance.now());
    if (S.taskSpec) applyTasks(performance.now());   // init 之前就设过任务
    addEventListener("scroll", () => { if (S.paused) kick(); }, { passive: true });
    addEventListener("resize", () => { S.fixed = new WeakMap(); kick(); });   // 窄屏时侧栏可能不再固定
    document.addEventListener("visibilitychange", () => { if (!document.hidden) { S.last = 0; kick(); } });
    if (RM && RM.addEventListener) RM.addEventListener("change", () => { if (S.pauseSet === null) applyPause(RM.matches); });
    kick();
    return api;
  }
  const api = {
    init,
    setPaused(v) { S.pauseSet = !!v; applyPause(!!v); },
    isPaused() { return S.paused; },
    addProvider(fn) { if (typeof fn === "function" && !S.provs.some((p) => p.fn === fn)) S.provs.push({ fn, n: ++S.provN }); },
    removeProvider(fn) { S.provs = S.provs.filter((p) => p.fn !== fn); },
    poke(target) {   // 那里刚有动静：元素，或者 provider 点的 id；是某条腿的任务节点时，这条腿点一下
      const t = Date.now();
      let id = null;
      if (typeof target === "string" || typeof target === "number") { id = String(target); S.pokes.set("id:" + id, t); }
      else if (target && target.nodeType === 1) { S.pokeEls.set(target, t); S.pokes.set(keyOf(target), t); id = target.getAttribute("data-node-id"); }
      if (id && S.inited) {
        const now = performance.now();
        for (const L of S.legs) if (L.task && (L.task.node === id || L.task.id === id) && tapState(L.task)) { queueTap(L, now, 0); L.pkt = now; }
      }
      kick();
    },
    setTasks(list) {   // 八条腿各对应一个长任务（null = 空闲）：下标 0–3 左边从前到后，4–7 右边从前到后；每 ~10 秒调用一次
      const a = Array.isArray(list) ? list : [];
      S.taskSpec = Array.from({ length: 8 }, (_, i) => normTask(a[i]));
      if (S.inited && S.legs.length) applyTasks(performance.now());
    },
  };
  api.where = () => ({ x: S.b.x - S.sx, y: S.b.y - S.sy, r: bodyPad(), mode: S.b.mode,   // 视口坐标：身体在哪、禁入区（截图检查用）
    zones: S.zones.map((z) => ({ l: z.l - S.sx, t: z.t - S.sy, r: z.r - S.sx, b: z.b - S.sy })) });
  window.Spider = api;
  if (DEBUG) window.__spider = {
    S, T,
    snap() {
      const b = S.b;
      return { mode: b.mode, x: b.x - S.sx, y: b.y - S.sy, a: b.a, sp: b.sp, paused: S.paused,
        tgt: S.tgt && { kind: S.tgt.kind, key: S.tgt.key, leg: S.tgt.leg ?? null },
        reading: !!S.readUntil, glitches: S.glitch.size, echoes: S.echoes.length, tasksMode: S.tasksMode,
        legs: S.legs.map((L) => ({ kind: L.anc ? L.anc.kind : null, run: L.run, step: !!L.step, tap: !!(L.step && L.step.tap), fx: L.foot.x - S.sx, fy: L.foot.y - S.sy,
          task: L.task ? L.task.id : null, state: L.task ? L.task.state : null, held: !!L.held, ext: L.len ? Math.hypot(L.foot.x - L.hip.x, L.foot.y - L.hip.y) / L.len : 0 })) };
    },
  };
})();

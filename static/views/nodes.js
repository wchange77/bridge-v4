// 「节点」页（新结构，总计划 M4；老的是 static/nodes.js）。配对过的新电脑（自用版 AgentDock）：在不在线、版本、工具；配对新电脑、改名、停用、去掉。
import { html, raw } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, table, action, details, twoClick } from "../core/ui.js";

const S = { res: null, busy: false, err: "", pair: null, name: "", renaming: "", timer: 0, ep: "", os: "windows", sending: false,
  ob: null, up: "" };   // 接入中心（11-16）：ob = GET /api/onboard；up = 正在填「升为正式成员」的节点
let ctx = null;
const two = twoClick(() => ctx?.rerender());

async function load(c) {
  if (S.busy) return;
  S.busy = true;
  try {
    S.res = await get("/api/nodes"); S.err = S.res.ok === false ? S.res.error : "";
    S.ob = S.res.enabled ? await get("/api/onboard").catch(() => null) : null;   // 接入中心的动作卡（onboard.py）
  } catch (e) { S.err = "读取失败：" + e.message; }
  S.busy = false; c.rerender();
  clearTimeout(S.timer);   // 在这页时 15 秒刷新一次（看连上 / 断开）；配对码倒计时、有活在做时 5 秒
  const live = S.pair || (S.ob?.cards || []).some((x) => x.run?.state === "running");
  if (c.active()) S.timer = setTimeout(() => c.active() && load(c), live ? 5000 : 15000);
}

const cmd = (text) => html`<pre class="doc">${text}</pre><div>${action({ label: T.copy, kind: "quiet", data: { "nx-copy": text } })}</div>`;
// 傻瓜接入（11-12）：新电脑 Win+R 粘这一行，剩下的 node_install.ps1 -Setup 做；不带码 = 再跑一次（补登录、打开接活）
// mac / Linux（11-16）：终端里粘 curl … | sh，剩下的 tools/node_install.sh --setup 做；S.os 是点过的系统
const OSES = [["windows", "Windows"], ["mac", "mac"], ["linux", "Linux"]];
const setupLine = (ep, code, os = "windows") => (os === "windows"
  ? `powershell -NoExit -c "irm ${ep}/v1/nodes/setup${code ? "/" + code : ""}|iex"`
  : `curl -fsSL '${ep}/v1/nodes/setup${code ? "/" + code : ""}?os=${os}' | sh`);
const HOW = {   // 在那台怎么粘这一行
  windows: html`在那台按 <b>Win+R</b>，粘贴，回车。`,
  mac: html`在那台打开「终端」（启动台里搜「终端」），粘贴，回车。`,
  linux: html`在那台打开终端，粘贴，回车。`,
};
function osPick() {
  return html`<div class="small">那台是 <span class="seg" role="group" aria-label="那台的系统">${OSES.map(([k, label]) => html`<button type="button" aria-pressed="${String(S.os === k)}" data-nx-os="${k}">${label}</button>`)}</span></div>`;
}

// 新电脑连舰桥用哪个地址：局域网的在前（不在 Tailscale 里的新电脑只能走局域网）；S.ep 是点过的那个
const curEp = () => S.ep || S.res?.endpoint || (typeof location !== "undefined" && location.origin) || "";
function epPick() {
  const eps = S.res?.endpoints || [];
  if (eps.length < 2) return "";
  const lbl = eps.some((e) => e.where) ? "那台在哪" : "舰桥地址";   // 配了 bridge_urls（11-16 异地组网）：按那台在哪选
  return html`<div class="small">${lbl} <span class="seg" role="group" aria-label="${lbl}">${eps.map((e) => html`<button type="button" aria-pressed="${String(curEp() === e.url)}" data-nx-ep="${e.url}">${e.label}</button>`)}</span>
    <span class="muted mono">${curEp()}</span></div>`;
}

// 「接入新电脑」的三样选择排在一起（11-16 合并）：那台是什么系统（接入中心）、在哪（异地组网，配了 bridge_urls 才问）、有效期（设备时效）。
// 出码以前三样都能选；出码以后有效期已经记在配对码上，只照实写出来，系统和在哪还能换（只换那一行，码不变）
const lifeShown = () => (S.pair.life || S.pair.cap ? html`<div class="small">这台的有效期：${S.pair.life || "永久"}${S.pair.cap ? `；${S.pair.cap}` : ""}。实际到期日看下面节点表，到期后连不上，在那里能续期。</div>` : "");
const picks = () => html`${osPick()}${epPick()}${S.pair ? lifeShown() : html`<div>${lifePick()}</div>${lifeHint()}`}`;

function pairBlock() {
  if (!S.pair) return html`${picks()}<form class="filters" id="nx-pair-form"><input type="text" id="nx-newname" aria-label="节点显示名称（可空）" maxlength="60" placeholder="这台叫什么（可空，默认用它的计算机名）" value="${S.name}">
      <button type="submit" class="btn primary">接入新电脑</button></form>
    <div class="small muted">出一行命令：在新电脑上${S.os === "windows" ? " Win+R " : "的终端里"}粘贴、回车，剩下的它自己装好。30 分钟内有效，用一次就作废。</div>`;
  const left = Math.max(0, Math.round((S.pair.until - Date.now()) / 1000));
  if (!left) return html`<div class="small warn">这一行过期了。</div>${action({ label: "再出一行", data: { "nx-new": "1" } })}`;
  const ep = curEp(), win = S.os === "windows";
  const inst = `powershell -NoProfile -ExecutionPolicy Bypass -File .\\node_install.ps1 -Exe .\\agentdock.exe -Bridge ${ep} -Code ${S.pair.code}`;
  const again = `& "$env:LOCALAPPDATA\\AgentDockSelf\\agentdock.exe" nexus pair --endpoint ${ep} --code ${S.pair.code} --name "$env:COMPUTERNAME" --agentdock-home "$env:LOCALAPPDATA\\AgentDockSelf\\home"`;
  const exe = `agentdock-${S.os === "mac" ? "darwin" : "linux"}-arm64`;
  const instUnix = `sh node_install.sh --exe ./${exe} --bridge ${ep} --code ${S.pair.code}`;
  const manual = win
    ? html`<div class="small">配对码 <span class="mono">${S.pair.code}</span>。把 <span class="mono">agentdock.exe</span> 和 <span class="mono">node_install.ps1</span> 拷到那台的同一个文件夹，在那里打开 PowerShell 执行：</div>${cmd(inst)}
      <div class="small">已经装过、只是重新配对：</div>${cmd(again)}`
    : html`<div class="small">配对码 <span class="mono">${S.pair.code}</span>。把 <span class="mono">node_install.sh</span> 和对应的节点程序（<span class="mono">${exe}</span>，Intel 的换成 amd64）拷到那台的同一个文件夹，在终端里执行：</div>${cmd(instUnix)}`;
  return html`<div class="card"><h3>接入命令 <span class="small muted">还剩 ${Math.floor(left / 60)} 分 ${left % 60} 秒，用一次就作废</span></h3>${picks()}
    <ol class="small"><li>把下面这一行发给那台电脑。</li><li>${HOW[S.os] || HOW.windows}</li>
      <li>它自己下载、安装、接上舰桥。</li></ol>
    ${cmd(setupLine(ep, S.pair.code, S.os))}
    <div class="small muted">那台连不上，就在上面换另一个地址再复制。</div>
    ${details("手动装（高级）", manual)}
    <div>${action({ label: "收起", kind: "quiet", data: { "nx-done": "1" } })}</div></div>`;
}

// 远近（11-16 异地组网）：配了 bridge_urls / guest_cidrs / node_rtt（接口给 remote）才标——按它连上来的地址分局域网 / 外地，访客另标，node_rtt 打开时带心跳延迟
// lan_ts（11-18）：拿了 Tailscale 备用地址的节点先走 Tailscale 连，看连接地址分不出远近，按配对时的地址（局域网）算（nodes.py view）
const NEAR = { lan: "局域网", lan_ts: "局域网（经 Tailscale 连）", tailscale: "外地（Tailscale）", local: "本机", other: "其他网络" };
const NEAR_TIP = { lan_ts: "这台连舰桥先走 Tailscale 备用地址，从连接地址看不出在哪；配对时是从局域网来的，就按局域网算" };
const nearLine = (n) => (S.res?.remote && n.where ? html`<div class="muted small" title="${NEAR_TIP[n.where] || ""}">${n.guest ? html`${pill("idle", "访客")} ` : ""}${NEAR[n.where] || n.where}${n.rtt_ms != null ? ` · 延迟 ${Math.round(n.rtt_ms)} 毫秒` : ""}</div>` : "");

// 设备时效（11-16）：接入时选永久 / 几天 / 到某天；节点上标到期日，「有效期」里续期、改有效期、改成永久（续期和改成永久点两下）。访客只能有时效
const L = { pick: "", date: "", edit: "", dates: {} };   // pick：接入时选的（"" 永久 / 天数 / "date"）；edit：正在改哪台
const LIFE = [["", "永久"], ["1", "1 天"], ["7", "7 天"], ["30", "30 天"], ["date", "到某天"]];
const pad = (x) => String(x).padStart(2, "0");
const ymd = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const tomorrow = () => ymd(new Date(Date.now() + 86400000));
const untilOf = (v) => { const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(v || ""); return m ? Math.floor(new Date(+m[1], m[2] - 1, +m[3], 23, 59, 59).getTime() / 1000) : 0; };   // 到那天的最后一秒
const when = (ts) => { const d = new Date(ts * 1000); return `${d.getFullYear() !== new Date().getFullYear() ? d.getFullYear() + " 年 " : ""}${d.getMonth() + 1} 月 ${d.getDate()} 日 ${pad(d.getHours())}:${pad(d.getMinutes())}`; };
const leftOf = (ts) => { const s = ts - Date.now() / 1000; return s >= 86400 ? `还剩 ${Math.floor(s / 86400)} 天` : `还剩 ${Math.max(1, Math.round(s / 3600))} 小时`; };
const lifeBody = () => (L.pick === "date" ? (untilOf(L.date) ? { until: untilOf(L.date) } : null) : L.pick ? { days: Number(L.pick) } : {});
const lifeText = () => (L.pick === "date" ? `到 ${L.date} 为止` : L.pick ? `${L.pick} 天（从接上那一刻算）` : "");
function lifePick() {
  return html`<span class="small">有效期 <span class="seg" role="group" aria-label="有效期">${LIFE.map(([v, t]) => html`<button type="button" aria-pressed="${String(L.pick === v)}" data-nx-lifepick="${v}">${t}</button>`)}</span>${L.pick === "date" ? html` <input type="date" id="nx-life-date" min="${tomorrow()}" value="${L.date}" aria-label="到哪天">` : ""}</span>`;
}
const GMAX = () => S.res?.guest_max_days || 0;   // 配了访客时接口给（30）：访客最多到「现在 + 这么多天」
const lifeHint = () => (GMAX() ? html`<div class="small muted">访客（朋友）的电脑只能有时效、最多 ${GMAX()} 天：选「永久」按 7 天算，选得更长按 ${GMAX()} 天算。</div>` : "");
const capNote = () => {   // 出码时：要是那台是访客，实际会按几天算（舰桥配对时才知道是不是访客）
  const m = GMAX(), days = L.pick === "date" ? (untilOf(L.date) - Date.now() / 1000) / 86400 : Number(L.pick);
  return !m ? "" : !L.pick ? "要是这台是访客（朋友）的，按 7 天算" : days > m ? `要是这台是访客（朋友）的，最多 ${m} 天，按 ${m} 天算` : "";
};
const lifeLine = (n) => (!n.expires_at ? (n.guest ? html`<div class="small warn">访客的设备要设到期时间，不然连不上</div>` : "")
  : n.expired ? html`<div class="small">${pill("bad", "到期了")} <span class="muted">${when(n.expires_at)} 到期</span></div>`
  : html`<div class="muted small">${when(n.expires_at)} 到期 · ${leftOf(n.expires_at)}${n.capped ? ` · 访客最多 ${GMAX() || 30} 天，按这个算` : ""}</div>`);
function lifeEditor(n) {
  if (L.edit !== n.id) return "";
  const id = n.id, timed = !!n.expires_at, m = n.guest ? GMAX() : 0, now = Date.now() / 1000;
  const fits = (d) => !m || Math.max(now, n.expires_at || 0) + d * 86400 <= now + m * 86400;   // 访客：续完不能晚于「现在 + 30 天」
  const renew = [1, 7, 30].filter(fits);
  const date = html`<input type="date" id="nx-until-${id}" min="${tomorrow()}"${m ? raw(` max="${ymd(new Date(Date.now() + (m - 1) * 86400000))}"`) : ""} value="${L.dates[id] || ""}" aria-label="到哪天"> ${action({ label: "到这天", kind: timed ? "danger" : "quiet", data: { "nx-until": id, ...(timed ? { two: "1" } : {}) }, armed: two.armed("until" + id), confirm: "确认到这天" })}`;
  return html`<div class="card small">${m ? html`<div class="muted">访客最多到 ${when(now + m * 86400)}（现在起 ${m} 天）；要更久，快到期时再续。</div>` : ""}${timed
    ? html`<div>续期：${renew.length ? renew.map((d) => action({ label: `再给 ${d} 天`, kind: "danger", data: { "nx-renew": id, days: String(d) }, armed: two.armed(`renew${d}${id}`), confirm: `确认再给 ${d} 天` })) : "现在已经到最长了"}</div><div>改到某天：${date}</div>`
    : html`<div>改成有时效：${[1, 7, 30].map((d) => action({ label: `${d} 天后到期`, kind: "quiet", data: { "nx-timed": id, days: String(d) } }))}</div><div>或者到某天：${date}</div>`}
    ${timed && !n.guest ? html`<div>${action({ label: "改成永久", kind: "danger", data: { "nx-forever": id }, armed: two.armed("forever" + id), confirm: "确认改成永久" })}</div>` : n.guest ? html`<div class="muted">访客的设备只能有时效。</div>` : ""}
    <div>${n.enabled ? action({ label: "立刻停用", kind: "quiet", data: { "nx-enable": id, on: "" } }) : ""}${action({ label: "收起", kind: "quiet", data: { "nx-life": id } })}</div></div>`;
}

function row(n) {
  const h = n.hello || {}, tools = h.tools || [];
  const name = S.renaming === n.id
    ? html`<input type="text" id="nx-name" maxlength="100" value="${n.name}" aria-label="新名字"> ${action({ label: "保存", data: { "nx-save": n.id } })} ${action({ label: "算了", kind: "quiet", data: { "nx-cancel": "1" } })}`
    : html`<b>${n.name}</b>${n.note ? html`<div class="muted small">${n.note}</div>` : ""}`;
  const st = !n.enabled ? pill("idle", "停用") : n.online ? pill("ok", T.online) : pill("warn", T.offline);
  const since = n.online ? `连上 ${ago(n.since)}${n.ip ? ` · ${n.ip}` : ""}` : n.last_seen ? `最后见到 ${ago(n.last_seen)}` : "还没连上过";
  return [name, html`${st}<div class="muted small">${since}</div>${nearLine(n)}${lifeLine(n)}${lifeEditor(n)}`,
    html`${h.version ? `AgentDock ${h.version}` : "—"}<div class="muted">${[h.os, h.arch].filter(Boolean).join(" / ")}</div>`,
    tools.length ? details(`${tools.length} 个`, html`<div class="mono small">${tools.join(" · ")}</div>`) : "—",
    html`${ago(n.paired_at)}<div class="muted">${n.paired_ip || ""}</div>`,
    // 「升为正式成员」（接入中心）：访客（朋友的机器）和到期了的不给（11-16 合并；onboard.py 那边也拒）
    html`${action({ label: "改名", kind: "quiet", data: { "nx-rename": n.id } })}${action({ label: "有效期", kind: "quiet", data: { "nx-life": n.id } })}${action({ label: n.enabled ? "停用" : "启用", kind: "quiet", data: { "nx-enable": n.id, on: n.enabled ? "" : "1" } })}${S.ob && !n.guest && !n.expired ? action({ label: "升为正式成员", kind: "quiet", data: { "nx-up": n.id }, title: "按 add-machine 的步骤出一张卡，先列出要改的配置和要跑的命令" }) : ""}${action({ label: "去掉", kind: "danger", data: { "nx-remove": n.id }, armed: two.armed(n.id), confirm: "确认去掉" })}`];
}

// ---------- 接入中心（onboard.py）：升为正式成员的表、动作卡的步骤和结果 ----------
const UP_OS = { windows: "windows", darwin: "mac", mac: "mac", linux: "linux" };
function upForm(n) {
  const os = UP_OS[String(n.hello?.os || "").toLowerCase()] || "linux";
  return html`<form class="hs-form card" id="nx-up-form" data-node-id="${n.id}"><h3>把「${n.name}」升为正式成员</h3>
    <p class="small muted">先出一张卡，列出要往 agent-kit 加的配置和每台要跑的命令；你在「待你决定」点「照做」才做。</p>
    <label>机器名（小写字母、数字、-）<input type="text" id="nx-up-name" maxlength="31" placeholder="lab-pc"></label>
    <label>那台的登录用户名 <input type="text" id="nx-up-user" maxlength="32"></label>
    <label>系统 <select id="nx-up-os">${["windows", "mac", "linux"].map((k) => html`<option value="${k}"${k === os ? " selected" : ""}>${k}</option>`)}</select></label>
    <label>那台的公钥（~/.ssh/id_ed25519.pub 那一行；没有就空着，卡上会先教那台生成）<textarea id="nx-up-pub" rows="2" maxlength="300" placeholder="ssh-ed25519 AAAA… 名字"></textarea></label>
    <div><button type="submit" class="btn primary"${S.sending ? " disabled" : ""}>出卡（先列步骤）</button> ${action({ label: "算了", kind: "quiet", data: { "nx-up": "" } })}</div></form>`;
}
const STEP = { wait: ["idle", "等着"], doing: ["run", "在做"], ok: ["ok", "做完"], fail: ["bad", "没成"], skip: ["idle", "没做"], todo: ["warn", "要人做"], info: ["idle", "说明"] };
function obCard(c) {
  const run = c.run, busy = run?.state === "running";
  const st = c.state === "open" ? pill("warn", "等你点") : c.choice === "no" ? pill("idle", "不做") : !run ? pill("idle", "没开始")
    : busy ? pill("run", "在做") : run.state === "ok" ? pill("ok", run.todo ? `做完了 · ${run.todo} 步要人做` : "做完了") : pill("bad", "有一步没成");
  const steps = (c.plan || []).map((s, i) => {
    const r = run?.steps?.[i], k = r?.state || (s.kind === "human" ? "todo" : s.kind === "note" ? "info" : "");
    return html`<li><span class="muted">[${s.where}]</span> ${s.title}${s.cmd ? html` <span class="mono small">${s.cmd}</span>` : ""} ${k ? pill(...STEP[k]) : pill("idle", "会做")}${r?.msg ? html`<div class="muted small">${r.msg}</div>` : ""}</li>`;
  });
  return html`<div class="card"${busy ? raw(' data-node="run" data-pulse') : ""}><h3>${c.title} ${st}</h3><ol class="small">${steps}</ol></div>`;
}
function obPart(o) {
  if (!o) return "";
  const more = html`<p>加 agent、升正式成员都先出一张卡。</p><p>在「待你决定」点「照做」才真的做。</p><p>登录和那台上的命令只列出来，要人做。</p>`;
  const off = o.enabled ? "" : html`<p class="small muted">接入中心没开，现在出不了卡。要用时在 ubuntu 舰桥的 <span class="mono">config.json</span> 打开 <span class="mono">onboard_enabled</span>。</p>`;
  const cs = o.cards || [];
  return part(`接入中心 · ${cs.length}`, { note: "先出卡列步骤，你点「照做」才做。", more },
    html`${off}${cs.length ? cs.map(obCard) : empty("还没有动作卡：环境页点「添加」、节点点「升为正式成员」。")}`);
}

function render() {
  const r = S.res;
  if (!r) return empty(S.busy ? T.loading : T.notLoaded);
  if (S.err) return empty(S.err);
  if (!r.enabled) return part("节点没打开", "", html`<p>节点还没打开。要用时在 ubuntu 舰桥的 <span class="mono">config.json</span> 打开 <span class="mono">nodes_enabled</span>。</p>
    <p class="small muted">节点就是接进舰桥的新电脑。</p>`);
  const nodes = r.nodes || [], up = S.up && nodes.find((n) => n.id === S.up);
  return html`${part("接入新电脑", { note: "给新电脑一行命令，粘贴就装好。", more: html`<p>那台只装一个节点程序，不发 ssh 钥匙。</p><p>Windows、mac、Linux 都能接，先选那台的系统。</p>` }, pairBlock())}
    ${part(`节点 · ${nodes.filter((n) => n.online).length} / ${nodes.length} 在线`, { note: "", more: html`<p>停用：那台马上断开，再启用就能连回来。</p><p>去掉：设备令牌作废，要重新配对。</p>` },
      html`${up ? upForm(up) : ""}${nodes.length ? table({ cols: [{ th: "名字", wide: true }, { th: "状态" }, { th: "版本", cls: "small" }, { th: "工具", cls: "small" }, { th: "配对", cls: "small" }, { th: "", act: true }], rows: nodes.map(row) })
        : empty("还没有节点。")}`)}
    ${obPart(S.ob)}`;
}

async function call(c, path, body, ok) {
  S.sending = true;
  let j = null;
  try { j = await post(path, body); if (ok) window.toast?.(ok); } catch (e) { window.toast?.(T.failed("", e.message)); }
  S.sending = false; two.clear(); S.renaming = ""; load(c);
  return j;
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("input", (e) => {   // 设备时效（11-16）：选的日子先记住（点两下确认、定时刷新重画时不丢）
    const id = e.target?.id || "";
    if (id === "nx-life-date") L.date = e.target.value;
    else if (id.startsWith("nx-until-")) L.dates[id.slice(9)] = e.target.value;
  });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-nx-lifepick],[data-nx-life],[data-nx-timed],[data-nx-renew],[data-nx-forever],[data-nx-until]");
    if (!b) return;
    const d = b.dataset, set = (id, body, ok) => { L.edit = ""; return call(c, "/api/nodes/expiry", { id, ...body }, ok); };
    if ("nxLifepick" in d) { L.pick = d.nxLifepick; return c.rerender(); }
    if ("nxLife" in d) { L.edit = L.edit === d.nxLife ? "" : d.nxLife; return c.rerender(); }
    if ("nxTimed" in d) return set(d.nxTimed, { days: Number(d.days) }, `改好了：${d.days} 天后到期`);
    if ("nxRenew" in d) {   // 续期：点两下
      const k = `renew${d.days}${d.nxRenew}`;
      return two.armed(k) ? set(d.nxRenew, { renew: Number(d.days) }, `续好了：再给 ${d.days} 天`) : two.arm(k);
    }
    if ("nxForever" in d) return two.armed("forever" + d.nxForever) ? set(d.nxForever, { forever: true }, "改成永久了") : two.arm("forever" + d.nxForever);
    const id = d.nxUntil, until = untilOf(L.dates[id]);
    if (!until) return window.toast?.("先选到哪天");
    if (d.two && !two.armed("until" + id)) return two.arm("until" + id);   // 已经有到期日的：改日子可能是延长，点两下
    return set(id, { until }, `改好了：${L.dates[id]} 到期`);
  });
  root.addEventListener("submit", async (e) => {
    if (!c.active() || !["nx-pair-form", "nx-up-form"].includes(e.target.id)) return;
    e.preventDefault();
    if (e.target.id === "nx-up-form") {   // 升为正式成员：出动作卡（接入中心关着时回「没开」）
      const v = (id) => (document.getElementById(id)?.value || "").trim();
      const params = { node: e.target.dataset.nodeId, name: v("nx-up-name"), user: v("nx-up-user"), os: v("nx-up-os"), ...(v("nx-up-pub") ? { pubkey: v("nx-up-pub") } : {}) };
      const j = await call(c, "/api/onboard/card", { action: "upgrade-node", params }, "出了一张卡：在「待你决定」看步骤，点「照做」才开始");
      if (j?.id) S.up = "";
      return;
    }
    S.name = (document.getElementById("nx-newname")?.value || "").trim();
    const agents = [];
    const life = lifeBody();   // 设备时效（11-16）：选好的有效期跟着配对码走
    if (!life) return window.toast?.("先选到哪天");
    try { const j = await post("/api/nodes/pair-code", { name: S.name, agents, ...life }); S.pair = { code: j.code, until: Date.now() + j.expires * 1000, agents, life: lifeText(), cap: capNote() }; }
    catch (err) { window.toast?.("没出成：" + err.message); }
    c.rerender(); load(c);
  });
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-nx-ep],[data-nx-os],[data-nx-up],[data-nx-copy],[data-nx-new],[data-nx-done],[data-nx-rename],[data-nx-save],[data-nx-cancel],[data-nx-enable],[data-nx-remove]");
    if (!b) return;
    const d = b.dataset;
    if ("nxEp" in d) { S.ep = d.nxEp; return c.rerender(); }
    if ("nxUp" in d) { S.up = S.up === d.nxUp ? "" : d.nxUp; c.rerender(); return document.getElementById("nx-up-name")?.focus(); }
    if ("nxOs" in d) { S.os = OSES.some(([k]) => k === d.nxOs) ? d.nxOs : "windows"; return c.rerender(); }
    if ("nxCopy" in d) { try { await navigator.clipboard.writeText(d.nxCopy); window.toast?.(T.copied); } catch { window.toast?.(T.copyFail); } return; }
    if ("nxNew" in d || "nxDone" in d) { S.pair = null; return c.rerender(); }
    if ("nxRename" in d) { S.renaming = d.nxRename; c.rerender(); return document.getElementById("nx-name")?.focus(); }
    if ("nxCancel" in d) { S.renaming = ""; return c.rerender(); }
    if ("nxSave" in d) return call(c, "/api/nodes/rename", { id: d.nxSave, name: (document.getElementById("nx-name")?.value || "").trim() }, "改好了");
    if ("nxEnable" in d) return call(c, "/api/nodes/enable", { id: d.nxEnable, on: !!d.on }, d.on ? "启用了：那台会自己连回来" : "停用了：那台已断开");
    if (!two.armed(d.nxRemove)) return two.arm(d.nxRemove);   // 点两下才去掉
    call(c, "/api/nodes/remove", { id: d.nxRemove }, "去掉了：设备令牌已作废");
  });
}

export default { id: "nodes", load, render, mount };

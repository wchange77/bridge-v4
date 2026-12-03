// 「成员」页（公司舰桥，members_enabled 打开时才有，只有管理员看得到；见 members.py、docs/decisions/2026-11-16-成员与项目隔离.md）：
// 加成员、给 / 收回项目、停用、发令牌、加 git 钥匙、看审计。全是点按操作；密码、令牌由页面生成或服务端发，只显示一次。
// 不在 core/shell.js 的 PAGES 里：app.js 的 loadUi() 看到 /api/ui 带 members 且是管理员时才动态载入这一页。
// 接口：GET /api/members、/api/members/audit?n=&member=；POST /api/members/add|status|grant|token|token/revoke|key|key/remove|password（X-Bridge，只有管理员）。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { ago } from "../core/text.js";
import { part, empty, table, action, pill, twoClick } from "../core/ui.js";
import { copyBtn } from "../core/fmt.js";

const S = { res: null, audit: null, busy: false, saving: false, note: null, who: "", gm: "", gp: "", km: "", kp: "", kv: "", nid: "", nname: "", nrole: "member" };
const ACT = { login: "登录", "login-fail": "登录没成", logout: "退出", view: "看了", post: "改了", deny: "被拒", pull: "拉了", push: "推了", add: "加了成员",
  grant: "给了项目", revoke: "收回项目", disable: "停用", enable: "恢复", token: "发令牌", "token-revoke": "收回令牌", key: "加钥匙", "key-remove": "去掉钥匙",
  password: "改密码", project: "登记项目", "project-remove": "去掉项目" };
let ctx = null;
const two = twoClick(() => ctx?.rerender());

function newPassword() {   // 发给成员的初始密码：16 个不易看错的字母数字，四个一组
  const a = new Uint8Array(16); crypto.getRandomValues(a);
  return Array.from(a, (x) => "abcdefghjkmnpqrstuvwxyz23456789"[x % 31]).join("").replace(/(.{4})(?!$)/g, "$1-");
}

async function load(c, force) {
  if (S.busy || (S.res && !force)) return;
  S.busy = true; c.rerender();
  try {
    const [r, a] = await Promise.all([get("/api/members"), get("/api/members/audit?n=200" + (S.who ? "&member=" + encodeURIComponent(S.who) : ""))]);
    S.res = r; S.audit = a;
  } catch (e) { S.res = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

async function act(c, url, body, done) {   // 写操作：成功后用回来的成员表换掉旧的，再取一次审计
  if (S.saving) return;
  S.saving = true; c.rerender();
  try {
    const j = await post(url, body);
    S.res = { ...S.res, ...j };
    done?.(j);
    get("/api/members/audit?n=200" + (S.who ? "&member=" + encodeURIComponent(S.who) : "")).then((a) => { S.audit = a; c.rerender(); }).catch(() => {});
  } catch (e) { window.toast?.("没做成：" + e.message); }
  S.saving = false; c.rerender();
}

const role = (m) => pill(m.role === "owner" ? "run" : m.role === "guest" ? "idle" : "ok", m.role_name || m.role);
const state = (m) => (m.status === "active" ? pill("ok", "在用") : pill("crit", "停用"));

function memberRows(r) {
  const lv = r.levels || {};
  return (r.members || []).map((m) => {
    const grants = m.role === "owner" ? html`<span class="muted small">全部项目</span>`
      : Object.keys(m.grants || {}).length ? html`<div class="chips">${Object.entries(m.grants).map(([p, l]) => html`<span class="chip">${p} · ${lv[l] || l}
        <button type="button" class="link" data-mb-revoke="${m.id}|${p}" title="收回这个项目" aria-label="收回 ${p}">×</button></span>`)}</div>`
        : html`<span class="muted small">还没有</span>`;
    const keys = (m.keys || []).length ? html`<div class="chips">${m.keys.map((k) => html`<span class="chip mono" title="${k.type} ${k.comment || ""}">${k.id}${k.project ? ` · 只给 ${k.project}` : ""}
      <button type="button" class="link" data-mb-key-remove="${m.id}|${k.id}" title="去掉这把钥匙" aria-label="去掉钥匙 ${k.id}">×</button></span>`)}</div>` : html`<span class="muted small">—</span>`;
    const off = m.status === "active", k = "toggle:" + m.id;
    const acts = [action({ label: "重设密码", kind: "quiet", data: { "mb-reset": m.id } }),
      m.role !== "guest" && off ? action({ label: "发令牌", kind: "quiet", data: { "mb-token": m.id } }) : "",
      off ? action({ label: "停用", kind: "danger", armed: two.armed(k), confirm: "确认停用（马上踢下线）", data: { "mb-toggle": m.id, "mb-on": "0" } })
        : action({ label: "恢复", data: { "mb-toggle": m.id, "mb-on": "1" } })];
    return [html`<b>${m.name}</b><div class="small muted mono">${m.id}</div>`, role(m), html`${state(m)}${m.sessions ? html`<div class="small muted">${m.sessions} 处登录着</div>` : ""}`, grants, keys, html`${acts}`];
  });
}

function render() {
  const r = S.res;
  if (!r) return empty(S.busy ? "正在读取成员…" : "还没有读取。");
  if (r.ok === false) return part("成员", "", empty(r.error));
  const people = (r.members || []).filter((m) => m.role !== "owner" && m.status === "active");
  const opt = (v, t, cur) => html`<option value="${v}"${v === cur ? " selected" : ""}>${t}</option>`;
  const note = S.note ? part("只显示这一次", "记下来交给本人，关掉就看不到了。", html`<div class="filters"><b>${S.note.what}</b><span class="mono">${S.note.text}</span>${copyBtn(S.note.text)}
    ${action({ label: "我记下了", data: { "mb-note-ok": "1" } })}</div>`) : "";
  const list = part("成员", { note: "谁能进公司舰桥、能看哪些项目。", more: html`<p>停用会马上踢下线，令牌一起作废。</p><p>管理员看得到全部项目。</p><p>访客只能看，不能改、不能用 git。</p>` },
    (r.members || []).length ? table({ cols: [{ th: "成员" }, { th: "角色" }, { th: "状态" }, { th: "能看的项目", wide: true }, { th: "git 钥匙" }, { th: "", act: true }], rows: memberRows(r) })
      : empty("还没有成员。"));
  const projects = [...(r.projects || []).map((p) => p.name), ...(r.known || [])];
  const grant = part("给项目", { note: "选人、选项目，点只读或读写。", more: html`<p>只读：能看、能拉代码。</p><p>读写：还能改项目状态、能推代码。</p>` },
    people.length && projects.length ? html`<div class="filters">
      <select data-mb-field="gm" aria-label="给谁">${opt("", "选一个人", S.gm)}${people.map((m) => opt(m.id, `${m.name}（${m.id}）`, S.gm))}</select>
      <select data-mb-field="gp" aria-label="哪个项目">${opt("", "选一个项目", S.gp)}${projects.map((p) => opt(p, p, S.gp))}</select>
      ${action({ label: "只读", kind: "primary", data: { "mb-grant": "ro" }, disabled: S.saving })}${action({ label: "读写", data: { "mb-grant": "rw" }, disabled: S.saving })}
      ${action({ label: "收回", kind: "quiet", data: { "mb-grant": "-" }, disabled: S.saving })}</div>` : empty(people.length ? "还不知道有哪些项目。" : "先加一个成员。"));
  const add = part("加成员", "填账号和名字，密码自动生成。", html`<div class="filters">
    <input data-mb-field="nid" type="text" placeholder="账号（小写字母开头）" value="${S.nid}" aria-label="账号" autocapitalize="off" spellcheck="false">
    <input data-mb-field="nname" type="text" placeholder="名字" value="${S.nname}" aria-label="名字">
    <select data-mb-field="nrole" aria-label="角色">${Object.entries(r.roles || {}).map(([k, t]) => opt(k, t, S.nrole))}</select>
    ${action({ label: "加上", kind: "primary", data: { "mb-add": "1" }, disabled: S.saving })}</div>`);
  const kpm = (r.members || []).find((m) => m.id === S.km);
  const gitp = part("git 钥匙", "贴一行 ssh 公钥，只能拉授权的仓。员工电脑上的项目笼用「只给一个项目」的钥匙。", html`<div class="filters">
    <select data-mb-field="km" aria-label="谁的钥匙">${opt("", "选一个人", S.km)}${(r.members || []).filter((m) => m.role !== "guest" && m.status === "active").map((m) => opt(m.id, `${m.name}（${m.id}）`, S.km))}</select>
    <select data-mb-field="kp" aria-label="钥匙能用在哪些项目">${opt("", "授权的项目都能用", S.kp)}${(kpm?.role === "owner" ? (r.projects || []).map((p) => p.name) : Object.keys(kpm?.grants || {})).map((p) => opt(p, `只给 ${p}（笼钥匙）`, S.kp))}</select>
    <input data-mb-field="kv" type="text" placeholder="ssh-ed25519 AAAA… 备注" value="${S.kv}" aria-label="ssh 公钥" spellcheck="false">
    ${action({ label: "加钥匙", data: { "mb-key": "1" }, disabled: S.saving })}</div>`);
  const tokens = part("令牌", "给 agent 用；停用成员时一起作废。", (r.tokens || []).length
    ? table({ cols: [{ th: "成员" }, { th: "用途" }, { th: "发出" }, { th: "过期" }, { th: "", act: true }],
      rows: r.tokens.map((t) => [t.member, t.label || "—", ago(t.created), new Date(t.exp * 1000).toLocaleDateString("zh-CN"), action({ label: "收回", kind: "quiet", data: { "mb-token-revoke": t.id } })]) })
    : empty("没有在用的令牌。"));
  const rows = S.audit?.rows || [];
  const audit = part("审计", "谁什么时候看了、拉了、被拒了什么。", html`<div class="filters"><select data-mb-who aria-label="只看谁">${opt("", "所有人", S.who)}${(r.members || []).map((m) => opt(m.id, m.name, S.who))}</select>
    <span class="muted small">最近 ${rows.length} 条</span></div>
    ${rows.length ? table({ cols: [{ th: "时间" }, { th: "谁" }, { th: "做了什么" }, { th: "什么", wide: true }, { th: "地址" }],
      rows: rows.map((x) => [ago(x.t), x.who, x.ok === false ? pill("crit", ACT[x.act] || x.act) : ACT[x.act] || x.act, html`<span class="mono small">${x.what || "—"}</span>`, html`<span class="mono small">${x.ip || "—"}</span>`]) })
      : empty("还没有记录。")}`);
  return html`${note}${list}${grant}${add}${gitp}${tokens}${audit}`;
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("input", (e) => { const f = e.target.dataset?.mbField; if (c.active() && f) S[f] = e.target.value; });   // 边填边记，不重画（免得丢焦点）
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const t = e.target;
    if (t.dataset?.mbField) S[t.dataset.mbField] = t.value;
    if (t.dataset?.mbField === "km") { S.kp = ""; c.rerender(); }   // 换了人：「只给哪个项目」的选项跟着换成他的授权
    if ("mbWho" in (t.dataset || {})) { S.who = t.value; get("/api/members/audit?n=200" + (S.who ? "&member=" + encodeURIComponent(S.who) : "")).then((a) => { S.audit = a; c.rerender(); }).catch(() => {}); }
  });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest?.("[data-mb-grant],[data-mb-revoke],[data-mb-add],[data-mb-reset],[data-mb-token],[data-mb-token-revoke],[data-mb-toggle],[data-mb-key],[data-mb-key-remove],[data-mb-note-ok]");
    if (!b) return;
    const d = b.dataset;
    if (d.mbNoteOk) { S.note = null; return c.rerender(); }
    if (d.mbGrant) {
      if (!S.gm || !S.gp) { window.toast?.("先选人和项目"); return; }
      return act(c, "/api/members/grant", { member: S.gm, project: S.gp, level: d.mbGrant === "-" ? "" : d.mbGrant }, () => window.toast?.(d.mbGrant === "-" ? "收回了" : "给了"));
    }
    if (d.mbRevoke) { const [member, project] = d.mbRevoke.split("|"); return act(c, "/api/members/grant", { member, project, level: "" }, () => window.toast?.(`收回了 ${project}`)); }
    if (d.mbAdd) {
      const pw = newPassword(), id = S.nid.trim();
      return act(c, "/api/members/add", { id, name: S.nname.trim(), role: S.nrole, password: pw }, () => { S.note = { what: `${id} 的初始密码`, text: pw }; S.nid = S.nname = ""; });
    }
    if (d.mbReset) { const pw = newPassword(); return act(c, "/api/members/password", { member: d.mbReset, new: pw }, () => { S.note = { what: `${d.mbReset} 的新密码`, text: pw }; }); }
    if (d.mbToken) return act(c, "/api/members/token", { member: d.mbToken, label: "agent" }, (j) => { S.note = { what: `${d.mbToken} 的令牌（Authorization: Bearer）`, text: j.token }; });
    if (d.mbTokenRevoke) return act(c, "/api/members/token/revoke", { id: d.mbTokenRevoke }, () => window.toast?.("令牌收回了"));
    if (d.mbToggle) {
      const k = "toggle:" + d.mbToggle;
      if (d.mbOn === "0" && !two.armed(k)) return two.arm(k);
      two.clear();
      return act(c, "/api/members/status", { member: d.mbToggle, active: d.mbOn === "1" }, () => window.toast?.(d.mbOn === "1" ? "恢复了（要重新登录）" : "停用了，已踢下线"));
    }
    if (d.mbKey) {
      if (!S.km || !S.kv.trim()) { window.toast?.("先选人、贴公钥"); return; }
      return act(c, "/api/members/key", { member: S.km, key: S.kv.trim(), project: S.kp }, () => { S.kv = ""; S.kp = ""; window.toast?.("钥匙加上了：重新生成 authorized_keys 才生效"); });
    }
    if (d.mbKeyRemove) { const [member, id] = d.mbKeyRemove.split("|"); return act(c, "/api/members/key/remove", { member, id }, () => window.toast?.("钥匙去掉了，马上不能用（authorized_keys 下次生成时清掉这一行）")); }
  });
}

function hold() { return !!(S.nid || S.nname || S.kv); }   // 正填着：自动刷新先别重画

export default { id: "members", load, render, mount, hold };

// 「成员」页（公司舰桥，members_enabled 打开时才有，只有管理员看得到；见 members.py、docs/decisions/2026-11-16-成员与项目隔离.md）：
// 加成员、给 / 收回项目、停用、发令牌、加 git 钥匙、看审计。全是点按操作；密码、令牌由页面生成或服务端发，只显示一次。
// 不在 core/shell.js 的 PAGES 里：app.js 的 loadUi() 看到 /api/ui 带 members 且是管理员时才动态载入这一页。
// 接口：GET /api/members、/api/members/audit?n=&member=；POST /api/members/add|status|grant|token|token/revoke|key|key/remove|password（X-Bridge，只有管理员）。
import { html } from "../core/dom.js";
import { ago } from "../core/text.js";
import { part, empty, table, action, pill, twoClick } from "../core/ui.js";
import { copyBtn } from "../core/fmt.js";

const S = { res: null, audit: null, auditWho: "", auditBusy: false, auditErr: "", busy: false, saving: false, refreshSeq: 0, auditSeq: 0, note: null, who: "", gm: "", gp: "", km: "", kp: "", keyStatus: "", receipt: null, stale: false, nid: "", nname: "", nrole: "member" };
const ACT = { login: "登录", "login-fail": "登录没成", logout: "退出", view: "看了", post: "改了", deny: "被拒", pull: "拉了", push: "推了", add: "加了成员",
  grant: "给了项目", revoke: "收回项目", disable: "停用", enable: "恢复", token: "发令牌", "token-revoke": "收回令牌", key: "加钥匙", "key-remove": "去掉钥匙",
  password: "改密码", project: "登记项目", "project-remove": "去掉项目" };
let ctx = null;
const two = twoClick(() => ctx?.rerender());

function newPassword() {   // 发给成员的初始密码：16 个不易看错的字母数字，四个一组
  const a = new Uint8Array(16); crypto.getRandomValues(a);
  return Array.from(a, (x) => "abcdefghjkmnpqrstuvwxyz23456789"[x % 31]).join("").replace(/(.{4})(?!$)/g, "$1-");
}

export function applyMembersRefresh(prev, next, reqSeq, latestSeq) {
  if (Number.isInteger(reqSeq) && Number.isInteger(latestSeq) && reqSeq < latestSeq) {
    return { res: prev, ok: false, stale: true };
  }
  if (next && next.ok !== false && Array.isArray(next.members)) {
    return { res: next, ok: true };
  }
  return { res: prev, ok: false, error: next?.error || "刷新成员表失败" };
}

export function applyAuditRefresh(prev, next, who, reqSeq, latestSeq) {
  if (Number.isInteger(reqSeq) && Number.isInteger(latestSeq) && reqSeq < latestSeq) {
    return { ...prev, ok: false, stale: true };
  }
  if (next && next.ok !== false && Array.isArray(next.rows)) {
    return { audit: next, auditWho: who, auditBusy: false, auditErr: "", ok: true };
  }
  const sameWho = prev?.auditWho === who;
  return {
    audit: sameWho ? (prev?.audit ?? null) : null,
    auditWho: who,
    auditBusy: false,
    auditErr: next?.error || "读取失败",
    ok: false,
  };
}

// 通用 get/post 不保留 HTTP 状态。403 必须撤掉旧名单，503 则保留上次结果并明确标旧。
async function memberRequest(url, body) {
  const res = await fetch(url, body ? {
    method: "POST", headers: { "Content-Type": "application/json", "X-Bridge": "1" }, body: JSON.stringify(body),
  } : { cache: "no-store" });
  if (res.status === 401) location.reload();
  if (res.status === 401 || res.status === 403) return { denied: true };
  const data = await res.json();
  if (res.status >= 400) return { ok: false, error: data?.error };
  return data;
}

function denied(c) {
  ++S.refreshSeq; ++S.auditSeq;
  S.res = { ok: false, error: "没有成员管理权限，请用管理员账号重新登录。" };
  S.audit = S.note = S.receipt = null;
  S.who = S.auditWho = S.km = S.kp = S.keyStatus = S.gm = S.gp = S.nid = S.nname = "";
  S.saving = S.busy = S.auditBusy = false;
  S.auditErr = "没有成员管理权限";
  c.rerender();
}

async function readAudit(c) {
  const who = S.who, seq = ++S.auditSeq;
  if (S.auditWho !== who) S.audit = null;
  S.auditWho = who;
  S.auditBusy = true;
  S.auditErr = "";
  c.rerender();
  const rows = await memberRequest("/api/members/audit?n=200" + (who ? "&member=" + encodeURIComponent(who) : ""))
    .catch((e) => ({ ok: false, error: e?.message || "请重试" }));
  if (seq !== S.auditSeq) return;
  if (rows?.denied) return denied(c);
  const next = applyAuditRefresh(S, rows, who, seq, S.auditSeq);
  S.audit = next.audit; S.auditBusy = false; S.auditErr = next.auditErr;
  if (!keyDraft()) c.rerender();
}

async function readMembers(c) {
  const reqSeq = ++S.refreshSeq;
  S.busy = true;
  const data = await memberRequest("/api/members").catch(() => null);
  const next = applyMembersRefresh(S.res, data, reqSeq, S.refreshSeq);
  if (next.stale) return;
  if (data?.denied) return denied(c);
  if (next.ok && S.stale) S.keyStatus = "";
  S.stale = !next.ok;
  S.busy = false;
  if (next.ok) S.res = next.res;
  else if (!Array.isArray(S.res?.members)) S.res = { ok: false, error: next.error };
  else window.toast?.("成员表读取失败，暂时显示上次结果");
  c.rerender();
}

function load(c, force) {
  if (S.saving || (!force && S.busy)) return;
  return Promise.allSettled([readMembers(c), readAudit(c)]);
}

async function act(c, url, body, done) {
  if (S.saving) return;
  S.saving = "member"; c.rerender();
  const seq = S.refreshSeq;
  const result = await memberRequest(url, body).catch(() => null);
  if (seq !== S.refreshSeq) return;
  if (result?.denied) return denied(c);
  S.saving = false;
  if (!result?.ok) {
    window.toast?.("没做成：" + (result?.error || "请重试"));
    return c.rerender();
  }
  done?.(result);
  if (url === "/api/members/key/remove" && S.receipt?.id === body.id) S.receipt = null;
  load(c, true);
}

const canAddKey = (m) => m?.status === "active" && (m.role === "owner" || m.role === "member");
const scopes = (m, r) => m?.role === "owner" ? (r.projects || []).map((p) => p.name) : Object.keys(m?.grants || {});
const keyDraft = () => !!globalThis.document?.querySelector?.('[data-mb-field="kv"]')?.value.trim();

async function addKey(c, input) {
  const member = S.km, project = S.kp;
  if (S.saving || S.busy || S.stale || !member || !input || input.disabled) return;
  const key = input.value.trim();
  input.value = "";
  S.receipt = null;
  if (!/^(ssh-|ecdsa-|sk-)/.test(key) || key.includes("PRIVATE KEY")) {
    S.keyStatus = "未提交。请粘贴一整行 SSH 公钥，切勿粘贴私钥。";
    return c.rerender();
  }

  // 登记接口也能为停用成员写记录。发送前重查成员与授权，之后只按回执编号复核。
  const seq = ++S.refreshSeq;
  S.saving = "key";
  S.keyStatus = "正在核对成员和授权…";
  c.rerender();
  const fresh = await memberRequest("/api/members").catch(() => null);
  if (seq !== S.refreshSeq) return;
  if (fresh?.denied) return denied(c);
  const next = applyMembersRefresh(S.res, fresh);
  S.res = next.res;
  S.stale = !next.ok;
  const m = S.res.members.find((x) => x.id === member);
  if (!next.ok || !canAddKey(m) || (project && !scopes(m, S.res).includes(project))) {
    S.saving = false;
    S.keyStatus = !next.ok ? "未提交。成员读取失败，请重新读取。" : "未提交。成员状态或授权已变化，请重新选择。";
    return c.rerender();
  }

  S.keyStatus = "正在提交登记…";
  c.rerender();
  const result = await memberRequest("/api/members/key", { member, project, key }).catch(() => null);
  if (seq !== S.refreshSeq) return;
  if (result?.denied) return denied(c);
  S.saving = false;
  if (result?.ok === true) {
    S.receipt = { member, project, id: result.id };
    S.keyStatus = "";
  } else {
    S.keyStatus = result?.ok === false ? "登记请求失败。请检查公钥格式、是否重复和项目授权。" : "未收到登记回执。请核对成员的钥匙清单，避免重复提交。";
  }
  load(c, true);
}

const role = (m) => pill(m.role === "owner" ? "run" : m.role === "guest" ? "idle" : "ok", m.role_name || m.role);
const state = (m) => (m.status === "active" ? pill("ok", "在用") : pill("crit", "停用"));
// 与成员注册表的实际权限一致。旧 rw 等同 merge，访客始终只能看。
function grantLabel(m, level, levels) {
  if (!level) return "未授权";
  if (m.role === "guest") return "只读（访客）";
  if (level === "rw" || level === "merge") return "可合并";
  if (level === "handback") return "可交回";
  return level === "ro" ? "只读" : levels?.[level] || level;
}

function keyCount(m) {
  if (!Array.isArray(m.keys)) return "登记数未知";
  return `${S.stale || S.busy ? "上次读取" : "已登记"} ${m.keys.length} 把`;
}

function keyFeedback(m) {
  if (S.keyStatus && S.saving) return S.keyStatus;
  const rec = S.receipt;
  if (S.busy) return rec ? "已提交，正在重新读取登记记录…" : "正在重新读取成员…";
  if (S.stale) return rec ? "已提交，但重新读取失败。请先重新读取，避免重复提交。" : S.keyStatus || "读取失败。请先重新读取成员。";
  if (rec && rec.member === S.km && rec.project === S.kp) {
    if (typeof rec.id !== "string" || !/^[a-f0-9]{12}$/.test(rec.id)) return "已提交，但回执缺少有效编号。请核对成员的钥匙清单。";
    const found = Array.isArray(m?.keys) && m.keys.some((k) => k.id === rec.id && (k.project || "") === rec.project);
    if (found && !canAddKey(m)) return "已查到登记，但该成员不能使用 Git。";
    if (found && rec.project && !scopes(m, S.res).includes(rec.project)) return "已查到登记，但该成员已失去项目授权。";
    if (found) return `服务端已确认登记 ${rec.id}。`;
    return "已提交，重新读取时未在该成员和项目范围内查到这把钥匙。请先核对，避免重复提交。";
  }
  if (S.keyStatus) return S.keyStatus;
  if (!S.km) return "请先选择已启用的成员。";
  if (!canAddKey(m)) return "该成员已停用或不可用，请重新选择。";
  if (S.kp && !scopes(m, S.res).includes(S.kp)) return "项目授权已变化，请重新选择。";
  return "请只粘贴一行 SSH 公钥，切勿粘贴私钥。";
}

function keyPanel(r, opt) {
  const m = r.members.find((x) => x.id === S.km);
  const projects = scopes(m, r);
  const blocked = S.busy || S.saving || S.stale;
  const invalidProject = S.kp && !projects.includes(S.kp);
  const disabled = blocked || !canAddKey(m) || invalidProject;
  const options = r.members.filter(canAddKey);
  return part("git 钥匙", { note: "登记后请等管理员刷新 Git 门卫，再请成员在生成这把公钥的设备上试拉已授权仓库。",
    more: html`<p>登记数量按成员统计。登记钥匙不会增加项目授权。</p><p>员工电脑上的项目笼只选对应项目。</p>` }, html`
    <div class="filters">
      <select data-mb-field="km" aria-label="谁的钥匙"${blocked ? " disabled" : ""}>
        ${opt("", "选择启用成员", S.km)}
        ${S.km && !canAddKey(m) ? html`<option selected disabled value="${S.km}">${S.km}（不可用）</option>` : ""}
        ${options.map((x) => opt(x.id, `${x.name}（${x.id}）`, S.km))}
      </select>
      <select data-mb-field="kp" aria-label="钥匙能用在哪些项目"${blocked || !canAddKey(m) ? " disabled" : ""}>
        ${opt("", "授权的项目都能用", S.kp)}
        ${invalidProject ? html`<option selected disabled value="${S.kp}">${S.kp}（不可用）</option>` : ""}
        ${projects.map((p) => opt(p, `只给 ${p}（笼钥匙）`, S.kp))}
      </select>
      ${m ? html`<span data-mb-key-owner><b>${m.name}（${m.id}）</b> · ${state(m)} · ${keyCount(m)}</span>` : ""}
    </div>
    <div class="filters">
      <input data-mb-field="kv" type="text" placeholder="ssh-ed25519 AAAA… 备注" autocomplete="off" autocapitalize="off" aria-label="ssh 公钥" aria-describedby="mb-key-status" spellcheck="false"${disabled ? " disabled" : ""}>
      ${action({ label: "加钥匙", kind: "primary", data: { "mb-key": "1" }, disabled: true })}
    </div>
    <div id="mb-key-status" role="status" aria-live="polite">${keyFeedback(m)}</div>`,
    action({ label: "重新读取", data: { "mb-key-refresh": "1" }, disabled: S.busy || S.saving }));
}

function memberRows(r) {
  return (r.members || []).map((m) => {
    const grants = m.role === "owner" ? html`<span class="muted small">全部项目</span>`
      : Object.keys(m.grants || {}).length ? html`<div class="chips">${Object.entries(m.grants).map(([p, l]) => html`<span class="chip">${p} · ${grantLabel(m, l, r.levels)}
        <button type="button" class="link" data-mb-revoke="${m.id}|${p}" title="收回这个项目" aria-label="收回 ${p}">×</button></span>`)}</div>`
        : html`<span class="muted small">还没有</span>`;
    const keys = html`<div>${keyCount(m)}${m.status !== "active" ? " · 停用" : ""}</div>${Array.isArray(m.keys) && m.keys.length ? html`<div class="chips">${m.keys.map((k) => html`<span class="chip mono" title="${k.type} ${k.comment || ""}">${k.id}${k.project ? ` · 只给 ${k.project}` : ""}
      <button type="button" class="link" data-mb-key-remove="${m.id}|${k.id}" title="去掉这把钥匙" aria-label="去掉钥匙 ${k.id}">×</button></span>`)}</div>` : ""}`;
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
  const note = S.note ? part("只显示这一次", "记下来交给本人，关掉就看不到了。", html`<div class="filters"><b>${S.note.what}</b><span class="mono">${S.note.text}</span>${copyBtn(S.note.text)}
    ${action({ label: "我记下了", data: { "mb-note-ok": "1" } })}</div>`) : "";
  const opt = (v, t, cur) => html`<option value="${v}"${v === cur ? " selected" : ""}>${t}</option>`;
  const membersList = Array.isArray(r?.members) ? r.members : [];
  const auditMatch = S.audit && S.auditWho === S.who;
  const rows = auditMatch ? (S.audit.rows || []) : [];
  const auditMeta = S.auditBusy ? "正在读取…" : S.auditErr ? "读取失败" : `最近 ${rows.length} 条`;
  const auditBody = S.auditBusy
    ? empty("正在读取审计记录…")
    : S.auditErr
      ? empty(S.auditErr.startsWith("读取失败") ? S.auditErr : `读取失败：${S.auditErr}`)
      : rows.length
        ? table({ cols: [{ th: "时间" }, { th: "谁" }, { th: "做了什么" }, { th: "什么", wide: true }, { th: "地址" }],
          rows: rows.map((x) => [ago(x.t), x.who, x.ok === false ? pill("crit", ACT[x.act] || x.act) : ACT[x.act] || x.act, html`<span class="mono small">${x.what || "—"}</span>`, html`<span class="mono small">${x.ip || "—"}</span>`]) })
        : empty("还没有记录。");
  const extraWho = S.who && !membersList.some((m) => m.id === S.who) ? opt(S.who, S.who, S.who) : "";
  const audit = part("审计", "谁什么时候看了、拉了、被拒了什么。", html`<div class="filters"><select data-mb-who aria-label="只看谁">${opt("", "所有人", S.who)}${extraWho}${membersList.map((m) => opt(m.id, m.name, S.who))}</select>
    <span class="muted small">${auditMeta}</span></div>
    ${auditBody}`);
  if (!r) return html`${note}${part("成员", "", empty(S.busy ? "正在读取成员…" : "还没有读取。"))}${audit}`;
  if (r.ok === false) return html`${note}${part("成员", "", empty(r.error || "读取失败"))}${audit}`;
  const people = (r.members || []).filter((m) => m.role !== "owner" && m.status === "active");
  const list = part("成员", { note: "查看成员角色、登录状态和项目权限。", more: html`<p>停用会马上踢下线，令牌一起作废。</p><p>管理员看得到全部项目。</p><p>访客只能看，不能改、不能用 git。</p>` },
    (r.members || []).length ? table({ cols: [{ th: "成员" }, { th: "角色" }, { th: "状态" }, { th: "能看的项目", wide: true }, { th: "git 钥匙" }, { th: "", act: true }], rows: memberRows(r) })
      : empty("还没有成员。"));
  const projects = [...(r.projects || []).map((p) => p.name), ...(r.known || [])];
  const person = people.find(m => m.id === S.gm);
  const ready = person && projects.includes(S.gp);
  const guest = person?.role === "guest";
  const grant = part("项目授权", "可交回允许提交自己的工作。可合并还允许把改动合入主分支，原有合并检查仍然生效。",
    people.length && projects.length ? html`<div class="filters">
      <select id="mb-gm" data-mb-field="gm" aria-label="给谁">${opt("", "选一个人", S.gm)}${people.map((m) => opt(m.id, `${m.name}（${m.id}）`, S.gm))}</select>
      <select id="mb-gp" data-mb-field="gp" aria-label="哪个项目">${opt("", "选一个项目", S.gp)}${projects.map((p) => opt(p, p, S.gp))}</select>
      <span class="small" role="status">${ready ? `当前权限为${grantLabel(person, person.grants?.[S.gp], r.levels)}` : "先选择成员和项目"}${guest ? "。访客只能查看，不能使用 Git。" : ""}</span>
      ${[["ro", "只读"], ["handback", "可交回"], ["merge", "可合并"], ["-", "收回"]].map(([level, label]) =>
        action({ label, kind: level === "-" ? "quiet" : "", data: { "mb-grant": level },
          disabled: S.saving || S.busy || S.stale || !ready || (guest && (level === "handback" || level === "merge")) }))}</div>` : empty(people.length ? "还不知道有哪些项目。" : "先加一个成员。"));
  const add = part("加成员", "填账号和名字，密码自动生成。", html`<div class="filters">
    <input data-mb-field="nid" type="text" placeholder="账号（小写字母开头）" value="${S.nid}" aria-label="账号" autocapitalize="off" spellcheck="false">
    <input data-mb-field="nname" type="text" placeholder="名字" value="${S.nname}" aria-label="名字">
    <select data-mb-field="nrole" aria-label="角色">${Object.entries(r.roles || {}).map(([k, t]) => opt(k, t, S.nrole))}</select>
    ${action({ label: "加上", kind: "primary", data: { "mb-add": "1" }, disabled: S.saving })}</div>`);
  const gitp = keyPanel(r, opt);
  const tokens = part("令牌", "给 agent 用；停用成员时一起作废。", (r.tokens || []).length
    ? table({ cols: [{ th: "成员" }, { th: "用途" }, { th: "发出" }, { th: "过期" }, { th: "", act: true }],
      rows: r.tokens.map((t) => [t.member, t.label || "—", ago(t.created), new Date(t.exp * 1000).toLocaleDateString("zh-CN"), action({ label: "收回", kind: "quiet", data: { "mb-token-revoke": t.id } })]) })
    : empty("没有在用的令牌。"));
  return html`${note}${list}${grant}${add}${gitp}${tokens}${audit}`;
}

function mount(root, c) {
  ctx = c;
  function leave() {
    const input = root.querySelector('[data-mb-field="kv"]');
    if (input) input.value = "";
    S.km = S.kp = S.keyStatus = "";
    S.receipt = null;
    if (S.saving === "member") return;   // 其余写操作仍按原流程交付一次性密码或令牌
    // 旧页的核对结果不能触发一次新提交，也不能在再次进入时先显示旧名单。
    ++S.refreshSeq; ++S.auditSeq;
    S.saving = S.busy = S.auditBusy = false;
    S.res = S.audit = null;
    S.who = S.auditWho = S.auditErr = "";
    root.getElementById?.("view-members")?.replaceChildren();
  }
  root.addEventListener("bridge:tab", () => { if (!c.active()) leave(); });
  globalThis.addEventListener?.("pagehide", leave);
  globalThis.addEventListener?.("pageshow", (e) => { if (e.persisted && c.active()) load(c, true); });
  root.addEventListener("input", (e) => {
    const t = e.target, f = t.dataset?.mbField;
    if (!c.active() || !f) return;
    // 公钥只留在当前输入框，既不放进 S，也不回填到 HTML 或请求失败的信息里。
    if (f === "km" || f === "kp") return;
    if (f !== "kv") { S[f] = t.value; return; }
    S.keyStatus = "";
    S.receipt = null;
    const ready = !t.disabled && !!t.value.trim();
    root.querySelector("[data-mb-key]").disabled = !ready;
    root.querySelector("#mb-key-status").textContent = ready ? "尚未提交。切换成员或项目会清空输入。" : "请粘贴一行 SSH 公钥。";
  });
  root.addEventListener("change", (e) => {
    if (!c.active()) return;
    const t = e.target, f = t.dataset?.mbField;
    if (f && f !== "kv") S[f] = t.value;
    if (f === "gm" || f === "gp") c.rerender();
    if (f === "km" || f === "kp") {
      if (f === "km") S.kp = "";
      S.keyStatus = "";
      S.receipt = null;
      c.rerender();
    }
    if ("mbWho" in (t.dataset || {})) { S.who = t.value; readAudit(c); }
  });
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest?.("[data-mb-grant],[data-mb-revoke],[data-mb-add],[data-mb-reset],[data-mb-token],[data-mb-token-revoke],[data-mb-toggle],[data-mb-key],[data-mb-key-refresh],[data-mb-key-remove],[data-mb-note-ok]");
    if (!b) return;
    const d = b.dataset;
    if (d.mbNoteOk) { S.note = null; return c.rerender(); }
    if (d.mbGrant) {
      if (S.busy || S.stale || b.disabled) return;
      if (!S.gm || !S.gp) { window.toast?.("先选人和项目"); return; }
      const member = S.gm, project = S.gp;
      return act(c, "/api/members/grant", { member, project, level: d.mbGrant === "-" ? "" : d.mbGrant },
        () => window.toast?.(`${member} · ${project} · ${d.mbGrant === "-" ? "已收回" : b.textContent}`));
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
    if (d.mbKeyRefresh) { S.keyStatus = ""; return load(c, true); }
    if (d.mbKey) return addKey(c, root.querySelector('[data-mb-field="kv"]'));
    if (d.mbKeyRemove) { const [member, id] = d.mbKeyRemove.split("|"); return act(c, "/api/members/key/remove", { member, id }, () => window.toast?.("钥匙去掉了，马上不能用（authorized_keys 下次生成时清掉这一行）")); }
  });
}

function hold() { return !!(S.nid || S.nname || keyDraft()); }   // 正填着：自动刷新先别重画

export default { id: "members", load, render, mount, hold };

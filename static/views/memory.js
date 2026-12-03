// 「记忆」页（新结构，总计划 M8；老的是 static/memory.js）：项目共享记忆（Hy-Memory，中枢 kit-memory）：agent 为一个项目写下的结论、决定。
// GET /api/memory/projects、GET /api/memory?project=&q=、POST /api/memory/delete {project, id}、/api/memory/tidy_plan|tidy_apply。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T } from "../core/text.js";
import { part, empty, table, action, twoClick } from "../core/ui.js";
import { hostChip } from "../core/fmt.js";

const S = { projects: null, project: "", q: "", res: null, busy: false, err: "", plan: null, tidying: "", model: "cloud-mini" };
let ctx = null;
const two = twoClick(() => ctx?.rerender());
const when = (t) => (t ? String(t).replace("T", " ").slice(0, 16) : "—");

async function load(c, force) {
  if (S.busy) return;
  S.busy = true;
  try {
    if (force || !S.projects) S.projects = (await get("/api/memory/projects")).projects || {};
    if (!S.project) S.project = Object.entries(S.projects).sort((a, b) => (b[1].at || 0) - (a[1].at || 0))[0]?.[0] || "";
    S.res = S.project ? await get(`/api/memory?project=${encodeURIComponent(S.project)}${S.q ? "&q=" + encodeURIComponent(S.q) : ""}&limit=100`) : null;
    S.err = S.res && !S.res.ok ? S.res.error : "";
  } catch (e) { S.err = "读取失败：" + e.message; }
  S.busy = false; c.rerender();
}

function items() {
  if (!S.project) return empty("选一个项目，或在上面填项目键（项目页那套，例 name:orca-room）。");
  if (S.err) return html`<div class="small crit">${S.err}</div>`;
  const xs = S.res?.items || [];
  if (!xs.length) return empty(S.q ? "没有相关记忆。" : "这个项目还没有记忆。");
  return table({ cols: [{ th: "记忆", wide: true }, { th: "谁写的" }, { th: "时间", cls: "small" }, { th: "", act: true }], rows: xs.map((x) => [
    html`${x.text}${x.pending ? html` <span class="muted small">待写入（每 10 分钟分批去重合并后进记忆库）</span>` : ""}${x.score != null && S.q ? html` <span class="muted small">相关 ${Number(x.score).toFixed(2)}</span>` : ""}`,
    hostChip(x.caller || "?"), when(x.at), action({ label: "删除", kind: "danger", data: { "mm2-del": x.id }, armed: two.armed(x.id), confirm: "确认删除" })]) });
}

function access() {
  const p = S.project || "name:<项目>";
  const claude = JSON.stringify({ mcpServers: { "kit-memory": { command: "python3", args: ["<agent-kit 的绝对路径>/bin/kit-memory", "mcp"],
    env: { KIT_MEMORY_PROJECT: p, KIT_MEMORY_CALLER: "<机器>·claude" } } } }, null, 2);
  const codex = `[mcp_servers.kit-memory]\ndefault_tools_approval_mode = "approve"   # 不然写入每次要人点\ntool_timeout_sec = 300   # 本机模型闲置会停，冷启动一两分钟\ncommand = "python3"\nargs = ["<agent-kit 的绝对路径>/bin/kit-memory", "mcp"]\nenv = { KIT_MEMORY_PROJECT = "${p}", KIT_MEMORY_CALLER = "<机器>·codex" }`;
  const box = (title, txt) => html`<div class="card"><p class="small"><b>${title}</b> ${action({ label: T.copy, kind: "quiet", data: { "mm2-copy": txt } })}</p><pre class="doc">${txt}</pre></div>`;
  return html`<div class="grid2">${box("Claude Code：项目根的 .mcp.json", claude)}${box("Codex：项目的 .codex/config.toml", codex)}</div>
    <details class="small"><summary>还要注意的几点</summary><ul class="md"><li>工具：memory_search（开工前查）、memory_add（写一条结论或决定，写清为什么，不写密钥）、memory_list。</li>
    <li>路径写绝对路径，~ 不展开。</li><li>claude 还要在项目的 .claude/settings.local.json 里加 "enabledMcpjsonServers": ["kit-memory"]；codex 要项目已信任。</li>
    <li>其他机器经舰桥读写。</li></ul></details>`;
}

function tidyBox() {   // 「整理」：先给计划，你确认了才改
  const p = S.plan;
  if (!p) return html`<p class="muted small">「整理」合并重复、删掉过时的，你确认了才改。</p>`;
  if (!p.merge.length && !p.drop.length) return empty("没有要合并或删的。");
  return html`<div class="card">${p.merge.length ? html`<p class="small">合并 ${p.merge.length} 组：</p><ol class="md small">${p.merge.map((x) => html`<li><b>${x.text}</b><div class="muted small">合并自：${x.old.join(" ／ ")}</div></li>`)}</ol>` : ""}
    ${p.drop.length ? html`<p class="small">删除 ${p.drop.length} 条：</p><ul class="md small">${p.drop.map((x) => html`<li>${x.text} <span class="muted small">— ${x.why}</span></li>`)}</ul>` : ""}
    <div class="filters">${action({ label: S.tidying === "apply" ? "…" : "确认执行", kind: "primary", data: { "mm2-apply": "1" }, disabled: !!S.tidying })}${action({ label: "不整理了", kind: "quiet", data: { "mm2-cancel": "1" } })}</div></div>`;
}

function render() {
  if (!S.projects && !S.busy && !S.err) return empty(T.notLoaded);
  const opts = Object.entries(S.projects || {}).sort((a, b) => (b[1].at || 0) - (a[1].at || 0)).map(([k, v]) => html`<option value="${k}"${k === S.project ? " selected" : ""}>${k}（${v.n} 条）</option>`);
  const head = html`<div class="filters">
    <input type="text" id="mm2-project" list="mm2-projects" placeholder="项目键，如 name:orca-room" value="${S.project}" aria-label="项目键"><datalist id="mm2-projects">${opts}</datalist>
    <input type="search" id="mm2-q" placeholder="按意思找（如：为什么不用 ACP、部署怎么走）" value="${S.q}" aria-label="检索记忆">
    ${action({ label: S.busy ? "…" : "查", data: { "mm2-go": "1" } })}
    ${action({ label: S.tidying === "plan" ? "整理中…" : "整理", data: { "mm2-tidy": "1" }, disabled: !S.project || !!S.tidying })}
    <select id="mm2-model" aria-label="整理用哪个模型"><option value="cloud-mini"${S.model === "cloud-mini" ? " selected" : ""}>用云端（OpenAI 额度）</option>
      <option value="local-qwen"${S.model === "local-qwen" ? " selected" : ""}>用本地模型（会拉起中枢的 Strata）</option></select>
    <span class="muted small">${S.res?.items ? `${S.res.items.length} 条` : ""}</span></div>`;
  return html`${part("记忆", { note: "", more: html`<p>协作室和 Orca 里的 agent 都读写这一份。</p>` },
    html`${head}${tidyBox()}<div id="mm2-list">${items()}</div>`)}
    ${part("接入", "给 agent 用的配置，放进项目里。", access())}`;
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("keydown", (e) => {
    if (c.active() && e.key === "Enter" && ["mm2-q", "mm2-project"].includes(e.target.id)) document.querySelector("[data-mm2-go]")?.click();
  });
  root.addEventListener("click", async (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-mm2-go],[data-mm2-del],[data-mm2-copy],[data-mm2-tidy],[data-mm2-apply],[data-mm2-cancel]");
    if (!b) return;
    const d = b.dataset;
    if ("mm2Cancel" in d) { S.plan = null; return c.rerender(); }
    if ("mm2Tidy" in d) {
      S.tidying = "plan"; S.plan = null; S.model = document.getElementById("mm2-model")?.value || "cloud-mini"; c.rerender();
      try { S.plan = (await post("/api/memory/tidy_plan", { project: S.project, model: S.model })).plan; } catch (err) { window.toast?.("没整理成：" + err.message); }
      S.tidying = ""; return c.rerender();
    }
    if ("mm2Apply" in d) {
      S.tidying = "apply"; c.rerender();
      try { const r = await post("/api/memory/tidy_apply", { project: S.project, plan: S.plan }); window.toast?.(`整理好了：新写 ${r.added} 条，删 ${r.deleted} 条`); S.plan = null; }
      catch (err) { window.toast?.("没改成：" + err.message); }
      S.tidying = ""; return load(c, true);
    }
    if ("mm2Copy" in d) { try { await navigator.clipboard.writeText(d.mm2Copy); window.toast?.(T.copied); } catch { window.toast?.(T.copyFail); } return; }
    if ("mm2Go" in d) {
      S.project = (document.getElementById("mm2-project")?.value || "").trim();
      S.q = (document.getElementById("mm2-q")?.value || "").trim();
      two.clear(); return load(c);
    }
    const id = d.mm2Del;
    if (!two.armed(id)) return two.arm(id);   // 点两下才删
    try { await post("/api/memory/delete", { project: S.project, id }); window.toast?.("删了一条"); two.clear(); load(c, true); }
    catch (err) { window.toast?.("没删掉：" + err.message); }
  });
}

export default { id: "memory", load, render, mount };

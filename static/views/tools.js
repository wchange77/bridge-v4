// 「工具箱」页（新结构，总计划 M8；老的是 app.js 的 viewTools）：各台 kit-tools 的报告（kondo、fclones、dust……）和 restic 备份、项目同步。
// GET /api/tools（各台的工具报告）、GET /api/agentd（各台本机代理：备份、同步）。只列不删。
import { html } from "../core/dom.js";
import { get } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, table } from "../core/ui.js";
import { HOSTS, bytes, hdot } from "../core/fmt.js";

const INFO = [
  ["kondo", "构建产物 / 依赖目录（node_modules、target、build、__pycache__…）", "kondo -n 目录    # 只列；真清理走清理页审批"],
  ["fclones", "重复文件（按内容）", "fclones group --min 50MB 目录"],
  ["dust", "磁盘占用（树形）", "dust -d 2 目录"],
  ["gdu", "磁盘占用（交互）", "gdu 目录"],
  ["czkawka_cli", "相似图片 / 视频、空目录、坏文件", "czkawka_cli image -d 目录"],
  ["restic", "增量备份（去重、可校验）", "restic -r sftp:hub:/var/backups/restic snapshots"],
  ["btop", "系统资源", "btop"],
  ["nvitop", "GPU 和占用 GPU 的进程", "nvitop"],
  ["purrge", "mac 的 AI 磁盘清理：空间不够时提醒，AI 判断哪些能清，你勾选后才删（进废纸篓）", "purrge scan    # 扫完自动打开审查页"],
  ["rtk", "压缩命令输出、给 agent 省 token（Claude、Codex、Gemini 的钩子自动改写命令）", "rtk gain    # 看省了多少"],
];
const S = { t: null, ag: null, busy: false };

async function load(c) {
  if (S.busy) return;
  S.busy = true;
  try { [S.t, S.ag] = await Promise.all([get("/api/tools"), get("/api/agentd").catch(() => null)]); } catch (e) { S.t = { ok: false, error: "读取失败：" + e.message }; }
  S.busy = false; c.rerender();
}

const where = (h) => html`<span>${hdot(h)} ${h}</span>`;

function render() {
  const t = S.t;
  if (!t) return part("工具箱", "", empty(S.busy ? "正在读取各台的工具报告…" : T.notLoaded));
  if (!t.ok) return part("工具箱", "", empty(t.error || "读取失败"));
  const R = t.reports || {}, AG = S.ag?.agentd || {};
  const versions = table({ cards: false, cols: [{ th: "工具" }, { th: "做什么", wide: true }, ...HOSTS.map((h) => ({ th: html`${where(h)}<br><span class="muted small">${R[h] ? ago(R[h].collected_at) : "还没报告"}</span>` }))],
    rows: INFO.map(([k, what, how]) => [html`<b class="mono">${k}</b>`, html`<span class="small">${what}</span><br><span class="muted mono small">${how}</span>`,
      ...HOSTS.map((h) => { const v = R[h]?.tools?.[k]; return v ? pill("ok", v) : html`<span class="muted">—</span>`; })]) });
  const purrge = HOSTS.filter((h) => R[h]?.purrge && !R[h].purrge.error).map((h) => { const pg = R[h].purrge;
    return html`<p class="small"><b>purrge · ${h}</b>：剩 ${pg.free} ${pg.belowThreshold ? pill("warn", "快满了") : ""}${pg.lastRun ? "" : "，还没扫过"}。</p>`; });
  const backup = table({ cards: false, cols: [{ th: "机器" }, { th: "备份" }, { th: "最近", cls: "small" }, { th: "结果", wide: true }, { th: "项目同步", cls: "small" }], rows: HOSTS.map((h) => {
    const b = AG[h]?.backup || {}, sy = AG[h]?.sync || {};
    const st = !AG[h] ? pill("warn", "代理没装") : !b.at ? pill("idle", "还没备份") : b.ok ? pill("ok", "成功") : pill("crit", "失败");
    return [where(h), st, b.at ? ago(b.at) : "—", b.ok ? html`快照 <span class="mono">${b.snapshot || ""}</span> · ${b.paths} 个目录 · 新增 ${bytes(b.added || 0)}` : (b.error || ""),
      sy.summary ? Object.entries(sy.summary).map(([k, v]) => `${k} ${v}`).join("、") : "—"];
  }) });
  const kondo = HOSTS.filter((h) => R[h]?.kondo).map((h) => { const k = R[h].kondo;
    const top = (k.top || []).slice(0, 8);
    return html`<article class="card"><h3>${where(h)} ${pill(k.bytes > 5e9 ? "warn" : "ok", bytes(k.bytes || 0))}</h3><div class="muted small">${k.projects} 个项目里能清，查了 ${k.roots} 份工作副本</div>
      ${top.length ? table({ cards: false, cols: [{ th: "项目", wide: true }, { th: "类型" }, { th: "最后改动", cls: "small" }, { th: "可清的目录", cls: "small" }, { th: "大小", cls: "r" }],
        rows: top.map((it) => [html`<span class="mono small">${it.path}</span>`, it.kind, it.age || "", (it.dirs || []).map((d) => d.name).join("、"), bytes(it.bytes)]) })
        : empty("没有一个月没动、能清的构建产物")}</article>`; });
  const dust = HOSTS.filter((h) => R[h]?.dust).map((h) => html`<article class="card"><h3>${where(h)}</h3>${Object.entries(R[h].dust).map(([m, d]) => d.error
    ? html`<div class="small muted">${m}：${d.error}</div>`
    : html`<h4 class="mini-h">${m} · ${bytes(d.bytes || 0)}</h4>${table({ cards: false, cols: [{ th: "目录", wide: true }, { th: "大小", cls: "r" }], rows: (d.top || []).slice(0, 8).map((x) => [html`<span class="mono small">${x.name}</span>`, bytes(x.bytes)]) })}`)}</article>`);
  const fc = HOSTS.filter((h) => R[h]?.fclones).map((h) => { const f = R[h].fclones;
    return f.error ? html`<article class="card"><h3>${h}</h3><div class="small muted">${f.error}</div></article>`
      : html`<article class="card"><h3>${where(h)} ${pill(f.redundant_bytes > 20e9 ? "warn" : "ok", "多余 " + bytes(f.redundant_bytes || 0))}</h3><div class="muted small">${f.groups} 组 ≥50 MB 的重复文件</div>
        ${table({ cards: false, cols: [{ th: "每份", cls: "r" }, { th: "在哪几处", wide: true }], rows: (f.top || []).slice(0, 6).map((g) => [bytes(g.size), html`<span class="mono small">${(g.files || []).map((x) => html`${x}<br>`)}</span>`]) })}</article>`; });
  return html`${part("备份和同步", { note: "各台工作副本每天备份到 ubuntu。", more: html`<p>留 7 天、4 周、6 个月。</p>` }, backup)}
    ${part("工具和版本", "各台装的整理工具和版本。", html`${versions}${purrge}`)}
    ${part("能清的构建产物", { note: "一个月没动的项目里，能重新生成的目录。", more: html`<p>node_modules、build、target 这类。只列不删。</p>` }, html`<div class="grid2">${kondo.length ? kondo : empty("还没有 kondo 报告")}</div>`)}
    ${part("最占地方的目录", "每块盘第一层目录的大小。", html`<div class="grid2">${dust.length ? dust : empty("还没有 dust 报告")}</div>`)}
    ${part("重复文件", "≥ 50 MB 的重复文件，每周找一次。", html`<div class="grid2">${fc.length ? fc : empty("本周还没查重")}</div>`)}`;
}

export default { id: "tools", load, render, mount() {} };

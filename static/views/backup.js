// 「备份」页（新结构，总计划 M8；老的是 app.js 的 viewBackup / copyCountTable）：每份数据有几份、在哪；冻结备份；中枢自保（git 镜像、bundle、SMART）；release。
// 数据来自 /api/status（外壳把它传给 render 的第二个参数）。
import { html, raw } from "../core/dom.js";
import { ago } from "../core/text.js";
import { part, pill, empty, table, stats } from "../core/ui.js";
import { HOSTS, bytes, rate, copyBtn, chip, hostChip, md } from "../core/fmt.js";
import { repoNames } from "../core/projects.js";

const S = { all: false };
const yrs = (h) => (h == null ? "—" : h >= 8760 ? `${(h / 8760).toFixed(1)} 年` : `${Math.round(h / 24)} 天`);
const bar = (pct) => raw(`<div class="bar"><i style="width:${Math.max(0, Math.min(100, pct)).toFixed(1)}%"></i></div>`);
// 正本 = /srv/git 现有的仓库（实时）和 hub-protect 镜像过的（每天一次）的并集；几字节大小的是别名软链，不算

export function copies(d) {   // [[组名, [[数据, 大小, 几份, 在哪（chips）], …], 底下的按钮?], …]
  const b = d.backup || { items: [] }, p = d.protect || {}, rel = d.releases, mirrors = p.git || [];
  const live = b.items.filter((i) => i.state !== "discard");
  const freeze = HOSTS.map((h) => {   // 冻结备份：原件在那台本机，副本在 ubuntu 的 data_1
    const its = live.filter((i) => i.host === h); if (!its.length) return null;
    const done = its.filter((i) => i.state === "done").length;
    return [`${h} 整理前的原状`, its.reduce((a, i) => a + i.size, 0), 1 + (done ? 1 : 0),
      [chip("", `${h} 本机（原件）`), done ? chip("ok", `ubuntu data_1 冻结备份 ${done}/${its.length} 项`) : "", done < its.length ? chip("run", `${its.length - done} 项还在备份`) : ""]];
  }).filter(Boolean);
  const work = {};   // 正本仓库 → 有工作副本的机器
  for (const [h, x] of Object.entries(d.projects_live || {})) for (const r of x.repos || []) if (r.server_repo) (work[r.server_repo] ||= new Set()).add(h);
  const relBy = {}; for (const r of rel?.items || []) (relBy[r.project] ||= []).push(r);
  const gitRows = repoNames(d).map((name) => {
    const g = (d.git || []).find((x) => x.name === name) || {}, m = mirrors.find((x) => x.name === name), hosts = [...(work[name] || [])].sort(), rels = relBy[name] || [];
    return [name, g.size ?? m?.mirror_bytes, 1 + (m?.ok ? 1 : 0) + (rels.length ? 1 : 0) + hosts.length,
      [chip("", "ubuntu SSD 正本"), m ? (m.ok ? chip("ok", `data_1 镜像${m.bundles ? ` + ${m.bundles} 个 bundle` : ""}`) : chip("crit", "镜像失败", m.error)) : chip("miss", "还没镜像（每天一次）"),
        rels.length ? chip("ok", `release ${rels.length} 版`) : "", ...hosts.map((h) => chip("", `${h} 工作副本`))]];
  }).sort((a, b) => a[2] - b[2] || a[0].localeCompare(b[0], "en", { sensitivity: "base" }));   // 份数少的（最危险的）在前
  const cut = !S.all && gitRows.length > 12;
  const dir = (name) => (p.dirs || []).find((x) => x.name === name);
  const mirror = (x) => (x ? chip(x.ok ? "ok" : "crit", x.ok ? "data_1 镜像" : "镜像失败", x.error) : chip("miss", "没有镜像"));
  return [["冻结备份", freeze],
    [`git 正本 · ${gitRows.length} 个`, cut ? gitRows.slice(0, 12) : gitRows,
      gitRows.length > 12 ? html`<button type="button" class="link small" data-bk-all="1">${cut ? `显示全部 ${gitRows.length} 个仓库（现在只列份数最少的 12 个）` : "只列份数最少的 12 个"}</button>` : ""],
    ["其他", [["release 暂存区 /srv/releases", rel ? (rel.items || []).reduce((a, r) => a + r.size, 0) : null, 1 + (dir("releases")?.ok ? 1 : 0),
      [chip("", "ubuntu /srv/releases"), mirror(dir("releases")), chip("miss", "外置盘：还没有")]],
      ["同步盘 /home/ssd/sync", dir("sync")?.bytes, 1 + (dir("sync")?.ok ? 1 : 0), [chip("", "ubuntu SSD"), mirror(dir("sync"))]]]]];
}

function copyTable(d) {
  const rows = copies(d).filter(([, list]) => list.length).map(([g, list, more]) => html`<tr class="sub"><td colspan="4"><b>${g}</b></td></tr>
    ${list.map(([what, size, n, places]) => html`<tr><td>${what}</td><td class="r">${size == null ? "—" : bytes(size)}</td><td class="r"><b class="${n <= 1 ? "crit" : ""}">${n}</b> 份</td><td><div class="chips">${places}</div></td></tr>`)}
    ${more ? html`<tr><td colspan="4">${more}</td></tr>` : ""}`);
  return html`<div class="copies"><div class="tbl-wrap"><table class="t"><thead><tr><th>数据</th><th class="r">大小</th><th class="r">几份</th><th>在哪</th></tr></thead><tbody>${rows}</tbody></table></div></div>`;
}

function render(ctx, d = {}) {
  const b = d.backup || { items: [] }, p = d.protect || {}, rel = d.releases;
  const live = b.items.filter((i) => i.state !== "discard"), dead = b.items.filter((i) => i.state === "discard");
  const run = live.filter((i) => i.state === "running"), done = live.filter((i) => i.state === "done");
  const mirrors = p.git || [], smart = p.smart || [];
  const top = stats([[bytes(live.reduce((a, i) => a + i.size, 0)), `冻结备份已写入（${done.length}/${live.length} 项完成）`],
    [run.length ? rate(run.reduce((a, i) => a + (i.rate || 0), 0)) : "—", run.length ? `${run.length} 路备份进行中` : "没有在跑的备份"],
    [raw(`${mirrors.filter((g) => g.ok).length}<small>/${repoNames(d).length}</small>`), `个正本已镜像到 data_1（${ago(p.protected_at)}）`],
    [raw(`${smart.filter((s) => s.passed === true).length}<small>/${smart.length}</small>`), "块中枢硬盘体检通过"],
    [rel ? String((rel.items || []).length) : "—", "个 release 版本"]]);
  const hubDisks = (d.hub?.disks || []).map((k) => chip("", `${k.label} 剩 ${bytes(k.free)}`));
  const order = { running: 0, done: 1 }, maxS = Math.max(1, ...live.map((i) => i.size));
  const sorted = [...live].sort((x, y) => (order[x.state] - order[y.state]) || x.host.localeCompare(y.host) || y.size - x.size);
  const frows = sorted.map((i) => {
    const st = i.state === "running" ? pill("run", "进行中") : [null, 0, 1, 5].includes(i.rc) ? pill("ok", i.rc ? `完成 rc=${i.rc}` : "完成") : pill("warn", `异常 rc=${i.rc}`);
    const parts = i.parts_total ? html`${i.parts_done}/${i.parts_total} 块${i.parts_failed ? html` <span class="warn">失败 ${i.parts_failed}</span>` : ""}${bar(i.parts_done / i.parts_total * 100)}` : i.parts_done != null ? `${i.parts_done} 块` : "";
    return [html`${hostChip(i.host)} ${i.label}`, st, html`${bytes(i.size)}${bar(i.size / maxS * 100)}`, html`${parts}${i.state === "running" ? html`<div>${rate(i.rate)}</div>` : ""}`];
  });
  const SECT = { realloc: "重映射", pending: "待映射", uncorrectable: "不可纠正", media_errors: "介质错误" };
  const srows = smart.map((s) => {
    const badk = Object.keys(SECT).filter((k) => s[k]);
    return [html`<span class="mono">${s.dev}</span>`, html`${s.model || ""}<div class="small muted">${s.size || ""}</div>`,
      html`${s.passed === true ? pill("ok", "通过") : s.passed === false ? pill("crit", "不通过") : pill("warn", "读不到")}${s.error ? html`<div class="small muted">${s.error}</div>` : ""}`,
      html`<span class="${s.temp >= 60 ? "warn" : ""}">${s.temp != null ? s.temp + "°C" : "—"}</span>`, yrs(s.hours),
      badk.length ? html`<span class="warn">${badk.map((k) => `${SECT[k]} ${s[k]}`).join(" · ")}</span>` : s.realloc != null || s.media_errors != null ? "无" : "—",
      s.used_pct != null ? `已用 ${s.used_pct}% · 备用 ${s.spare_pct ?? "—"}% · 写入 ${s.written_tb ?? "—"} TB` : "—"];
  });
  const relBody = !rel ? empty("中枢的 kit-status 还是旧版本，没有带 release 信息（agent-kit 更新后自动出现）。")
    : !(rel.items || []).length ? empty(`还没有 release。项目到重要节点时用 skill release-backup 做一次（打 tag → bundle + 数据包 → ${rel.root}），再用 release-sync 同步到外置盘。`)
    : html`${table({ cols: [{ th: "项目" }, { th: "版本" }, { th: "大小", cls: "r" }, { th: "时间", cls: "r" }, { th: "文件", wide: true }, { th: "", act: true }],
        rows: [...rel.items].sort((a, c) => c.mtime - a.mtime).map((r) => [html`<b>${r.project}</b>`, html`<span class="mono">${r.version}</span>`, bytes(r.size), ago(r.mtime),
          html`<div class="chips">${(r.files || []).map((f) => chip("", f))}</div>`, copyBtn(`${rel.root}/${r.project}/${r.version}`)]) })}
      ${rel.index ? html`<details class="small"><summary>INDEX.md（release-backup 每次追加一行）</summary>${md(rel.index.split("\n").filter((l) => !/^# /.test(l)))}</details>` : ""}`;
  return html`${top}
    ${part("每份数据有几份", { note: "每份数据存了几处，只有一处的标红。", more: html`<p>不同的盘或不同的机器才算两处。外置盘还没接入。</p>` },
      html`${copyTable(d)}${hubDisks.length ? html`<div class="chips"><span class="muted small">ubuntu 存放备份的盘：</span>${hubDisks}</div>` : ""}`)}
    ${part("冻结备份", { note: "整理前各台的原状快照。", more: html`<p>在 ubuntu 的 ${b.root || ""}。</p><p>退出码 1、5 一般是读的时候有文件在变，可以接受。</p>` },
      html`${frows.length ? table({ cols: [{ th: "机器 · 内容", wide: true }, { th: "状态" }, { th: "大小", cls: "r" }, { th: "分块 / 速率", cls: "r small" }], rows: frows,
        rowAttr: (i) => (sorted[i].state === "running" ? 'data-node="run" data-pulse' : "") }) : empty("没有冻结备份。")}
      ${dead.length ? html`<details class="small"><summary>另有 ${dead.length} 个作废的半截包（不计入，共 ${bytes(dead.reduce((a, i) => a + i.size, 0))}）</summary><div class="chips">${dead.map((i) => chip("miss", `${i.host}/${i.label} ${bytes(i.size)}`))}</div></details>` : ""}`)}
    ${part("中枢自保", { note: p.protected_at ? `上次镜像 ${ago(p.protected_at)}，盘还剩 ${bytes(p.dest_free)}。` : "每天在 ubuntu 上跑一次。",
      more: html`<p>每天镜像到 ${p.dest || "data_1"}，只增不删。</p>` },
      mirrors.length ? html`${table({ cols: [{ th: "正本仓库", wide: true }, { th: "镜像" }, { th: "镜像大小", cls: "r" }, { th: "refs", cls: "r" }, { th: "bundle", cls: "r" }, { th: "用时", cls: "r small" }],
        rows: mirrors.map((g) => [html`<b>${g.name}</b>${g.lfs ? html` <span class="chip">LFS</span>` : ""}`, html`${g.ok ? pill("ok", "正常") : pill("crit", "失败")}${g.error ? html`<div class="small crit">${g.error}</div>` : ""}`,
          bytes(g.mirror_bytes), g.refs ?? "—", html`${g.bundles ?? "—"}${g.bundle_error ? html` <span class="warn" title="${g.bundle_error}">打包出错</span>` : ""}`, g.took != null ? g.took + " 秒" : ""]) })}
        ${(p.dirs || []).length ? table({ cols: [{ th: "目录", wide: true }, { th: "镜像" }, { th: "大小", cls: "r" }], rows: p.dirs.map((x) => [html`<span class="mono">${x.src}</span>`,
          html`${x.ok ? pill("ok", "正常") : pill("crit", "失败")}${x.error ? html`<div class="small crit">${x.error}</div>` : ""}`, bytes(x.bytes)]) }) : ""}` : empty("还没有 hub-protect 的结果。"))}
    ${part("硬盘体检", { note: `每块盘的健康${p.smart_at ? `，${ago(p.smart_at)}查的` : ""}。`, more: html`<p>有问题会进「今天」的告警。</p>` },
      srows.length ? table({ cols: [{ th: "盘" }, { th: "型号" }, { th: "结论" }, { th: "温度", cls: "r" }, { th: "通电", cls: "r" }, { th: "坏扇区", cls: "small" }, { th: "固态寿命", cls: "small" }], rows: srows }) : empty("还没有体检结果。"))}
    ${part("Release", { note: "重要节点的快照，可拷到外置盘。", more: html`<p>放在 ubuntu 的 /srv/releases。</p>` }, relBody)}`;
}

function mount(root, c) {
  root.addEventListener("click", (e) => { if (c.active() && e.target.closest("[data-bk-all]")) { S.all = !S.all; c.rerender(); } });
}

export default { id: "backup", load() {}, render, mount };

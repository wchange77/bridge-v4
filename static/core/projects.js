// 舰桥前端新结构（总计划 M8）：项目数据整理——同一个项目在各台的副本归为一组；项目状态的名字和按元数据给的建议。
// 项目页、今天页都用；老的那份在 app.js（projectGroups / STATUS / suggest），tools/test_project_groups.js 两份都测。
export function projectGroups(d) {
  const groups = new Map();
  for (const [host, p] of Object.entries(d.projects_live || {})) {
    for (const r of p.repos || []) {
      const key = r.root ? "root:" + r.root : "name:" + r.name.toLowerCase();
      if (!groups.has(key)) groups.set(key, { key, names: new Set(), copies: [] });
      const g = groups.get(key); g.names.add(r.name); g.copies.push({ ...r, host });
    }
  }
  // 显式接入同一正本的独立历史也归组；保留 root/name 决策键，不迁移已有状态。
  const byHub = new Map();
  for (const [key, g] of groups) {
    const hubs = new Set(g.copies.map((c) => c.hub).filter(Boolean));
    if (hubs.size !== 1) continue;
    const hub = [...hubs][0], primary = byHub.get(hub);
    if (!primary) { byHub.set(hub, g); continue; }
    if (g.copies.some((c) => c.name === hub)) primary.key = g.key;
    for (const name of g.names) primary.names.add(name);
    primary.copies.push(...g.copies);
    groups.delete(key);
  }
  for (const g of groups.values()) {
    g.name = [...g.names].sort((a, b) => a.length - b.length)[0];
    g.latest = Math.max(0, ...g.copies.map((c) => c.head_time || 0));
    g.newest = g.copies.find((c) => c.head_time === g.latest && g.latest);
    g.dirty = g.copies.reduce((a, c) => a + (c.dirty || 0), 0);
    g.ahead = g.copies.reduce((a, c) => a + (c.ahead || 0), 0);
    g.broken = g.copies.some((c) => c.broken);
    g.empty = g.copies.some((c) => !c.head && !c.broken);
    g.server = g.copies.find((c) => c.server_repo)?.server_repo || null;
    g.handoff = g.copies.find((c) => c.handoff?.next?.length)?.handoff || null;
  }
  return [...groups.values()];
}

// 项目决策的状态（agent-kit inventory/project_decisions.json）：[显示的字, 颜色]
export const STATUS = { active: ["在做", "ok"], maintain: ["维护", "run"], archive: ["归档", "idle"], delete: ["删除", "crit"], upstream: ["上游", "idle"], unsure: ["待定", "warn"] };

export function suggest(g) {   // 只按元数据给建议：PROJECT.yaml 的 status、最后提交时间 → [状态, 理由]
  const y = g.copies.map((c) => c.status).find(Boolean);
  const fromYaml = { active: "active", archived: "archive", archive: "archive", paused: "maintain", maintenance: "maintain", upstream: "upstream" }[y];
  if (fromYaml) return [fromYaml, `PROJECT.yaml 写的是 ${y}`];
  if (!g.latest) return ["unsure", "没有任何提交"];
  const days = (Date.now() / 1000 - g.latest) / 86400;
  if (days < 30) return ["active", days < 1 ? "今天还有提交" : `${Math.round(days)} 天前还有提交`];
  if (days < 180) return ["maintain", `${Math.round(days)} 天没提交`];
  return ["archive", `${Math.round(days / 30)} 个月没提交`];
}

// 有正本的仓库名（空仓不算）：备份页、流程页共用（计划 4.4，原来在 views/backup.js）
export const repoNames = (d) => [...new Set([...(d.git || []).filter((g) => !(g.size != null && g.size < 4096)).map((g) => g.name), ...(d.protect?.git || []).map((g) => g.name)])];

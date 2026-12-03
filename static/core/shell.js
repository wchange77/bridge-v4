// 舰桥前端：把 static/views/<页>.js 接进 app.js 的外壳（window.BridgeShell.use），进到哪页才载入哪页（阶段 2）。总计划 M4 起步、M8 搬完；ui_shell 开关和老页面代码 11-12 去掉了。
// 页面模块的约定：export default { id, load(ctx, force), render(ctx, d) → html``, mount(root, ctx) }（mount 只调一次，用事件委托）；
// 可选：hold()（正填着表，自动刷新先别重画）、head(d)（页眉那行数字）。

export const PAGES = ["overview", "live", "monitor", "projects", "flow", "jamie", "roles", "memory", "radar", "tasks", "nodes", "proxy", "net", "env", "backup",
  "activity", "feedback", "roadmap", "files", "space", "clean", "curate", "migrate", "tools", "settings", "plugins"];

const loading = {};
// 进到哪页才载入哪页（计划 4.4、阶段 2）：首屏只载当前这一页，换页时外壳（app.js go）调 BridgeShell.ensure。
export function ensure(id) {
  if (!PAGES.includes(id) || window.BridgeShell?.views?.[id]) return Promise.resolve();
  return (loading[id] ||= import(`../views/${id}.js`).then(
    (m) => { try { window.BridgeShell?.use(id, m.default); } catch (e) { console.error(`页面 ${id} 没接上：`, e); } },
    (e) => { console.error(`页面 ${id} 没载入：`, e); delete loading[id]; }));
}

async function main() {
  if (window.BridgeShell) window.BridgeShell.ensure = ensure;
  await ensure(window.BridgeShell?.current?.() || "overview");
}
main();

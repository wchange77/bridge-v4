// 舰桥前端新结构（总计划 M4）：取数和写操作。写操作一律带 X-Bridge 头；401 = 登录过期，刷新出登录页；ok:false 抛 Error（带服务端的人话）。
export async function get(url) {
  const r = await fetch(url);
  if (r.status === 401) location.reload();
  return r.json();
}
export async function post(url, body = {}) {
  const r = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json", "X-Bridge": "1" }, body: JSON.stringify(body) });
  if (r.status === 401) location.reload();
  const j = await r.json().catch(() => ({ ok: false, error: `HTTP ${r.status}` }));
  if (!j.ok) throw new Error(j.error || `HTTP ${r.status}`);
  return j;
}

// 舰艇的「设备」页（第 3 步「设备看护」）：成员的舰桥和舰艇自己那台报上来的在线情况、磁盘和告警。
// 先状态（三块数字），再清单（告警一行一件，右边「知道了」），细节点开看（设备的每块盘）。
// 只用 createElement / textContent，不拼 HTML。纯函数单独导出，tools/test_core.mjs 用 node 测。

const FLEET = "/api/fleet";
const ALERTS = "/api/vessel/alerts";
const ACK = "/api/vessel/alerts/ack";
const EVERY = 60_000;
const OFFLINE_AFTER = 15 * 60;   // 和内核 alerts.rs 一样：一刻钟没报到算离线
const HOST_DISKS = { data: "数据", db: "数据库", repos: "仓库", shared: "共享文件" };
const TITLES = { disk: "磁盘占用过高", service: "设备服务异常", offline: "设备长时间未报到", device: "设备健康异常" };
const STATES = { online: ["ok", "在线"], offline: ["crit", "离线"], unknown: ["", "未知"] };

/** 设备名 `成员:设备` 拆成标题和归谁；舰艇自己那台叫「舰艇主机」。 */
export function deviceLabel(name, hub) {
  if (hub) return { title: "舰艇主机", owner: "" };
  const text = String(name ?? "");
  const at = text.indexOf(":");
  return at < 0 ? { title: text, owner: "" } : { title: text.slice(at + 1), owner: text.slice(0, at) };
}

/** 盘名：舰艇主机的盘按用途叫；舰桥报的 `disk-1` 只有一块时就叫「磁盘」。 */
export function diskLabel(id, hub, count = 1) {
  const text = String(id ?? "");
  if (hub && Object.hasOwn(HOST_DISKS, text)) return HOST_DISKS[text];
  const n = /^disk-(\d+)$/.exec(text);
  if (n) return count > 1 ? `磁盘 ${n[1]}` : "磁盘";
  return text || "磁盘";
}

export function pct(value) {
  return Number.isFinite(value) ? `${Math.round(value)}%` : "—";
}

export function bytes(n) {
  if (!Number.isFinite(n) || n < 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  let value = n;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) { value /= 1024; i++; }
  return `${value >= 100 || i === 0 ? Math.round(value) : value.toFixed(1)} ${units[i]}`;
}

export function ago(seconds, now = Date.now() / 1000) {
  if (!Number.isFinite(seconds) || seconds <= 0) return "—";
  const d = Math.max(0, now - seconds);
  if (d < 60) return "刚刚";
  if (d < 3600) return `${Math.floor(d / 60)} 分钟前`;
  if (d < 86400) return `${Math.floor(d / 3600)} 小时前`;
  return `${Math.floor(d / 86400)} 天前`;
}

/** 一条告警读成三段：什么事、哪台、细节。 */
export function alertLine(alert, now = Date.now() / 1000) {
  const device = deviceLabel(alert.device, alert.hub);
  const where = device.owner ? `${device.title}（${device.owner}）` : device.title;
  const detail = {
    disk: () => `${diskLabel(alert.item, alert.hub)}用了 ${pct(alert.used_pct)}`,
    offline: () => `最后一次报到在 ${ago(alert.since - OFFLINE_AFTER, now)}`,
    service: () => `服务 ${alert.item}`,
  }[alert.kind]?.() ?? "报上来的状态不是在线";
  return { title: TITLES[alert.kind] || alert.title || "设备异常", where, detail, critical: alert.level === "critical" };
}

/** 没处理的在前（严重的在最前），同一档里新的在前。 */
export function sortAlerts(alerts) {
  const rank = (a) => (a.state === "open" ? 0 : 2) + (a.level === "critical" ? 0 : 1);
  return [...alerts].sort((a, b) => rank(a) - rank(b) || (b.since ?? 0) - (a.since ?? 0));
}

/** 舰艇主机在最前，其余按名字。 */
export function sortDevices(devices) {
  return [...devices].sort((a, b) => Number(Boolean(b.hub)) - Number(Boolean(a.hub)) || String(a.name).localeCompare(String(b.name)));
}

/** 三块数字：要处理的告警、在线几台、最满的那块盘。 */
export function summary(devices, alerts) {
  const open = alerts.filter((a) => a.state === "open");
  let fullest = null;
  for (const device of devices) {
    for (const disk of device.disks || []) {
      if (Number.isFinite(disk.used_pct) && (!fullest || disk.used_pct > fullest.used_pct)) {
        const name = diskLabel(disk.mount, device.hub, (device.disks || []).length);
        fullest = { used_pct: disk.used_pct, where: [deviceLabel(device.name, device.hub).title, name === "磁盘" ? "" : name].filter(Boolean).join(" ") };
      }
    }
  }
  return { open: open.length, critical: open.some((a) => a.level === "critical"),
    online: devices.filter((d) => d.status === "online").length, total: devices.length, fullest };
}

// ---------- 页面 ----------

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

/** 图标从页面里的 <template id="fleet-icon"> 复制一份，换成 #i-<id>。 */
function icon(id) {
  const svg = document.getElementById("fleet-icon").content.firstElementChild.cloneNode(true);
  svg.querySelector("use").setAttribute("href", `#i-${id}`);
  return svg;
}

async function getJSON(url) {
  const response = await fetch(url, { headers: { Accept: "application/json" } });
  if (response.status === 401) throw new Error("登录已经失效，请刷新页面重新登录");
  if (!response.ok) throw new Error(`舰艇暂时没给（${response.status}）`);
  return response.json();
}

function tile(iconId, tone, number, small, label) {
  const node = el("div", `ov-tile ${tone}`);
  const ic = el("span", "ov-tile-ic");
  ic.append(icon(iconId));
  const b = el("b", null, number);
  if (small) b.append(el("small", null, small));
  node.append(ic, b, el("span", null, label));
  return node;
}

function section(id, title, count) {
  const node = el("section", "ov-card");
  node.id = id;
  const head = el("header");
  head.append(el("h2", null, title));
  if (count) head.append(el("span", "ov-count", String(count)));
  node.append(head);
  return node;
}

function alertRow(alert, onAck) {
  const line = alertLine(alert);
  const row = el("div", `ov-row fleet-alert${alert.state === "open" ? "" : " fleet-done"}`);
  row.dataset.alert = alert.id;
  const main = el("div", "ov-row-main fleet-still");
  const ic = el("span", `ov-row-ic${line.critical ? " red" : " fleet-warn"}`);
  ic.append(icon("alert"));
  const text = el("span", "ov-row-t");
  text.append(el("b", null, line.title), ` · ${line.where}`, el("span", "muted", ` · ${line.detail} · ${ago(alert.since)}`));
  main.append(ic, text);
  const act = el("div", "ov-row-act");
  if (alert.state === "open") {
    const button = el("button", "btn sm primary", "知道了");
    button.type = "button";
    button.addEventListener("click", () => onAck(alert.id, button));
    act.append(button);
  } else {
    act.append(el("span", "muted", "已知道"));
  }
  row.append(main, act);
  return row;
}

function diskRow(disk, hub, count) {
  const row = el("div", "disk");
  const meter = el("div", `meter${disk.used_pct >= 95 ? " crit" : disk.used_pct >= 90 ? " warn" : ""}`);
  const fill = el("i");
  fill.style.width = `${Math.min(100, Math.max(0, disk.used_pct ?? 0))}%`;
  meter.append(fill);
  meter.setAttribute("role", "meter");
  meter.setAttribute("aria-valuemin", "0");
  meter.setAttribute("aria-valuemax", "100");
  if (Number.isFinite(disk.used_pct)) meter.setAttribute("aria-valuenow", String(Math.round(disk.used_pct)));
  const used = Number.isFinite(disk.used) && Number.isFinite(disk.total) ? `已用 ${bytes(disk.used)} / 共 ${bytes(disk.total)}` : "量不到";
  row.append(el("span", null, diskLabel(disk.mount, hub, count)), meter, el("span", "num", `${pct(disk.used_pct)} · ${used}`));
  return row;
}

function deviceBody(device, quiet) {
  const disks = device.disks || [];
  const body = el("div", quiet ? "ov-row-b fleet-quiet" : "ov-row-b");
  const list = el("div", "disks");
  if (disks.length) list.append(...disks.map((disk) => diskRow(disk, device.hub, disks.length)));
  else list.append(el("p", "muted", "这台没报磁盘。"));
  body.append(list);
  return body;
}

function deviceRow(device, open) {
  const label = deviceLabel(device.name, device.hub);
  const [tone, state] = STATES[device.status] || STATES.unknown;
  const disks = device.disks || [];
  const fullest = disks.reduce((top, disk) => (Number.isFinite(disk.used_pct) && disk.used_pct > (top ?? -1) ? disk.used_pct : top), null);
  const row = el("div", `ov-row${open ? " open" : ""}`);
  row.dataset.device = device.name;
  const main = el("button", "ov-row-main");
  main.type = "button";
  main.setAttribute("aria-expanded", String(open));
  const ic = el("span", "ov-row-ic");
  ic.append(icon("server"));
  const text = el("span", "ov-row-t");
  text.append(label.title, el("span", "muted", ` · ${[label.owner || (device.hub ? "舰艇自己那台" : ""), `${ago(device.collected_at)}报到`].filter(Boolean).join(" · ")}`));
  const status = el("span", "fleet-state");
  status.append(el("span", `dot ${tone}`), state);
  main.append(ic, text, status);
  const side = el("div", "ov-row-h muted", fullest == null ? "" : `最满 ${pct(fullest)}`);
  row.append(main, side);
  if (open) row.append(deviceBody(device, true));
  return row;
}

/** 点开、收起只动这一行；整页重画（每分钟刷新）时点开的照样开着。 */
function toggleRow(row, device, opened) {
  const open = !opened.has(device.name);
  if (open) opened.add(device.name); else opened.delete(device.name);
  row.classList.toggle("open", open);
  row.querySelector(".ov-row-main")?.setAttribute("aria-expanded", String(open));
  row.querySelector(".ov-row-b")?.remove();
  if (open) row.append(deviceBody(device, false));
}

export function mountFleet(root, { membersLink } = {}) {
  const state = { devices: [], alerts: [], opened: new Set(), error: "", busy: false };

  async function ack(id, button) {
    button.disabled = true;
    button.textContent = "正在记…";
    try {
      const response = await fetch(ACK, { method: "POST", body: JSON.stringify({ id }),
        headers: { "Content-Type": "application/json", "X-Bridge": "1" } });
      if (!response.ok) throw new Error();
      await refresh();
    } catch {
      button.disabled = false;
      button.textContent = "没记上，再点一次";
    }
  }

  function render() {
    const page = el("div", "fleet");
    const head = el("header", "fleet-head");
    head.append(el("h1", null, "设备"), el("p", "muted", "成员的电脑和舰艇自己那台每分钟报一次；一刻钟没报到算离线。"));
    page.append(head);
    if (state.error && !state.devices.length) {
      const empty = el("div", "empty");
      empty.append(el("span", "empty-t", "暂时读不到设备"), el("p", null, state.error));
      const retry = el("button", "btn", "再试一次");
      retry.type = "button";
      retry.addEventListener("click", refresh);
      empty.append(retry);
      page.append(empty);
      root.replaceChildren(page);
      return;
    }
    const sum = summary(state.devices, state.alerts);
    const tiles = el("div", "ov-tiles fleet-tiles");
    tiles.append(
      tile(sum.open ? "alert" : "check", sum.critical ? "red" : "", String(sum.open), "", "要处理的告警"),
      tile("server", sum.online < sum.total ? "red" : "", String(sum.online), ` / ${sum.total}`, "在线"),
      tile("env", sum.fullest?.used_pct >= 95 ? "red" : "", sum.fullest ? pct(sum.fullest.used_pct) : "—", "",
        sum.fullest ? `最满的盘 · ${sum.fullest.where}` : "最满的盘"),
    );
    page.append(tiles);
    if (state.alerts.length) {
      const part = section("fleet-alerts", "告警", sum.open);
      const list = el("div", "ov-list");
      list.append(...sortAlerts(state.alerts).map((alert) => alertRow(alert, ack)));
      part.append(list);
      page.append(part);
    }
    const part = section("fleet-devices", "全部设备", state.devices.length);
    if (state.devices.length) {
      const list = el("div", "ov-list");
      list.append(...sortDevices(state.devices).map((device) => deviceRow(device, state.opened.has(device.name))));
      list.addEventListener("click", (event) => {
        const row = event.target.closest?.("[data-device]");
        const device = row && event.target.closest(".ov-row-main") && state.devices.find((d) => d.name === row.dataset.device);
        if (device) toggleRow(row, device, state.opened);
      });
      part.append(list);
    } else {
      const empty = el("div", "empty");
      empty.append(el("span", "empty-t", "还没有设备报上来"), el("p", null, "成员在舰桥里入舰以后，舰桥会每分钟报一次这台电脑的磁盘。"));
      part.append(empty);
    }
    page.append(part);
    if (state.error) page.append(el("p", "muted fleet-stale", `没刷新上：${state.error}。下面是上一次读到的。`));
    root.replaceChildren(page);
  }

  async function refresh() {
    if (state.busy) return;
    state.busy = true;
    try {
      const [fleet, alerts] = await Promise.all([getJSON(FLEET), getJSON(ALERTS)]);
      state.devices = Array.isArray(fleet.devices) ? fleet.devices : [];
      state.alerts = Array.isArray(alerts.alerts) ? alerts.alerts : [];
      state.error = "";
    } catch (error) {
      state.error = error.message || "连不上舰艇";
    } finally {
      state.busy = false;
    }
    render();
  }

  if (membersLink) getJSON("/api/whoami").then((me) => { membersLink.hidden = !me.owner; }).catch(() => {});
  refresh();
  setInterval(() => { if (document.visibilityState === "visible") refresh(); }, EVERY);
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") refresh(); });
}

const channel = new BroadcastChannel("bridge-vessel-v2");
const byId = (id) => document.getElementById(id);
const refresh = byId("refresh"),
  verify = byId("verify"),
  statusLine = byId("status");
const filter = byId("filter"),
  query = byId("query"),
  list = byId("projects");
const report = byId("report"),
  device = byId("device"),
  scope = byId("scope"),
  time = byId("time");
const messages = {
  empty: "清单为空，暂时无法核对本机。",
  unsupported: "此设备不开放项目清单。可核对本机以查看已授权项目总数。",
  unavailable: "未能核实授权。请确认本机舰桥已连接舰艇，再重试。",
  changed: "设备返回的清单与本次读取不一致。请确认连接后重新核对。",
  missing: "此设备尚未配置舰艇连接。",
  denied: "设备授权已变化，请重新连接或请管理员核对权限。",
  connection: "舰艇暂不可达，请检查网络。",
  timeout: "读取超时，已清空本次结果。请检查本机连接后重试。",
};
let rows = [],
  pending = null,
  timeout,
  retry,
  expiry;

function clear() {
  clearTimeout(timeout);
  clearTimeout(expiry);
  clearInterval(retry);
  pending = null;
  rows = [];
  list.replaceChildren();
  report.hidden = filter.hidden = true;
  scope.textContent = time.textContent = device.textContent = query.value = "";
  refresh.disabled = verify.disabled = false;
}

const accessName = {ro:"只读", handback:"可提交",merge:"可合并",owner:"项目所有者"};
function display() {
  const word = query.value.trim().toLowerCase();
  const visible = rows.filter((row) => (row.project_id + " " + row.repo).toLowerCase().includes(word));
  list.replaceChildren();
  for (const item of visible) {
    const row = document.createElement("li");
    const title = document.createElement("strong"),
      repo = document.createElement("small");
    title.textContent = item.project_id;
    repo.textContent = "仓库 · " + item.repo;
    row.append(title, repo);
    if (item.access) {
      const link = document.createElement("button");
      link.type = "button";
      link.style.cssText = "margin-top:6px;font-size:12px;padding:4px 9px";
      link.textContent = accessName[item.access] + " · 查看协作";
      link.onclick = () => load("team", item.project_id);
      row.append(link);
    }
    list.append(row);
  }
  statusLine.textContent = word
    ? "匹配 " + visible.length + " 项，共 " + rows.length + " 项"
    : "本次读取 " + rows.length + " 个授权项目";
}

function finish(result) {
  clear();
  refresh.textContent = "刷新项目";
  const status = result?.status;
  if(status === "team") {
    statusLine.textContent = result.project + " · " + accessName[result.access];
    refresh.textContent = "返回项目";
    for (const item of result.recipients) {
      const row = document.createElement("li");
      row.textContent = item.member + " · " + accessName[item.access];
      list.append(row);
    }
    if (!result.recipients.length) statusLine.textContent += " · 无可见协作成员";
    expiry = setTimeout(hide, 120000);
    return;
  }
  if (!["ok", "verified", "summary"].includes(status) || !Array.isArray(result.projects)) {
    statusLine.textContent = messages[status] || messages.unavailable;
    return;
  }
  if (
    status !== "ok" &&
    (!result.device ||
      !Number.isSafeInteger(result.device.count) ||
      (status === "verified" && result.device.count !== result.projects.length))
  ) {
    statusLine.textContent = messages.unavailable;
    return;
  }
  if (status === "summary") {
    statusLine.textContent = "此平台仅返回设备核对摘要。";
  } else {
    rows = result.projects;
    filter.hidden = !rows.length;
    display();
  }
  const stamp = new Date().toLocaleTimeString("zh-CN", { hour12: false });
  if (status === "verified" || status === "summary") {
    report.hidden = false;
    device.textContent = "本机已连接 · 舰艇 " + result.device.version;
    scope.textContent =
      "授权项目 " + result.device.count + " 项" + (Number.isSafeInteger(result.device.online) ? " · " + result.device.online + " 台在线" : "");
    for (const peer of result.device.peers || []) {
      const line = document.createElement("div");
      line.textContent = (peer.current ? "本机 · " : "在线 · ") + peer.name + "  " + peer.age + " 秒前";
      scope.append(line);
    }
    time.textContent = "核对于 " + stamp + " · 仅代表本次结果";
  }
  expiry = setTimeout(() => {
    clear();
    statusLine.textContent = "上次读取已过期，请重新读取。";
  }, 120000);
}

channel.onmessage = ({ data }) => {
  if (!pending || data?.request !== pending) return;
  if (data.kind === "ack") clearInterval(retry);
  if (data.kind === "list") finish(data.result);
};

async function load(kind, project) {
  if (pending || document.hidden) return;
  clear();
  const request = crypto.randomUUID();
  pending = request;
  refresh.disabled = verify.disabled = true;
  statusLine.textContent = kind === "check" ? "正在核对本机连接…" : "正在核对本机可见项目…";
  timeout = setTimeout(() => finish({ status: "timeout" }), 30000);
  try {
    const res = await fetch("cindy-ghost://" + location.host + "/wake");
    if (pending !== request) return;
    if (!res.ok) {
      finish(null);
      return;
    }
    const send = () => channel.postMessage({ kind, request, ...(project ? { project } : {}) });
    retry = setInterval(send, 700);
    send();
  } catch {
    if (pending === request) finish(null);
  }
}

function hide() {
  clear();
  statusLine.textContent = "已清空显示。需要时再读取。";
}
query.addEventListener("input", display);
refresh.addEventListener("click", () => load("projects"));
verify.addEventListener("click", () => load("check"));
document.addEventListener("visibilitychange", () => {
  if (document.hidden) hide();
});
window.addEventListener("pagehide", hide);
window.addEventListener("offline", () => {
  clear();
  statusLine.textContent = "网络已断开。连接恢复后请重新读取。";
});

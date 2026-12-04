const route = "#pod?";
const api = "/api/vessel/pod";

export function projectFromHash(hash) {
  if (!hash.startsWith(route)) return "";
  const projects = new URLSearchParams(hash.slice(route.length)).getAll("project");
  return projects.length === 1 ? projects[0] : "";
}

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

async function loadJSON(url, options) {
  const response = await fetch(url, options);
  if (!response.ok) throw new Error(response.status === 403 ? "没有这个项目的授权" : "暂时无法读取项目");
  return response.json();
}

function panel(title, values, empty, makeRow) {
  const section = element("section", null, "pod-panel");
  section.append(element("h2", title));
  if (!values.length) {
    section.append(element("p", empty));
    return section;
  }
  const list = element("ul");
  for (const value of values) {
    const row = element("li");
    row.append(...makeRow(value));
    list.append(row);
  }
  section.append(list);
  return section;
}

function render(content, data) {
  const shortRef = ref => ref?.replace(/^refs\/heads\//, "") || "—";
  const values = rows => Array.isArray(rows) ? rows : [];
  const refRow = row => [element("span", shortRef(row.ref)), element("code", row.head_sha?.slice(0, 8) || "—")];
  const levels = {ro:"只读", handback:"交卷", merge:"合并", owner:"所有者"};
  const overview = panel("项目概览", [
    ["项目", data.project.project_id],
    ["权限", Object.hasOwn(levels,data.project.access) ? levels[data.project.access] : "待确认"],
    ["默认分支", shortRef(data.project.default_ref)],
    ["共享文件", data.files?.status === "ok" ? (data.files.entries ?? 0) + " 个目录项" : "目录暂不可读"],
  ], "", ([title, fact]) => [element("small", title), element("span", fact)]);
  const tasks = panel("共享任务板", values(data.tasks), "暂无任务", task => {
    const checks = task.pow?.checks || {};
    // 轻档不要审查，数三项；标准档、严格档数四项（标准档的第四项是出卡人的一次审查）。
    const keys = ["commit", "test", "diff_scope", "blind_reviews"].slice(0, checks.reviews_required === false || task.tier === "light" ? 3 : 4);
    const passed = keys.filter(key => checks[key] === true).length;
    const ready = Boolean(task.pow?.ready) && passed === keys.length;
    const count = keys.length === 4 ? "四项" : "三项";
    const label = ready ? count + "验证通过" : (passed === keys.length ? count + "记录已过期 · 待复验" : passed + " / " + keys.length + " 项已通过");
    return [element("span", task.title), element("code", task.work_id),
      element("small", label, ready ? "pod-verified" : "")];
  });
  content.replaceChildren(overview, panel("Git 分支", values(data.branches), "暂无分支", refRow),
    panel("交卷记录", values(data.handbacks), "暂无交卷", refRow), tasks);
}

if (typeof document !== "undefined") {
  const picker = document.getElementById("pod-picker");
  if (picker) boot(picker).catch(error => { document.getElementById("pod-status").textContent = error.message; });
}

async function boot(picker) {
  const status = document.getElementById("pod-status");
  const content = document.getElementById("pod-content");
  const catalog = await loadJSON(api);
  document.getElementById("pod-members").hidden = !catalog.owner;
  const ids = catalog.projects.map(row => row.project_id);
  picker.replaceChildren(...ids.map(id => new Option(id, id)));
  if (!ids.length) {
    status.textContent = "暂无已授权项目";
    return;
  }
  let pending;
  async function navigate() {
    pending?.abort();
    const id = projectFromHash(location.hash) || ids[0];
    picker.value = id;
    content.replaceChildren();
    if (!ids.includes(id)) {
      status.textContent = "没有这个项目的授权";
      return;
    }
    const control = new AbortController();
    pending = control;
    status.textContent = "正在加载项目";
    try {
      const data = await loadJSON(api + "?" + new URLSearchParams({project: id}), {signal: control.signal});
      if (!control.signal.aborted) {
        render(content, data);
        status.textContent = data.branches_truncated ? "分支列表已显示最近 200 条" : "";
      }
    } catch (error) {
      if (!control.signal.aborted) status.textContent = error.message;
    }
  }
  picker.disabled = false;
  picker.addEventListener("change", () => { location.hash = route + new URLSearchParams({project: picker.value}); });
  window.addEventListener("hashchange", navigate);
  await navigate();
}

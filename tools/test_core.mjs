// 前端新结构（总计划 M4）的纯函数测试：html 模板转义、组件输出、页面模块的约定。不用浏览器：node tools/test_core.mjs
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "static");
const imp = (p) => import(pathToFileURL(path.join(root, p)).href);
const { html, raw, esc } = await imp("core/dom.js");
const { part, table, action, pill, twoClick } = await imp("core/ui.js");
const { ago } = await imp("core/text.js");
globalThis.CustomEvent ??= class CustomEvent { constructor(type, o = {}) { this.type = type; this.detail = o.detail; } };   // Node 18（ubuntu）没有全局的；浏览器自带

// html``：插进去的值默认转义，raw() 和嵌套的 html`` 原样，数组拼起来，null / false 不出字
const evil = `<img src=x onerror="alert('x')">`;
assert.equal(String(html`<p>${evil}</p>`), `<p>&lt;img src=x onerror=&quot;alert(&#39;x&#39;)&quot;&gt;</p>`);
assert.equal(String(html`<p>${raw("<b>a</b>")}${html`<i>${"<"}</i>`}</p>`), "<p><b>a</b><i>&lt;</i></p>");
assert.equal(String(html`${[1, "<", html`<br>`]}${null}${false}${undefined}`), "1&lt;<br>");
assert.equal(esc(`a"b'c&`), "a&quot;b&#39;c&amp;");

// 组件
const t = String(table({ cols: [{ th: "名字", wide: true }, { th: "", act: true }], rows: [[evil, action({ label: "去掉", kind: "danger", data: { "x-id": `a"b` } })]] }));
assert.ok(t.includes('class="tbl-wrap cards"') && t.includes('<td class="wide">&lt;img') && t.includes('<td class="act"><button type="button" class="btn danger-line" data-x-id="a&quot;b">去掉</button>'), t);
assert.ok(!String(table({ cols: [{ th: "a" }], rows: [["1"]], cards: false })).includes("cards"));
assert.equal(String(action({ label: "去掉", kind: "danger", armed: true, confirm: "确认去掉" })), '<button type="button" class="btn danger">确认去掉</button>');
assert.ok(String(action({ label: "测", disabled: true })).includes(" disabled>"));
assert.ok(String(part("标题<", "说明", "内容", action({ label: "停" }))).includes('<h2>标题&lt;</h2><p>说明</p><div class="part-act">'));
assert.equal(String(pill("ok", "<在线>")), '<span class="pill ok">&lt;在线&gt;</span>');
let n = 0; const two = twoClick(() => n++);
assert.ok(!two.armed("k")); two.arm("k"); assert.ok(two.armed("k") && n === 1); two.clear(); assert.ok(!two.armed("k"));
assert.equal(ago(0), "—"); assert.equal(ago(Date.now() / 1000 - 30), "30 秒前");
// 说明只留一句（11-12）：part(标题, { note, more }) 的 more 收进标题旁的「?」，也照样转义
const pm = String(part("标题", { note: "一句", more: "细节 <x>" }, "内容"));
assert.ok(pm.includes('<h2>标题</h2><details class="part-more" data-k="标题"><summary') && pm.includes('<div class="part-more-body">细节 &lt;x&gt;</div></details><p>一句</p>'), pm);
assert.ok(!String(part("标题", "一句", "内容")).includes("part-more"));
// 每块标题下那句说明（<br> 后面的状态不算）不超过 48 个字：细节放「?」
const shortNotes = (id, out) => {
  for (const m of out.matchAll(/<div class="label"><h2>([\s\S]*?)<\/h2>(?:<details class="part-more"[\s\S]*?<\/details>)?<p>([\s\S]*?)<\/p>/g)) {
    const t = m[2].split("<br>")[0].replace(/<[^>]+>/g, "").replace(/&[a-z#0-9]+;/g, "x").trim();
    for (const q of (m[0].match(/<div class="part-more-body">([\s\S]*?)<\/div>/)?.[1] || "").split(/<\/p>/)) {   // 「?」里每一句也短（v10.2）
      const u = q.replace(/<[^>]+>/g, "").replace(/&[a-z#0-9]+;/g, "x").trim();
      assert.ok([...u].length <= 40, `${id} 页「${m[1].replace(/<[^>]+>/g, "")}」的「?」里有一句太长（${[...u].length} 字）：${u}`);
    }
    assert.ok([...t].length <= 24, `${id} 页「${m[1].replace(/<[^>]+>/g, "")}」的说明太长（${[...t].length} 字），一句话说是什么、能做什么，细节放进「?」：${t}`);
  }
};

// 页面模块：shell 里登记的每一页都有文件、导出 {id, load, render, mount}，id 和文件名一样；在旧 app.js 的 TABS 里也有
const shellSrc = readFileSync(path.join(root, "core/shell.js"), "utf8");
const MIGRATED = JSON.parse(shellSrc.match(/export const PAGES = (\[[^\]]*\])/)[1]);   // 24 页都在 static/views/
const appjs = readFileSync(path.join(root, "app.js"), "utf8");
for (const id of MIGRATED) {
  assert.ok(existsSync(path.join(root, "views", id + ".js")), `views/${id}.js 不存在`);
  const mod = (await imp(`views/${id}.js`)).default;
  assert.equal(mod.id, id);
  for (const k of ["load", "render", "mount"]) assert.equal(typeof mod[k], "function", `${id}.${k}`);
  assert.ok(new RegExp(`\\["${id}", `).test(appjs), `${id} 不在 TABS 里`);
  const src = readFileSync(path.join(root, "views", id + ".js"), "utf8");
  assert.ok(!/data-(nd|proxy)-/.test(src), `${id}：新页面别用老页面的 data- 属性（会被老的事件处理也接到）`);
}
// 后面几段要用的浏览器全局（原来是借手页那段顺手设的；11-20 借手删了，挪到这里）
globalThis.location = { hash: "", reload() {} };
globalThis.history = { replaceState(_a, _b, h) { globalThis.location.hash = h; } };
// 「节点」页的跨机派活（acp.py，N1）：能接活的 agent、派活表单、派出去的活、一件活的详情（待批的卡带推荐）；那台的话都转义
{
  const now = Math.floor(Date.now() / 1000);
  const DATA = {
    "/api/nodes": { ok: true, enabled: true, endpoint: "http://hub:8790", endpoints: [{ label: "局域网", url: "http://hub:8790" }, { label: "Tailscale", url: "http://100.1.2.3:8790" }], nodes: [{ id: "node_a", name: "实验室", enabled: true, online: true, since: now - 99, hello: { version: "1.1.1", os: "windows", tools: ["acp_session"] } }] },
    "/api/onboard": { ok: true, enabled: true, actions: ["add-agent", "upgrade-node"], agents: ["codex", "claude"], hosts: ["ubuntu"], roster_add: [], cards: [   // 接入中心（11-16）
      { id: "a1", title: "给 win-desktop 加 <codex>", state: "done", choice: "go", plan: [{ kind: "job", where: "win-desktop", title: "装 codex", cmd: "npm install -g @openai/codex" },
        { kind: "human", where: "win-desktop", title: "登录 codex", cmd: "codex login --device-auth" }], run: { state: "running", steps: [{ state: "doing", msg: "" }, { state: "todo", msg: "" }] } },
      { id: "a2", title: "升正式成员", state: "open", plan: [{ kind: "kitconf", where: "ubuntu", title: "登记机器（net/hosts.conf）", cmd: "lab 10.0.0.9 <zs>" }], run: null },
      { id: "a3", title: "给 mac 加 claude", state: "done", choice: "go", plan: [{ kind: "tool", where: "mac", title: "同步规则", cmd: "kit-skills rules" }], run: { state: "fail", steps: [{ state: "fail", msg: "连不上 <mac>" }] } }] },
  };
  globalThis.fetch = async (url) => ({ status: 200, json: async () => { if (!(url in DATA)) throw new Error("测试里没有 " + url); return DATA[url]; } });
  const nodesPage = (await imp("views/nodes.js")).default;
  const ctx = { active: () => false, rerender() {} };
  await nodesPage.load(ctx);
  const out = String(nodesPage.render(ctx));
  for (const w of [
    "接入中心 · 3", "给 win-desktop 加 &lt;codex&gt;", "npm install -g @openai/codex", "要人做", "等你点", "会做", "lab 10.0.0.9 &lt;zs&gt;", "有一步没成", "连不上 &lt;mac&gt;", 'data-nx-up="node_a"'])
    assert.ok(out.includes(w), `节点页没有「${w}」：\n${out.slice(0, 4000)}`);
  assert.ok(!/undefined|\[object Object\]|NaN|<rm>|<a\.py>|<codex>|<zs>|<mac>/.test(out), out);
  assert.ok(/<div class="card" data-node="run" data-pulse><h3>给 win-desktop 加 &lt;codex&gt; <span class="pill run">在做<\/span>/.test(out), "在做的动作卡要带 data-node=run");
  shortNotes("nodes", out);
  const off = String(nodesPage.render(ctx));
  // mac / Linux 一行接入（11-16）：选了系统，一行命令换成终端里的 curl … | sh，关掉接活换成 node_install.sh --reconfigure；Windows 那套不变
  assert.ok(off.includes('aria-pressed="true" data-nx-os="windows">Windows</button>') && off.includes('data-nx-os="mac">mac</button>') && off.includes('data-nx-os="linux">Linux</button>'), off);
  const nxH = {};
  let nxOn = true;   // 测完关掉：不然配对码倒计时的定时刷新会一直跑
  nodesPage.mount({ addEventListener: (t, f) => { nxH[t] = f; } }, { active: () => nxOn, rerender() {} });
  const pickOs = (os) => nxH.click({ target: { closest: (s) => (s.includes("data-nx-os") ? { dataset: { nxOs: os } } : null) } });
  await pickOs("mac");
  const mac = String(nodesPage.render(ctx));
  assert.ok(mac.includes('aria-pressed="true" data-nx-os="mac"') && mac.includes("的终端里粘贴"));
  globalThis.document = { getElementById: (id) => (id === "nx-ag-codex" ? { checked: true } : id === "nx-newname" ? { value: "实验室 mac" } : null) };
  DATA["/api/nodes/pair-code"] = { ok: true, code: "pair_abcdefgh1234", expires: 1800 };
  await pickOs("linux");
  await nxH.submit({ target: { id: "nx-pair-form" }, preventDefault() {} });
  const lin = String(nodesPage.render(ctx));
  assert.ok(lin.includes("curl -fsSL &#39;http://hub:8790/v1/nodes/setup/pair_abcdefgh1234?os=linux&#39; | sh") && lin.includes("在那台打开终端，粘贴，回车。")
    && lin.includes("sh node_install.sh --exe ./agentdock-linux-arm64 --bridge http://hub:8790 --code pair_abcdefgh1234") && !lin.includes("Win+R") && !lin.includes("powershell"), lin);
  shortNotes("nodes", lin);
  await pickOs("evil\"os");   // 不认识的系统回到 Windows
  const back = String(nodesPage.render(ctx));
  assert.ok(back.includes('powershell -NoExit -c &quot;irm http://hub:8790/v1/nodes/setup/pair_abcdefgh1234|iex&quot;') && back.includes("Win+R") && !back.includes("evil"), back);
  await nxH.click({ target: { closest: (s) => (s.includes("data-nx-done") ? { dataset: { nxDone: "1" } } : null) } });
  // 升为正式成员（接入中心）：点了出表（系统按那台报的），交上去出动作卡
  await nxH.click({ target: { closest: (s) => (s.includes("data-nx-up") ? { dataset: { nxUp: "node_a" } } : null) } });
  const upPage = String(nodesPage.render(ctx));
  assert.ok(upPage.includes('id="nx-up-form" data-node-id="node_a"') && upPage.includes('<option value="windows" selected>windows</option>') && upPage.includes("把「实验室」升为正式成员"), upPage);
  const upSent = [], fetchUp = globalThis.fetch;   // 11-16 合并：和下面设备时效那段的 sent 同在一个块里，改个名
  globalThis.fetch = async (url, opt) => { if (opt?.body) upSent.push([url, JSON.parse(opt.body)]); return fetchUp(url, opt); };
  DATA["/api/onboard/card"] = { ok: true, id: "c7" };
  const upVals = { "nx-up-name": "lab", "nx-up-user": "zs", "nx-up-os": "windows", "nx-up-pub": "" };
  globalThis.document = { getElementById: (id) => (id in upVals ? { value: upVals[id] } : null) };
  globalThis.window ||= globalThis;   // 页面里的 window.toast?.()
  await nxH.submit({ target: { id: "nx-up-form", dataset: { nodeId: "node_a" } }, preventDefault() {} });
  assert.deepEqual(upSent.filter(([u]) => u === "/api/onboard/card"), [["/api/onboard/card", { action: "upgrade-node", params: { node: "node_a", name: "lab", user: "zs", os: "windows" } }]]);
  assert.ok(!String(nodesPage.render(ctx)).includes('id="nx-up-form"'), "出了卡表就收起");
  globalThis.fetch = fetchUp;
  nxOn = false;
  await new Promise((r) => setTimeout(r, 0));   // 等交配对码后那次刷新收完
  delete globalThis.document;
  assert.ok(!String(nodesPage.render(ctx)).includes("局域网</div>"), "没配异地组网：节点不标远近");
  // 异地组网（11-16）：接口给 remote 才标远近（局域网 / 外地、访客、心跳延迟）；配了 bridge_urls 时按「那台在哪」选地址
  DATA["/api/nodes"] = { ok: true, enabled: true, remote: true, guest_max_days: 30, endpoint: "http://10.0.0.10:8790",
    endpoints: [{ label: "在同一个局域网", url: "http://10.0.0.10:8790", where: "lan" }, { label: "在外地（Tailscale）", url: "http://100.64.0.21:8790", where: "tailscale" }],
    nodes: [{ id: "node_f", name: "朋友 <家>", enabled: true, online: true, since: now - 9, ip: "100.101.102.103", where: "tailscale", guest: true, rtt_ms: 213.4, hello: {} },
      { id: "node_g", name: "投屏机", enabled: true, online: false, last_seen: now - 99, where: "lan", guest: false, rtt_ms: null, hello: {} }] };
  await nodesPage.load(ctx);
  const far = String(nodesPage.render(ctx));
  for (const w of ['<span class="pill idle">访客</span> 外地（Tailscale） · 延迟 213 毫秒', ">局域网</div>", "朋友 &lt;家&gt;", "那台在哪",
    'data-nx-ep="http://100.64.0.21:8790">在外地（Tailscale）</button>', 'data-nx-ep="http://10.0.0.10:8790">在同一个局域网</button>'])
    assert.ok(far.includes(w), `节点页（异地）没有「${w}」：\n${far.slice(0, 3000)}`);
  assert.ok(!/undefined|\[object Object\]|NaN|<家>/.test(far), far);
  assert.ok(far.includes("访客的设备要设到期时间") && far.includes("访客（朋友）的电脑只能有时效、最多 30 天：选「永久」按 7 天算，选得更长按 30 天算"), "访客没到期时间要提醒");
  // 11-16 合并：「接入新电脑」里系统、在哪、有效期三样排在一起，都在出码的表前面；访客节点没有「升为正式成员」
  const at = (s) => far.indexOf(s);
  assert.ok(at('data-nx-os="windows"') >= 0 && at('data-nx-os="windows"') < at('aria-label="那台在哪"') && at('aria-label="那台在哪"') < at('aria-label="有效期"')
    && at('aria-label="有效期"') < at('id="nx-pair-form"') && at("访客（朋友）的电脑只能有时效") < at('id="nx-pair-form"'), far.slice(0, 3000));
  assert.ok(!far.includes('data-nx-up="node_f"') && far.includes('data-nx-up="node_g"'), "访客节点不给「升为正式成员」");
  // 设备时效（11-16）：接入时选有效期（永久在前、默认）；节点标到期日 / 还剩几天，到期了标「到期了」；每台有「有效期」
  assert.ok(off.includes('aria-pressed="true" data-nx-lifepick="">永久</button>') && off.includes('data-nx-lifepick="7">7 天</button>') && off.includes('data-nx-lifepick="date">到某天</button>')
    && off.includes('data-nx-life="node_a">有效期</button>') && !off.includes("到期") && !off.includes("只能有时效"), off);
  DATA["/api/nodes"] = { ok: true, enabled: true, endpoint: "http://hub:8790", endpoints: [], guest_max_days: 30,
    nodes: [{ id: "node_t", name: "借来的", enabled: true, online: true, since: now - 9, expires_at: now + 3 * 86400 + 60, expired: false, hello: {} },
      { id: "node_x", name: "过期的", enabled: true, online: false, last_seen: now - 99, expires_at: now - 3600, expired: true, hello: {} },
      { id: "node_g2", name: "朋友", enabled: true, online: false, last_seen: now - 9, expires_at: now + 20 * 86400 + 60, expired: false, guest: true, capped: true, hello: {} }] };
  await nodesPage.load(ctx);
  const life = String(nodesPage.render(ctx));
  for (const w of ["到期 · 还剩 3 天", '<span class="pill bad">到期了</span>', "还剩 20 天 · 访客最多 30 天，按这个算", 'data-nx-life="node_t">有效期</button>', 'data-nx-life="node_x">有效期</button>'])
    assert.ok(life.includes(w), `节点页（有效期）没有「${w}」：\n${life.slice(0, 3000)}`);
  assert.ok(!/undefined|\[object Object\]|NaN/.test(life), life);
  assert.ok(life.includes('data-nx-up="node_t"') && !life.includes('data-nx-up="node_x"') && !life.includes('data-nx-up="node_g2"'), "到期了的、访客的节点不给「升为正式成员」");
  // 点按：打开「有效期」、续期和改成永久要点两下、接入时选的有效期跟着配对码走
  let on = true;   // 页面「在看」只到这一段结束；定时刷新先不排（不然 node 退不出去）
  const sent = [], H = {}, c2 = { active: () => on, rerender() {} }, st0 = globalThis.setTimeout;
  globalThis.setTimeout = () => 0;
  const get0 = globalThis.fetch;
  globalThis.fetch = async (url, o) => (o?.method === "POST" ? (sent.push([url, JSON.parse(o.body)]), { status: 200, json: async () => ({ ok: true, code: "pair_abcdefghij", expires: 1800 }) }) : get0(url));
  const [doc0, win0] = [globalThis.document, globalThis.window];
  globalThis.document = { getElementById: () => null };
  globalThis.window = { toast() {} };
  nodesPage.mount({ addEventListener: (t, f) => { (H[t] ||= []).push(f); } }, c2);
  const fire = async (t, ev) => { for (const f of H[t] || []) await f(ev); };
  const tap = (ds) => fire("click", { target: { closest: (s) => (s.startsWith("[data-nx-lifepick]") ? { dataset: ds } : null) } });
  await tap({ nxLife: "node_t" });
  let ed = String(nodesPage.render(ctx));
  for (const w of ["续期：", 'data-nx-renew="node_t" data-days="7">再给 7 天</button>', 'data-nx-forever="node_t">改成永久</button>', "立刻停用", "改到某天："])
    assert.ok(ed.includes(w), `有效期编辑没有「${w}」：\n${ed.slice(0, 3000)}`);
  await tap({ nxLife: "node_g2" });   // 访客（30 天上限）：还剩 20 天，只给续完不超过 30 天的；不给改成永久；日子最多选到 29 天后
  ed = String(nodesPage.render(ctx));
  for (const w of ['data-nx-renew="node_g2" data-days="1">', 'data-nx-renew="node_g2" data-days="7">', "访客最多到", "（现在起 30 天）", ` max="${(() => { const d = new Date(Date.now() + 29 * 86400000); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`; })()}"`, "访客的设备只能有时效"])
    assert.ok(ed.includes(w), `访客的有效期编辑没有「${w}」：
${ed.slice(0, 3000)}`);
  assert.ok(!ed.includes('data-nx-renew="node_g2" data-days="30"') && !ed.includes('data-nx-forever="node_g2"'), ed);
  await tap({ nxLife: "node_t" });
  await tap({ nxRenew: "node_t", days: "7" });
  assert.ok(!sent.length && String(nodesPage.render(ctx)).includes("确认再给 7 天"), "续期第一下只是确认");
  await tap({ nxRenew: "node_t", days: "7" });
  await tap({ nxLife: "node_x" });
  await tap({ nxForever: "node_x" });
  await tap({ nxForever: "node_x" });
  await tap({ nxLife: "node_x" });
  await fire("input", { target: { id: "nx-until-node_x", value: "2031-02-03" } });
  await tap({ nxUntil: "node_x", two: "1" });
  await tap({ nxUntil: "node_x", two: "1" });
  await tap({ nxLifepick: "7" });
  assert.ok(String(nodesPage.render(ctx)).includes('aria-pressed="true" data-nx-lifepick="7">7 天</button>'));
  await fire("submit", { target: { id: "nx-pair-form" }, preventDefault() {} });
  const until = Math.floor(new Date(2031, 1, 3, 23, 59, 59).getTime() / 1000);
  assert.deepEqual(sent.slice(0, 4), [["/api/nodes/expiry", { id: "node_t", renew: 7 }], ["/api/nodes/expiry", { id: "node_x", forever: true }],
    ["/api/nodes/expiry", { id: "node_x", until }], ["/api/nodes/pair-code", { name: "", agents: [], days: 7 }]]);
  assert.ok(String(nodesPage.render(ctx)).includes("这台的有效期：7 天（从接上那一刻算）。实际到期日看下面节点表"));
  await tap({ nxLifepick: "" });   // 配了访客：永久 / 超过 30 天的，接入命令下面写明「要是访客，按几天算」
  await fire("submit", { target: { id: "nx-pair-form" }, preventDefault() {} });
  assert.ok(String(nodesPage.render(ctx)).includes("这台的有效期：永久；要是这台是访客（朋友）的，按 7 天算。"));
  await fire("input", { target: { id: "nx-life-date", value: "2031-02-03" } });
  await tap({ nxLifepick: "date" });
  await fire("submit", { target: { id: "nx-pair-form" }, preventDefault() {} });
  assert.ok(String(nodesPage.render(ctx)).includes("这台的有效期：到 2031-02-03 为止；要是这台是访客（朋友）的，最多 30 天，按 30 天算。"));
  assert.deepEqual(sent.slice(4), [["/api/nodes/pair-code", { name: "", agents: [] }], ["/api/nodes/pair-code", { name: "", agents: [], until }]]);
  // 11-16 合并：选了 Linux（sh 那一行）也一样带上选好的有效期；出码后有效期和系统、地址排在一起
  await fire("click", { target: { closest: (s) => (s.includes("data-nx-os") && !s.startsWith("[data-nx-lifepick]") ? { dataset: { nxOs: "linux" } } : null) } });
  await tap({ nxLifepick: "30" });
  await fire("submit", { target: { id: "nx-pair-form" }, preventDefault() {} });
  assert.deepEqual(sent.at(-1), ["/api/nodes/pair-code", { name: "", agents: [], days: 30 }]);
  const linLife = String(nodesPage.render(ctx));
  assert.ok(linLife.includes("curl -fsSL &#39;http://hub:8790/v1/nodes/setup/pair_abcdefghij?os=linux&#39; | sh") && linLife.includes("这台的有效期：30 天（从接上那一刻算）")
    && linLife.indexOf('aria-pressed="true" data-nx-os="linux"') < linLife.indexOf("这台的有效期：30 天") && linLife.indexOf("这台的有效期：30 天") < linLife.indexOf("curl -fsSL"), linLife.slice(0, 3000));
  on = false;
  for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r));   // 让还没跑完的刷新跑完，再把计时器、fetch 换回去
  globalThis.setTimeout = st0;
  globalThis.fetch = get0;
  for (const [k, v] of [["document", doc0], ["window", win0]]) if (v === undefined) delete globalThis[k]; else globalThis[k] = v;
}
// M8 搬过来的页：用假的接口数据画一遍——不报错、没有 undefined / [object Object]、该有的字都在、接口给的字都转义
{
  const now = Math.floor(Date.now() / 1000);
  const spec = [["disk_warn_pct", "磁盘偏紧", "%", 50, 99, 1, "超过就黄"], ["disk_crit_pct", "磁盘快满", "%", 50, 99, 1, "超过就红"]];
  const DATA = {
    "/api/roles": { ok: true, index: { ok: true, source: "anthropics/kwp", commit: "2574e29", updated: "2026-10-27T17:13", roles: [{ name: "engineering", title: "Engineering", description: "工程<x>",
      version: "1.2.0", partner: false, skills: [{ name: "code-review", description: "审" }], commands: [], connectors: ["github"] }] },
      hosts: { ubuntu: { ok: true, agents: { codex: { available: true, roles: { engineering: {} } }, claude: { available: false } } }, mac: { ok: false, error: "连不上" } } },
    "/api/memory/projects": { projects: { "name:p1": { n: 2, at: 5 } } },
    "/api/memory?project=name%3Ap1&limit=100": { ok: true, items: [{ id: "m1", text: "决定<用 A>", caller: "ubuntu·codex", at: "2026-11-11T10:00" }] },
    "/api/tools": { ok: true, reports: { ubuntu: { collected_at: now - 60, tools: { kondo: "0.8" }, kondo: { bytes: 6e9, projects: 2, roots: 5, top: [{ path: "/w/a", kind: "node", age: "40 天", dirs: [{ name: "node_modules" }], bytes: 1e9 }] },
      dust: { "/": { bytes: 1e10, top: [{ name: "/home", bytes: 5e9 }] } }, fclones: { redundant_bytes: 3e10, groups: 3, top: [{ size: 1e8, files: ["/a<b>", "/b"] }] } } } },
    "/api/agentd": { ok: true, agentd: { ubuntu: { backup: { at: now - 100, ok: true, snapshot: "abc", paths: 3, added: 1e6 }, sync: { summary: { 一致: 5 } } } } },
    "/api/settings": { ok: true, values: { disk_warn_pct: 80, disk_crit_pct: 90 }, defaults: { disk_warn_pct: 80, disk_crit_pct: 92 }, spec, exists: true,
      commit: { state: "pushed", commit: "abc123", at: now - 60 }, hosts: [{ name: "ubuntu", ip: "10.0.0.1", user: "operator", shell: "" }], scan: [{ host: "ubuntu", roots: ["/home", "!/proc"] }] },
    "/api/plan": { ok: true, md: "# 计划\n## 1. 舰桥\n| 编号 | 事 | 等 |\n|---|---|---|\n| A1 | 做 `x` | — |\n| A2 | 做 **y** <z> | A1 |\n\n- 一条\n", progress: { A1: { state: "done" } }, mtime: now - 3600 },
    "/api/feedback": { ok: true, counts: { new: 1, done: 1 }, commit: { state: "pending" }, items: [{ id: "FB-7", kind: "bug", severity: "crit", status: "new", title: "页面 <坏了>", component: "舰桥",
      host: "mac", agent: "claude", created: now - 60, seen: 2, comments: [{ at: now - 30, by: "codex", text: "在看" }] }, { id: "FB-6", kind: "want", status: "done", title: "已解决的", created: now - 600 }] },
    "/api/dups": { ok: true, total: 5e10, groups: 120, cross: 30, n_pairs: 2, generated: now - 86400,
      by_drive: [{ drive: "box-c:F", dup_bytes: 4e10, dup_files: 900 }, { drive: "box-b", dup_bytes: 1e9, dup_files: 10 }],
      pairs: [{ id: "p1", kind: "快照", host: "box-c", dir: "/archive/snap<1>", keep_host: "box-a", keep_dir: "/data/snap", files: 300, bytes: 3e10, n_roots: 2, drive: "box-c:F", keep_drive: "box-a" },
        { id: "p2", kind: "备份", host: "box-b", dir: "/archive/bk", keep_host: "box-a", keep_dir: "/data/bk", files: 10, bytes: 1e9, drive: "box-b", keep_drive: "box-a" }] },
    "/api/cleanup": { ok: true, cleanup: { items: { p2: { host: "box-b", dir: "/archive/bk", keep_host: "box-a", keep_dir: "/data/bk", bytes: 1e9 } }, confirmed: { at: now - 60, n: 1, bytes: 1e9 } } },
    "/api/tasks": { ok: true, commit: { state: "pushed", commit: "c0ffee", at: now - 30 }, cards: [{ host: "mac", no: "07", name: "07-clean", title: "清理 <tmp>", path: "tasks/mac/07-clean.md",
      state: "waiting", created: now - 600, body: "## 目标" }, { host: "ubuntu", no: "03", name: "03-x", title: "已回报的", path: "tasks/ubuntu/03-x.md", state: "reported", created: now - 9000, reported_at: now - 100, report: "做完了" }] },
    "/api/curate/datasets": { ok: true, scans: { ubuntu: now - 60 }, choices: ["留着", "删除", "归档到 ubuntu"], removes: ["删除"], hidden: 4, commit: { state: "pending" },
      totals: { "重复": { n: 2, gb: 3 } }, computed: { at: now - 30, where: "ubuntu", took: 2 },
      decisions: { items: { k1: { choice: "删除", recommend: "删除" } }, confirmed: { at: now - 20, by: "10.0.0.20", n: 1, items: { k1: "删除" } } },
      rows: [{ key: "k1", group: "g1", host: "mac", path: "/Users/x/data<1>", category: "重复", recommend: "删除", reason: "别处有一份", size_gb: "2", files: 100, keep_copy: "/data/ds" },
        { key: "k2", group: "g1", host: "ubuntu", path: "/data/ds", category: "重复", recommend: "留着", reason: "留这份", size_gb: "2" },
        { key: "k3", host: "win-desktop", path: "D:\\raw", category: "自采必须留", recommend: "留着", reason: "自采", size_gb: "0.0001" }] },
    "/api/curate/bare": { ok: false, error: "算不出来", decisions: { items: { b1: { choice: "归档" } } } },
    "/api/cron": { ok: true, now, at: now - 30, hosts: { ubuntu: { ok: true, tasks: [{ id: "t1", name: "kit-collect", schedule: "*/5 * * * *", status: "fail", why: "退出码 1", last: now - 300, next: now + 60, rerun: true, agent_kit: true }] } } },
  };
  globalThis.fetch = async (url) => ({ status: 200, json: async () => { if (!(url in DATA)) throw new Error("测试里没有 " + url); return DATA[url]; } });
  const want = {
    roles: ["Engineering", "已装 ubuntu·codex", "卸 ubuntu·codex", "没查到：mac（连不上）", "工程&lt;x&gt;", 'data-ro-open="engineering"'],
    memory: ["决定&lt;用 A&gt;", 'data-mm2-del="m1"', "name:p1（2 条）", "接入", "mcp_servers.kit-memory"],
    tools: ["0.8", "node_modules", "多余 27.9 GB", "快照", "代理没装", "/a&lt;b&gt;", "1 个目录".replace("1", "3")],
    settings: ["磁盘快满", "（默认 92）", "已推送到 agent-kit 正本 abc123", "没有改动", '<span class="chip miss">/proc</span>', 'data-st="disk_crit_pct"'],
    feedback: ["页面 &lt;坏了&gt;", "遇到 2 次", "1 条留言", "没解决 1", "已处理 1", "改动待提交", 'data-fe-status="FB-7"', "严重"],
    clean: ["/archive/snap&lt;1&gt;", "2 个目录", "定时快照", "已确认", "撤销确认", 'data-cl-pick="p1"', 'data-cl-drive="box-c:F"', "清理单（1 对）", "46.6 GB"],
    tasks: ["清理 &lt;tmp&gt;", "等待执行 1", "已回报 1", "复制给 agent 的话", "kit-task show 07", 'data-node="run"', "已推送到 agent-kit 正本 c0ffee", "看报告", "还没有任务卡"],
    curate: ["数据集去留", "/Users/x/data&lt;1&gt;", "已勾 1 处", "删除 1 处（2.0 GB）", "已确认", "同一份共 2 处", "ubuntu", "&lt; 1 MB", "D:\\raw", 'title="ubuntu /data/ds">ubuntu</span>',
      "已保存的选择（1 处）都还在", "4 个没列出，点开列出", 'data-cz-key="k3"', "秒前算的", "（推荐）", "全部按推荐（2）", 'class="small muted cu-why"'],
    roadmap: ["完成", "等：A1", '<span class="mono">x</span>', "<b>y</b> &lt;z&gt;", 'data-rm-rerun="t1"', "1<small>/2</small>", "kit-collect"],
  };
  for (const [id, words] of Object.entries(want)) {
    const mod = (await imp(`views/${id}.js`)).default;
    const c = { active: () => false, rerender() {} };
    await mod.load(c, false);
    const out = String(mod.render(c));
    for (const w of words) assert.ok(out.includes(w), `${id} 页没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), `${id} 页漏出了 undefined / [object Object] / NaN`);
    shortNotes(id, out);
  }
  {
    const cleanPage = (await imp("views/clean.js")).default;
    const out = String(cleanPage.render({}, { env: {
      "box-b": { disks: [{ mount: "/", free: 8 * 2 ** 30, used: 60, total: 100 }] },
      "box-c": { disks: [{ mount: "F:", free: 4 * 2 ** 30, used: 80, total: 100 }, { mount: "D:", free: 1, used: 99, total: 100 }] },
    } }));
    assert.ok(out.includes("剩 4.0 GB（已用 80%）") && out.includes("剩 8.0 GB（已用 60%）"));
  }
  // 吃 /api/status 的页（外壳把状态数据当第二个参数给 render）
  const STATUS = {
    projects_live: { ubuntu: { repos: [{ name: "bridge", path: "/w/bridge", server_repo: "bridge", recent: [{ hash: "abcdef123456", time: now - 3600, subject: "修 <x>", author: "zs", agent: "claude", machine: "win-laptop" }] }] },
      mac: { repos: [{ name: "bridge", path: "/m/bridge", recent: [{ hash: "abcdef123456", time: now - 3600, subject: "修 <x>", author: "zs" }] }] } },
    notes: { phases: [{ no: 1, name: "盘点", state: "done" }], asks: [{ level: "warn", tag: "要定", text: "留不留 <y>" }] },
    dupscan: { lists: [{ host: "ubuntu", files: 1200, datasets: 3, done: true }] },
    git: [{ name: "bridge", branches: 3, old: 1, wip: 0, size: 1e8, updated: now - 100 }, { name: "alias", size: 10 }],
    copy_plan: [{ group: "g1", project: "bridge", host: "mac", path: "/m/bridge", verdict: "保留" }],
    decisions: [{ no: 12, text: "规则 <z>" }],
    backup: { root: "/var/backups/freeze", items: [{ host: "mac", label: "home", size: 5e9, state: "running", rate: 2e7, parts_total: 10, parts_done: 4 },
      { host: "ubuntu", label: "srv", size: 1e9, state: "done", rc: 0 }, { host: "mac", label: "old", size: 1e6, state: "discard" }] },
    protect: { protected_at: now - 7200, dest: "/var/backups/mirror", dest_free: 1e12, smart_at: now - 3600, git: [{ name: "bridge", ok: true, mirror_bytes: 2e8, refs: 10, bundles: 2, took: 3 }],
      dirs: [{ name: "releases", src: "/srv/releases", ok: true, bytes: 1e9 }], smart: [{ dev: "/dev/sda", model: "SSD X", passed: true, temp: 40, hours: 10000, realloc: 0 }] },
    releases: { root: "/srv/releases", items: [{ project: "bridge", version: "v1", size: 1e7, mtime: now - 86400, files: ["bridge.bundle"] }], index: "# INDEX\n- v1 <a>" },
    hub: { disks: [{ label: "data_1", free: 1e12 }] },
  };
  DATA["/api/inventory?name=bare_classification"] = { ok: true, rows: [{ class: "project", host: "mac", path: "/m/p", parent_project: "/m/p", size_mb: "100", last_modified: "2026-10-01", reason: "有 package.json" }] };
  DATA["/api/inventory?name=datasets"] = { rows: [{ host: "ubuntu", path: "/d/set", likely_public: "yes", real_data: "yes", size_gb: "2" }] };
  Object.assign(STATUS, {
    settings: { disk_warn_pct: 80, disk_crit_pct: 95 },
    env: { ubuntu: { collected_at: now - 60, os: { pretty: "Ubuntu 24.04" }, tools: { git: "2.43", python: "3.12" }, mem: { used: 8e9, total: 16e9, pct: 50 },
      disks: [{ mount: "/", used: 90, total: 100, free: 1e10 }], conda_envs: ["base", "torch<2>"] }, mac: { collected_at: now - 60, tools: { git: "2.39" } } },
    agents: { ubuntu: { collected_at: now - 60, agents: { codex: { installed: true, version: "0.167", skills: ["a", "b"], mcp: ["kit-memory"] } } },
      mac: { collected_at: now - 60, agents: { codex: { installed: true, version: "0.166", skills: ["a"] } } } },
    services: { ubuntu: { collected_at: now - 60, ports: [{ port: 8790, process: "python3", loopback: false }, { port: 11434, process: "ollama", loopback: true }],
      jobs: [{ kind: "cron", name: "kit-collect", command: "kit-collect", last_exit: 1 }], top_mem: [{ name: "python3", value: 2e9 }], top_cpu: [{ name: "python3", value: 7200 }] } },
  });
  DATA["/api/history"] = { ok: true, metrics: [{ t: now - 86400 * 4, hosts: { ubuntu: { disks: { "/": [80, 100] }, mem_used: 4, mem_total: 16, dirty: 1, repos: 10 } } },
    { t: now - 3600, hosts: { ubuntu: { disks: { "/": [90, 100] }, mem_used: 8, mem_total: 16, dirty: 3, repos: 10 } } }],
    changes: [{ t: now - 3600, host: "ubuntu", what: "agent.codex", old: "0.166", new: "0.167" }, { t: now - 3600, host: "mac", what: "agent.codex", old: "0.166", new: "0.167" }] };
  const wantStatus = {
    env: ["Ubuntu 24.04", '<td class="diff" title="和其他机器不一致">', '<td class="miss" title="这台没有">', "黄色 ≥80%，红色 ≥95%", 'class="meter warn"', "torch&lt;2&gt;",
      'class="spark"', 'data-pts="', "+10.0", "Codex", "0.166 → <b>0.167</b>", "skills 2", "各台缺少的 skills", "退出码 1", "2.0 小时", "8790", "监听端口 1",
      'data-ob-add="mac" data-agent="claude"'],   // 接入中心（11-16）：没装的 claude 有「添加」
    activity: ["修 &lt;x&gt;", "在 ubuntu、mac", '<span class="chip">claude</span>', "1 次提交", 'data-ac-days="30"'],
    migrate: ["阶段 1", "留不留 &lt;y&gt;", "规则 &lt;z&gt;", "自有项目", 'data-mg-f="project|mac"', "像数据", "100 MB", "保留"],
    backup: ["进行中", "4/10 块", '<b class="">4</b> 份', '<b class="crit">1</b> 份', 'data-node="run"', "SSD X", 'data-copy="/srv/releases/bridge/v1"', "&lt;a&gt;", "1<small>/1</small>", "作废的半截包"],
  };
  for (const [id, words] of Object.entries(wantStatus)) {
    const mod = (await imp(`views/${id}.js`)).default;
    const c = { active: () => false, rerender() {} };
    await mod.load(c, false);
    const out = String(mod.render(c, STATUS));
    for (const w of words) assert.ok(out.includes(w), `${id} 页没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), `${id} 页漏出了 undefined / [object Object] / NaN：\n${out.slice(0, 3000)}`);
    shortNotes(id, out);
    assert.ok(String(mod.render(c, {})).length > 0, `${id} 页没有数据时也要画得出来`);
  }
  {   // 环境页「添加」agent：出动作卡（POST /api/onboard/card），装了的不出按钮
    const envPage = (await imp("views/env.js")).default, H = {}, sent = [], fetch0 = globalThis.fetch, toasts = [];
    const out = String(envPage.render({ active: () => false }, STATUS));
    assert.ok(!out.includes('data-agent="codex"'), "装了 codex 的不该有「添加」");
    globalThis.fetch = async (url, opt) => { sent.push([url, JSON.parse(opt.body)]); return { status: 400, json: async () => ({ ok: false, error: "没开：接入中心会真的改机器" }) }; };
    const win0 = globalThis.window, toast0 = win0?.toast;
    globalThis.window ||= globalThis;   // 页面里的 window.toast?.()（同下面几页）
    globalThis.window.toast = (t) => toasts.push(t);
    envPage.mount({ addEventListener: (t, f) => { (H[t] ||= []).push(f); } }, { active: () => true, rerender() {} });
    for (const f of H.click) await f({ target: { closest: (s) => (s === "[data-ob-add]" ? { dataset: { obAdd: "mac", agent: "claude" } } : null) } });
    assert.deepEqual(sent, [["/api/onboard/card", { action: "add-agent", params: { host: "mac", agent: "claude" } }]]);
    assert.ok(toasts.some((t) => t.startsWith("没出成：没开")), toasts);
    globalThis.fetch = fetch0;
    if (win0) win0.toast = toast0; else { delete globalThis.toast; delete globalThis.window; }
  }
  // 流程页：本机舰桥那块（/api/local/flow）、谁在做、各台对不上的和能移走的；再点「收工」→ 要清理 → 收工成功
  {
    const fetch0 = globalThis.fetch, timer0 = globalThis.setTimeout;
    let acted = [];
    globalThis.fetch = async (url, o) => { if (o?.body) acted.push(JSON.parse(o.body)); return { ok: url in DATA, status: 200, json: async () => DATA[url] }; };
    globalThis.setTimeout = () => 0;   // 别让 30 秒一刷的定时器拖住测试进程
    globalThis.document ||= { getElementById: () => null };
    globalThis.window ||= globalThis;   // 页面里的 window.toast?.()
    DATA["/api/workflow"] = { ok: true, md: "# 流程\n## 1. 开工\n- 先 `kit start`\n## 2. 收工\n写 <交接>\n" };
    DATA["/api/work"] = { ok: true, claims: [{ project: "bridge", path: "/w/bridge", host: "box-b", agent: "bridge", branch: "main", since: now - 600, stale: true }] };
    DATA["/api/local/flow"] = { ok: true, host: "box-b", root: "/workspace", sync_at: now - 60, offload_idle_days: 30, repos: [
      { name: "bridge", hub: "bridge", path: "/workspace/bridge", branch: "main", dirty: 2, sync: { state: "一致（有未提交）" }, handoff: { updated: now - 3600, next: ["做 <M8>"] }, cleanable: 2e9 },
      { name: "old<1>", path: "/workspace/old", hub: "", sync: { state: "没连正本" } }] };
    DATA["/api/agentd"] = { ok: true, agentd: { "box-a": {}, "box-b": { sync: { repos: { "/workspace/bad": { state: "分叉", hint: "到那台点开工" }, "/workspace/old": { state: "没连正本" } } },
      offload: { at: now - 600, idle_days: 30, candidates: [{ path: "/workspace/idle", ok: true, idle_days: 40, size: 3e9, keep_files: 2, keep_bytes: 1e6 }, { path: "/workspace/no", ok: false, reasons: ["有没推的 <分支>"] }] } } } };
    const status = { git: [...STATUS.git, { name: "sample-side", size: 8192 }], machines: [{ name: "box-a", self: true }, { name: "box-b" }, { name: "box-c" }],
      projects_live: { "box-c": { repos: [{ path: "/workspace/side" }] } } };
    const flow = (await imp("views/flow.js")).default;
    const rootH = {}, root = { addEventListener: (t, f) => { rootH[t] = f; } }, c = { active: () => true, rerender() {} };
    flow.mount(root, c);
    await flow.load(c, true);
    let out = String(flow.render(c, status));
    for (const w of ["这台电脑 · box-b", "做 &lt;M8&gt;", "old&lt;1&gt;", 'data-fw-act="connect"', 'data-fw-act="init"', "能清 1.9 GB", "2 处未提交", "你（舰桥）", "12 小时没动静",
      "分叉", "到那台点开工", "box-b 1 份", "1 份 · 2.8 GB", "有没推的 &lt;分支&gt;", "写 &lt;交接&gt;", '<span class="mono">kit start</span>', "中枢上有、这台没有的 1 个", "/workspace/side"])
      assert.ok(out.includes(w), `流程页没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(out.includes('data-h="box-c"') && !out.includes('data-h="box-a"'), "移走面板排除实际中枢");
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
    const click = (a, p) => rootH.click({ target: { closest: (s) => (s === "[data-fw-act]" ? { dataset: { fwAct: a, fwPath: p } } : null) } });
    DATA["/api/local/action"] = { ok: true, sections: { state: "做到 <一半>" } };
    await click("finish", "/workspace/bridge");
    out = String(flow.render(c, status));
    assert.ok(out.includes('id="fw-form"') && out.includes("做到 &lt;一半&gt;") && out.includes("收工：提交并推到中枢") && flow.hold(), out.slice(0, 3000));
    DATA["/api/local/action"] = { ok: false, need: "clean", problems: [{ hint: "大文件", files: [{ file: "a<.bin", bytes: 2e8 }], ignore: ["*.bin"] }] };
    await rootH.submit({ target: { id: "fw-form" }, preventDefault() {} });
    out = String(flow.render(c, status));
    assert.ok(out.includes("把它们加进 .gitignore，再收工") && out.includes("a&lt;.bin"), out.slice(0, 3000));
    DATA["/api/local/action"] = { ok: true, commit: "abc1234", sync: { state: "已推送" } };
    acted = [];
    await rootH.submit({ target: { id: "fw-form" }, preventDefault() {} });
    await new Promise((r) => setImmediate(r));
    out = String(flow.render(c, status));
    assert.deepEqual(acted[0], { agent: "bridge", action: "finish", path: "/workspace/bridge", message: "", no_handoff: false, ignore: ["*.bin"] });
    assert.ok(!flow.hold() && out.includes('提交 <span class="mono">abc1234</span>') && out.includes("已推送"), out.slice(0, 3000));
    delete DATA["/api/local/flow"];
    await flow.load(c, true);
    out = String(flow.render(c, status));
    assert.ok(out.includes("已配置的本机代理") && !out.includes("8791"));
    globalThis.fetch = fetch0; globalThis.setTimeout = timer0;
  }
  // 项目页：副本归组、状态 / 优先级 / 备注、建议、VS Code 链接；点「按建议标注」两下、再点当前状态 = 去掉（POST /api/decisions，改完发 bridge:decisions）
  {
    const fetch0 = globalThis.fetch, doc0 = globalThis.document;
    let posted = [], events = [];
    globalThis.fetch = async (url, o) => { if (o?.body) posted.push(JSON.parse(o.body)); return { ok: true, status: 200, json: async () => { if (!(url in DATA)) throw new Error("测试里没有 " + url); return DATA[url]; } }; };
    globalThis.document = { getElementById: () => null, dispatchEvent: (ev) => events.push(ev.type) };
    globalThis.window ||= globalThis;
    const dec = (extra) => ({ ok: true, commit: { state: "pending" }, decisions: { projects: { "name:bridge": { status: "active", priority: "P1", note: "主 <力>" }, ...extra } } });
    DATA["/api/decisions"] = dec({});
    DATA["/api/whoami"] = { host: "mac" };
    const P = { private: { present: true, alerts: 1 }, projects_live: {
      ubuntu: { collected_at: now - 60, repos: [{ name: "bridge", path: "/w/bridge", head: "abcdef1234", head_time: now - 3600, branch: "main", dirty: 2, server_repo: "bridge", handoff: { updated: now - 600, next: ["搬 <页>"] } }] },
      mac: { collected_at: now - 60, repos: [{ name: "bridge", path: "/Users/x/bridge", head: "abcdef1234", head_time: now - 7200 }, { name: "old<p>", path: "/Users/x/old", head: "1234567", head_time: now - 86400 * 400 }] } } };
    const projects = (await imp("views/projects.js")).default;
    const rootH = {}, root = { addEventListener: (t, f) => { rootH[t] = f; } }, c = { active: () => true, rerender() {} };
    projects.mount(root, c);
    assert.ok(String(projects.render(c, P)).includes("正在读取各项目的状态"));
    await projects.load(c, true);
    let out = String(projects.render(c, P));
    for (const w of ["在做", '<span class="chip">P1</span>', 'value="主 &lt;力&gt;"', "old&lt;p&gt;", "未定状态", "推荐「归档」：13 个月没提交", 'data-pj-st="archive">采纳', "与最新一致", "未提交 2", "正本 bridge", "搬 &lt;页&gt;",
      'href="vscode://file/Users/x/bridge"', 'href="vscode://vscode-remote/ssh-remote+ubuntu/w/bridge"', "还有私有仓", "改动待提交", "<b>2</b><span>全部项目</span>", "<b>1</b><span>未定状态</span>", "<b>1</b><span>有问题</span>", "<b>1</b><span>多处副本</span>",
      'data-pj-run="name:bridge"', "全部按推荐（1）", 'class="host-chip canon">ubuntu', "有未提交", 'data-pj-open="name:bridge" aria-expanded="false"', '<div class="pj-body" hidden>'])
      assert.ok(out.includes(w), `项目页没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
    const click = (ds, bar) => rootH.click({ target: { closest: () => ({ dataset: ds, closest: () => ({ dataset: bar }) }) } });
    await click({ pjBulk: "1" });
    assert.ok(String(projects.render(c, P)).includes("确认：1 项按推荐标注") && !posted.length);
    DATA["/api/decisions"] = dec({ "name:old<p>": { status: "archive" } });
    await click({ pjBulk: "1" });
    assert.deepEqual(posted.pop(), { items: [{ key: "name:old<p>", name: "old<p>", status: "archive" }] });
    out = String(projects.render(c, P));
    assert.ok(out.includes("<b>0</b><span>未定状态</span>") && out.includes(">归档</span>") && events.includes("bridge:decisions"), out.slice(0, 3000));
    await click({ pjOpen: "name:bridge" });
    assert.ok(String(projects.render(c, P)).includes('data-pj-open="name:bridge" aria-expanded="true"'), "点一行展开");
    assert.equal(projects.head(P).map(String).join("|"), '项目<b class="">2</b>个|有未提交<b class="">1</b>个|还没定状态<b class="">0</b>个', "项目页的页眉数字");
    await click({ pjSt: "active" }, { pjKey: "name:bridge", pjName: "bridge" });
    assert.deepEqual(posted.pop(), { items: [{ key: "name:bridge", name: "bridge", status: "" }] }, "再点当前状态 = 去掉");
    globalThis.fetch = fetch0; globalThis.document = doc0;
  }
  // 监控页：内存（结束进程点两下）、按需服务、Tailscale 总览 / 连接 / 设备 / 延迟 / 变化
  {
    const fetch0 = globalThis.fetch, timer0 = globalThis.setTimeout, G = 2 ** 30;
    let posted = [];
    globalThis.setTimeout = () => 0;   // 停在这页时一分钟一刷：测试里不跑
    globalThis.fetch = async (url, o) => { if (o?.body) posted.push(JSON.parse(o.body)); return { ok: true, status: 200, json: async () => { if (!(url in DATA)) throw new Error("测试里没有 " + url); return DATA[url]; } }; };
    globalThis.window ||= globalThis;
    DATA["/api/tailscale?hours=24"] = { ok: true, now, hours: 24, machine: "ubuntu", nodes: {
      ubuntu: { at: now - 60, ts: { at: now - 60, state: "Running", version: "1.90", tailnet: "tail<x>.ts.net", suffix: "tail.ts.net", self: { os: "linux", ip: "100.1.1.1", dns: "ubuntu.tail", key_expiry: now + 10 * 86400 },
        health: ["DNS <坏>"], netcheck: { udp: true, hard_nat: false, nearest: "tok", derp: [{ ms: 50 }], at: now - 600 },
        pings: { mac: { ok: true, kind: "lan", via: "10.0.0.2:41641", ms: 3.2 }, "win-desktop": { ok: true, kind: "derp", via: "DERP(tok)", ms: 180 }, "win-laptop": { ok: false, error: "超时 <x>" } },
        peers: [{ name: "iphone", os: "iOS", ip: "100.2.2.2", online: true, last_seen: now - 60 }, { name: "win-laptop", online: true }] } },
      mac: { at: now - 3600 * 3, ts: { at: now - 3600 * 3, state: "Running", pings: { ubuntu: { ok: true, kind: "lan", ms: 2 } } } },
      "win-desktop": { at: now - 60, ts: { at: now - 60, state: "Stopped" } } },
      series: { "ubuntu>mac": [[now - 7200, 3, "lan"], [now - 3600, null, "fail"], [now - 60, 3.2, "lan"]] },
      events: [{ t: now - 600, what: "path", host: "ubuntu", peer: "win-desktop", from: "lan", to: "derp", region: "tok" }, { t: now - 300, what: "state", host: "win-desktop", from: "Running", to: "Stopped" }, { t: now - 100, what: "online", host: "iphone", to: true }] };
    DATA["/api/live/memory"] = { ok: true, now: now - 5, hosts: ["ubuntu", "mac"], mem: { mac: { ok: false, error: "连不上" },
      ubuntu: { ok: true, at: now - 5, total: 64 * G, used: 60 * G, swap_total: 8 * G, swap_used: 7 * G, disk_free: 5 * G,
        procs: [{ name: "python<3>", pid: 123, args: "python train.py <x>", mem: 20 * G, start: now - 7200, mine: true }, { name: "sshd", pid: 1, args: "sshd", mem: 2 ** 20, start: now - 86400, protected: true }] } } };
    DATA["/api/live/ondemand"] = { ok: true, hosts: ["ubuntu", "mac"], ondemand: { mac: { ok: false, error: "超时" },
      ubuntu: { services: [{ name: "kev-27b", state: "running", listen: "0.0.0.0:8009", last_activity: now - 60, idle: 1800, cold_start_secs: 270 }] } } };
    DATA["/api/jobs/memstop"] = { ok: true, gone: false, note: "8 秒没退", name: "python<3>" };
    const monitor = (await imp("views/monitor.js")).default;
    const rootH = {}, root = { addEventListener: (t, f) => { rootH[t] = f; } }, c = { active: () => true, rerender() {} };
    monitor.mount(root, c);
    await monitor.load(c, true);
    await new Promise((r) => setImmediate(r));
    let out = String(monitor.render(c, STATUS));
    for (const w of ["内存 94%", "交换区用了 88%", "系统盘只剩 5.0 GiB", "python&lt;3&gt;", "受保护", 'data-mo-stop="ubuntu:123"', "查不到", "连不上", "kev-27b", "270 秒", "闲 30 分钟停",
      "tail&lt;x&gt;.ts.net", "DNS &lt;坏&gt;", "win-desktop 的 Tailscale 没在运行（Stopped）", "钥匙 10 天后过期", "走中转 DERP(tok)", "中转 tok", "ubuntu → win-laptop 不通：超时 &lt;x&gt;",
      "mac 的本机服务 3 小时前推过", "iphone", "iOS", 'class="spark"', "通 66.7%", "3.2 ms", "局域网", 'data-mo-hours="168" aria-pressed="false"', 'aria-pressed="true"', "上线", "Running → Stopped",
      "UDP 通", "好打洞", "最近的中转站 tok 50 ms", "条走中转"])
      assert.ok(out.includes(w), `监控页没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
    assert.equal(monitor.res().machine, "ubuntu");
    const mh = monitor.head().map(String).join("|");
    for (const w of ['设备在线<b class="">', '直连<b class="">1</b>条', '中转<b class="hot">1</b>条', '不通<b class="hot">1</b>条']) assert.ok(mh.includes(w), `监控页的页眉没有「${w}」：${mh}`);
    const click = (ds) => rootH.click({ target: { closest: () => ({ dataset: ds }) } });
    await click({ moStop: "ubuntu:123", moStart: String(now - 7200) });
    assert.ok(String(monitor.render(c, STATUS)).includes("确认结束") && !posted.length);
    await click({ moStop: "ubuntu:123", moStart: String(now - 7200) });
    assert.deepEqual(posted.pop(), { host: "ubuntu", pid: 123, start: now - 7200, force: false });
    out = String(monitor.render(c, STATUS));
    assert.ok(out.includes("8 秒没退") && out.includes('data-mo-force="1"') && out.includes("强制结束"), out.slice(0, 3000));
    globalThis.fetch = fetch0; globalThis.setTimeout = timer0;
  }
  // 办公室页（画面在 canvas 里，node 里画不了）：详情卡、顶上一行；用量（core/usage.js，办公室和协作室共用）：一行总量、明细表、切换
  {
    DATA["/api/usage"] = { ok: true, note: "只算 <数字>", updated: { ubuntu: now - 60 },
      periods: { today: { input: 1500000, output: 2000, requests: 12, by_agent: [{ name: "ubuntu·codex", input: 1e6, output: 1000, requests: 10 }] }, week: { input: 2e9, output: 3e6, requests: 99 }, month: { input: 3e9, output: 4e6, requests: 300 } },
      speeds: [{ machine: "mac", agent: "claude", model: "opus<5>", tps: 55, ttft: 1.2, requests: 4 }],
      budget: { note: "三把", keys: { "cloud-max": { use: "审查", groups: ["a", "b"], spent_usd: 50, cap_usd: 200, left_usd: 150, cycle_end: now + 3 * 86400, renew_day: 5, calls: 7 } } },
      digest: { key: "cloud-max", model: "m", runs_from: now, min_left_usd: 30, reserve_usd: 5, this_cycle: { done: ["a"], spent_est: 3 } } };
    const U = await imp("core/usage.js");
    await U.loadUsage();
    let out = String(U.usageStrip());
    for (const w of ["今天 <b>1.5M</b> tokens", "本周 <b>2.00B</b>"]) assert.ok(out.includes(w), `用量一行没有「${w}」：\n${out}`);
    out = String(U.usageHtml());
    for (const w of ["API 抵用金", "cloud-max", "$50.00 / $200", "剩得多，月底消化会用掉", "ubuntu·codex", "opus&lt;5&gt;", "1.2s", "只算 &lt;数字&gt;", 'data-ug-tab="by_key"', "本周期审了 1 个仓", "<th> agent</th>"])
      assert.ok(out.includes(w), `用量明细没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!/undefined|\[object Object\]|NaN/.test(out), out.slice(0, 2000));
    assert.ok(U.usagePick({ closest: () => ({ dataset: { ugTab: "by_machine" } }) }) && !U.usagePick({ closest: () => null }));
    assert.ok(String(U.usageHtml()).includes("这段时间没有用量") && String(U.usageHtml()).includes('class="btn primary" data-ug-tab="by_machine"'));
  }
  // 实时页的页眉在 SSE 到达前使用状态数据，空状态下没有预设机器。
  {
    const live = (await imp("views/live.js")).default;
    assert.deepEqual(live.stat(), { hosts: 0, online: 0, running: 0, queued: 0, gpus: 0, gpuBusy: 0 });
    assert.equal(typeof live.runDialog, "function");
    const shell = window.BridgeShell;
    window.BridgeShell = { status: () => ({ machines: [{ name: "box-a", self: true }, { name: "box-b", reachable: false }, { name: "box-c" }] }) };
    assert.equal(live.head().join("|"), '在线<b class="">2</b>/ 3 台|在跑<b class="">0</b>个长任务|排队<b class="">0</b>个|GPU 在用<b class="">0</b>/ 0 块', "实时页的页眉数字");
    window.BridgeShell = shell;
    const src = readFileSync(path.join(root, "views/live.js"), "utf8");
    assert.ok(!/\bstate\.|getJSON\(|renderHead\(|"lv-run"|"live-mount"/.test(src), "实时页还用着 app.js 的全局，或者和老 live.js 同一个对话框 / 占位 id");
  }
  // 今天页：待你决定、问舰桥、告警、机器分布图和自动 agent。
  // 和别的页共用的（告警的知道了、审批卡、分组导航）经假的 BridgeShell 给
  {
    const fetch0 = globalThis.fetch, timer0 = globalThis.setTimeout, doc0 = globalThis.document, posted = [], went = [];
    globalThis.setTimeout = () => 0;   // 一分钟一刷、批量确认 6 秒复原：测试里不跑
    globalThis.document = { addEventListener() {}, querySelector: (s) => (s === "#ov-ask-q" ? { value: "mac 为什么满" } : null), hidden: false };
    const OV = {
      "/api/wins": { ok: true, day: "2026-11-13", count: 2, by: { room: 1, job: 1 }, items: [{ kind: "room", title: "首页 <改版>", at: now - 60, link: "#rooms?id=r9" }, { kind: "job", title: "ubuntu · 训练", at: now - 120, link: "#live" }] },
      "/api/agentd": { ok: true, now, agentd: { ubuntu: { at: now - 60, collect: {} }, mac: { at: now - 120, collect: { env: { ok: false } }, hub: "10.0.0.1", hub_via: "100.64.0.1" } } },
      "/api/space/summary": { ok: true, cats: [{ cat: "cache", size: 5 * 2 ** 30 }, { cat: "dup", size: 2 ** 30 }, { cat: "data", size: 9e12 }] },
      "/api/decisions": { ok: true, decisions: { projects: { "root:abc": { status: "active" } } } },
      "/api/cards/decide": { ok: true, open: [], recent: [], count: 0 }, "/api/cards/decide_many": { ok: true, open: [], recent: [], count: 0, done: ["c2", "c3"], failed: [] },
      "/api/cards/decide_rec": { ok: true, open: [], recent: [], count: 0, done: [{ id: "c1", choice: "continue" }], failed: [] },
      "/api/ask": { ok: true, answer: "因为 **缓存** <x>", model: "gpt-x", tools: ["status"], tokens: 100, secs: 2 },
    };
    globalThis.fetch = async (url, o) => {
      const body = o?.body ? JSON.parse(o.body) : null;
      if (body) posted.push([url, body]);
      if (url === "/api/ack") return { ok: true, status: 200, json: async () => ({ ok: true, acks: Object.fromEntries(body.items.map((i) => [i.key, { mode: body.mode, sig: i.sig }])) }) };
      return { ok: true, status: 200, json: async () => { if (!(url in OV)) throw new Error("测试里没有 " + url); return OV[url]; } };
    };
    const opt = [{ key: "keep", label: "留着分支" }, { key: "merge", label: "合并" }];
    let acks = {}, groups = false, cards = { count: 3, open: [
      { id: "c1", kind: "room", source: "协作室", title: "房间 <暂停>", reason: "等人", options: [{ key: "continue", label: "接着做" }, { key: "stop", label: "停", danger: true }], created: now - 60, link: "#rooms?id=r1", group_key: "room:r1", group_label: "房间 r1",
        rec: { key: "continue", label: "接着做", why: "按 <A> 的判断" } },
      { id: "c2", kind: "merge", source: "合并", title: "合并 a", options: opt, batch: ["keep"], created: now - 30, group_key: "repo:x", group_label: "仓库 x" },
      { id: "c3", kind: "merge", source: "合并", title: "合并 b", options: opt, batch: ["keep"], created: now - 20, group_key: "repo:x", group_label: "仓库 x" }] };
    globalThis.BridgeShell = { nav: () => groups, tabName: (id) => ({ monitor: "监控", space: "空间" }[id] || id), acks: () => acks, setAcks: (a) => { acks = a; },
      cards: () => cards, setCards: (j) => { cards = j; }, refresh() {}, go: (t) => went.push(t) };
    const d = { settings: { disk_warn_pct: 80, disk_crit_pct: 90 },
      alerts: [{ level: "crit", kind: "disk", where: "mac", title: "mac 盘 <满>", detail: "剩 1 GB", key: "disk|mac|/" },
        { level: "warn", kind: "unpushed", where: "ubuntu", title: "bridge 没推送", key: "unpushed|ubuntu|bridge" }, { level: "warn", kind: "unpushed", where: "mac", title: "kit 没推送", key: "unpushed|mac|kit" }],
      machines: [{ name: "ubuntu", reachable: true, self: true }, { name: "mac", reachable: true, via: "ts" }, { name: "win-desktop", reachable: false }, { name: "win-laptop", reachable: true }],
      env: { ubuntu: { collected_at: now - 300, os: { pretty: "Ubuntu <24>" }, mem: { pct: 95, used: 2 ** 34, total: 2 ** 35 }, load: [1.5, 1, 0.5], cpu: { cores: 32 }, agents: { codex: true },
        disks: [{ mount: "/", used: 85, total: 100, free: 15 * 2 ** 30 }] }, mac: { ts: now - 4000, mem: { pct: 50, used: 1, total: 2 }, cpu_pct: 20, disks: [{ mount: "/System/Volumes/Data", used: 50, total: 100, free: 2 ** 30 }] } },
      projects_live: { ubuntu: { repos: [{ name: "bridge", root: "abc", head_time: now - 100, dirty: 2 }] }, mac: { repos: [{ name: "bridge", root: "abc", head_time: now - 50 }, { name: "kit", root: "def", head: "x", head_time: now - 500 }] } },
      notes: { asks: [{ level: "warn", tag: "要你定", text: "选 <A> 还是 B" }, { level: "idle", tag: "x", text: "不显示的" }] },
      superagent: { ubuntu: { instances: [{ profile: "p1", port: 8123, api_ok: true, agent: "bot", repository: "o/r", running: 1, queued: 0, maxWorkers: 2,
        tickets: [{ stage: "working", title: "修 <bug>", url: "https://x/1", updatedAt: "2026-11-12T01:00:00" }], ended: [] }] } } };
    const ov = (await imp("views/overview.js")).default, H = {}, c = { active: () => true, rerender() {} };
    const hit = (sel, el = {}) => ({ target: { closest: (s) => (s === sel ? el : null) } });
    ov.mount({ addEventListener: (t, f) => { H[t] = f; } }, c);
    await ov.load(c, true);
    const clean = (o) => assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""|<(满|bug|提交|暂停|A|x|24)>/.test(o), o.slice(0, 3000));
    let out = String(ov.render(c, d));
    for (const w of ['<b>1</b><span>严重告警</span>', '<b>3</b><span>待你决定</span>', '<b>3<small>/4</small></b><span>台在线</span>', 'data-ov-jump="alerts"',
      "win-desktop 连不上", "内存 95% · 系统盘 85%", "3 条 · 严重 1 · 注意 2", "全部知道了（3）",
      "房间 &lt;暂停&gt;", 'data-ov-choice="continue"', 'class="card-text"', 'href="#rooms?id=r1"', "选 &lt;A&gt; 还是 B", "mac 盘 &lt;满&gt;",
      "有提交没推送", "2 条 ▾ 展开", 'data-ov-ack-kind="unpushed"', "Ubuntu &lt;24&gt;", "1 个仓库 · 1 个有未提交", "部分失败", "env 失败", "经 Tailscale", "kit-agentd install", "修 &lt;bug&gt;", "1 在跑 · 0 排队 / 上限 2", 'id="ov-pair-new"'])
      assert.ok(out.includes(w), `今天页（平铺）没有「${w}」：\n${out.slice(0, 3000)}`);
    assert.ok(!out.includes("不显示的") && !out.includes("展开甲板")); clean(out); shortNotes("今天", out);
    for (const n of [0, 1, 3, 13]) {
      const machines = Array.from({ length: n }, (_, i) => ({ name: `box-${String.fromCharCode(97 + i)}`, self: i === 0 && n === 3 }));
      const html = String(ov.render(c, { machines }));
      assert.ok(html.includes(`<b>${n}<small>/${n}</small></b>`));
      const dots = [...html.matchAll(/<circle cx="([\d.]+)" cy="([\d.]+)" r="[^"]+" fill="([^"]+)"/g)];
      assert.equal(dots.length, n);
      assert.equal(new Set(dots.map(([, x, y]) => `${x},${y}`)).size, n);
      assert.equal(new Set(dots.map(([, , , color]) => color)).size, n);
      assert.equal((html.match(/<line class="lnk/g) || []).length, n === 3 ? 2 : 0);
      if (n === 0) assert.ok(html.includes("暂无主机，请先配置主机"));
      if (n === 3) assert.ok(html.includes("<title>box-a · 中枢</title>") && html.includes("<title>box-c</title>"));
      clean(html);
    }
    // 闪卡分级（11-13）：严重告警是赤金卡、排在待你决定前；待你决定是金卡；今天的成就是虹卡（转义过）
    for (const w of ['class="flash ember flash-card', '<span class="flash-badge">严重告警</span>', 'class="ask flash', 'class="flash holo flash-card', "今天做成了 2 件事", "1 个协作室达成 · 1 个长任务跑完", "首页 &lt;改版&gt;", "data-ov-wins-ok"])
      assert.ok(out.includes(w), `今天页没有闪卡「${w}」`);
    assert.ok(out.indexOf("flash ember") < out.indexOf("<h2>待你决定</h2>") && out.indexOf("<h2>待你决定</h2>") < out.indexOf("flash holo"), "赤金在待你决定前、成就卡在后");
    groups = true;
    out = String(ov.render(c, d));
    for (const w of ["仓库 x", "全部留着分支（2）", 'data-ov-batch="repo:x"']) assert.ok(out.includes(w), `今天页（分组）没有「${w}」：\n${out.slice(0, 3000)}`);
    const tabOn = (id) => `id="ov-tab-${id}" data-ov-tab="${id}" aria-selected="true"`, paneHidden = (id) => `id="ov-pane-${id}" aria-labelledby="ov-tab-${id}" hidden`;
    await H.click(hit("[data-ov-tab]", { dataset: { ovTab: "machines" } }));
    assert.ok(String(ov.render(c, d)).includes(tabOn("machines")), "点标签换过去");
    await H.click(hit("[data-ov-tab]", { dataset: { ovTab: "alerts" } }));
    for (const w of ['推荐「接着做」：按 &lt;A&gt; 的判断', 'data-ov-choice="continue">接着做<span class="rec-tag">推荐</span>', 'class="btn sm danger-line" data-ov-choice="stop"', "全部按推荐（1）"])
      assert.ok(out.includes(w), `待你决定没有推荐「${w}」`);
    const cards0 = cards;
    await H.click(hit("[data-ov-rec-all]"));
    assert.ok(String(ov.render(c, d)).includes("确认：接着做 1") && !posted.length, "全部按推荐要点两下，第一下列出要做什么");
    await H.click(hit("[data-ov-rec-all]"));
    assert.deepEqual(posted.pop(), ["/api/cards/decide_rec", { items: [{ id: "c1", choice: "continue" }] }]);
    cards = cards0;   // 假接口把卡都清了，放回去接着测批量
    await H.click(hit("[data-ov-batch]", { dataset: { ovBatch: "repo:x", ovBatchChoice: "keep" } }));
    assert.ok(String(ov.render(c, d)).includes("确认：2 张都「留着分支」") && !posted.length);
    await H.click(hit("[data-ov-batch]", { dataset: { ovBatch: "repo:x", ovBatchChoice: "keep" } }));
    assert.deepEqual(posted.pop(), ["/api/cards/decide_many", { ids: ["c2", "c3"], choice: "keep" }]);
    assert.equal(cards.count, 0);
    const box = { dataset: { ovCard: "c1" }, querySelector: () => ({ value: "补 <一句>" }) };
    await H.click(hit("[data-ov-choice]", { dataset: { ovChoice: "continue" }, closest: (s) => (s === "[data-ov-card]" ? box : null) }));
    assert.deepEqual(posted.find((p) => p[0] === "/api/cards/decide"), ["/api/cards/decide", { id: "c1", choice: "continue", text: "补 <一句>" }]);
    await H.click(hit("[data-ov-ack]", { dataset: { ovAck: "disk|mac|/", ovMode: "same" } }));
    assert.deepEqual(posted.find((p) => p[0] === "/api/ack")[1], { items: [{ key: "disk|mac|/", sig: "crit", title: "mac 盘 <满>" }], mode: "same", days: 30, clear: false });
    await H.click(hit("[data-ov-akind]", { dataset: { ovAkind: "unpushed" } }));
    out = String(ov.render(c, d));
    for (const w of ["显示已标为知道了/忽略的 1 条", "2 条 · 注意 2", '<b>0</b><span>严重告警</span>', "▴ 收起", "bridge 没推送", 'aria-expanded="true"']) assert.ok(out.includes(w), `点了知道了 / 展开之后没有「${w}」`);
    await H.click(hit("[data-ov-ack-all]"));
    assert.ok(String(ov.render(c, d)).includes("确认：2 条都标为知道了") && !posted.filter((p) => p[0] === "/api/ack")[1], "全部知道了要点两下");
    await H.click(hit("[data-ov-ack-all]"));
    assert.equal(posted.filter((p) => p[0] === "/api/ack").at(-1)[1].items.length, 2);
    await H.submit({ target: { id: "ov-ask-form" }, preventDefault() {} });
    assert.deepEqual(posted.find((p) => p[0] === "/api/ask"), ["/api/ask", { q: "mac 为什么满", local: false }]);
    out = String(ov.render(c, d));
    assert.ok(out.includes("因为 <b>缓存</b> &lt;x&gt;"), out.slice(0, 3000));
    assert.ok(String(ov.head()[0]).includes('data-go="activity"'), "今天页的页眉是「最近动态」");
    const src = readFileSync(path.join(root, "views/overview.js"), "utf8");
    assert.ok(!/\bstate\.|getJSON\(|id="(fix|ask|pair|duty)-|data-(card-choice|card=|fix-|batch=|deck-open|group-more|akind|ack=|unack|inbox-|duty-|pair-sel)/.test(src), "今天页还用着 app.js 的全局，或者老的 id / data- 属性");
    globalThis.BridgeShell.has = (p) => !["duty", "ask", "fix", "activity"].includes(p);   // 阶段 2：拼装页——插件关着的那几块不取、不画
    out = String(ov.render(c, d));
    assert.ok(!/ov-tab-duty|ov-tab-inbox|ov-ask-form|ov-fix-check|data-ov-wins-ok/.test(out) && out.includes("ov-tab-alerts") && out.includes("ov-tab-machines"), "关掉的插件的块还在：\n" + out.slice(0, 2000));
    globalThis.BridgeShell.has = () => true;
    out = String(ov.render(c, d));
    assert.ok(out.includes("ov-ask-form") && out.includes("ov-tab-alerts"), "全开时各块都在");
    globalThis.fetch = fetch0; globalThis.setTimeout = timer0; globalThis.document = doc0; delete globalThis.BridgeShell;
  }
  // 「插件」页（阶段 2）：套件、各自的页面、开没开；「基础」不能关；关掉要点两下
  {
    const fetch0 = globalThis.fetch, posted = [];
    const PL = { ok: true, plugins: ["status"], pages: ["overview", "plugins"], suites: [
      { id: "基础", on: true, required: true, plugins: [{ id: "status", name: "现状", pages: ["overview"] }, { id: "cards", name: "审批卡", pages: [] }] },
      { id: "值守", on: true, required: false, plugins: [{ id: "duty", name: "值班员", pages: [] }] },
      { id: "协作", on: false, required: false, plugins: [{ id: "rooms", name: "协作室", pages: ["rooms", "jamie"] }] }] };
    globalThis.fetch = async (url, o) => { if (o?.body) posted.push([url, JSON.parse(o.body)]); return { ok: true, status: 200, json: async () => PL }; };
    const pl = (await imp("views/plugins.js")).default, H = {}, c = { active: () => true, rerender() {} };
    await pl.load(c, true);
    let out = String(pl.render(c));
    for (const w of ["基础", "不能关", "值班员", "关掉", "打开", 'data-pl-suite="值守"', 'data-pl-on="true"', "页面：rooms、jamie", "开着", "关着"]) assert.ok(out.includes(w), `插件页没有「${w}」：\n${out}`);
    pl.mount({ addEventListener: (t, f) => { H[t] = f; } }, c);
    const btn = (suite, on) => ({ target: { closest: () => ({ dataset: { plSuite: suite, plOn: String(on) } }) } });
    const timer0 = globalThis.setTimeout; globalThis.setTimeout = () => 0;
    H.click(btn("值守", false));
    assert.equal(posted.length, 0, "关掉要点两下");
    assert.ok(String(pl.render(c)).includes("确认：关掉"));
    await H.click(btn("值守", false));
    globalThis.location = { reload() {} };
    await new Promise((r) => timer0(r, 0));
    assert.deepEqual(posted[0], ["/api/plugins", { suite: "值守", on: false }]);
    globalThis.setTimeout = timer0; globalThis.fetch = fetch0; delete globalThis.location;
  }
  // 页面之间不互相 import（计划 4.4）：借用的小函数都在 core/
  for (const id of MIGRATED) {
    const src = readFileSync(path.join(root, `views/${id}.js`), "utf8");
    assert.ok(!/from\s+"\.\/[^"]+"/.test(src), `${id} 页还从别的页 import`);
  }
  // 要点一下才取数的页（文件：全站搜索交过来；空间：点机器往下看）：用假的 document / root 收事件处理，再按顺序触发
  {
    const docH = {}, rootH = {};
    globalThis.document = { addEventListener: (t, f) => { docH[t] = f; }, getElementById: () => null };
    const root = { addEventListener: (t, f) => { (rootH[t] ||= []).push(f); } };
    const fire = async (t, e) => { for (const f of rootH[t] || []) await f(e); };
    const c = { active: () => true, rerender() {} };
    DATA["/api/search?q=golf&host=&ext=&min_mb=0&days=0&sort=mtime&limit=300"] = { ok: true, exact: true, total: 1, scans: { mac: now - 60 },
      rows: [{ host: "mac", dir: "/Users/x/golf<1>", name: "golf-report.pptx", size: 2e6, mtime: now - 3600 }], specials: [{ host: "ubuntu", path: "/d/golf-set", cat: "dataset", size: 1e9, files: 30 }] };
    DATA["/api/copies?name=golf-report.pptx&size=2000000"] = { ok: true, same: [{ host: "mac", dir: "/Users/x/golf<1>", name: "golf-report.pptx", mtime: now - 3600 },
      { host: "win-desktop", dir: "D:\\docs", name: "golf-report.pptx", mtime: now - 7200 }], renamed: [] };
    const files = (await imp("views/files.js")).default;
    files.mount(root, c);
    assert.ok(String(files.render(c)).includes("输入文件名的一部分，或扩展名"));
    await docH["bridge:search"]({ detail: { q: "golf" } });
    await fire("click", { target: { closest: (s) => (s === "[data-fs-copies]" ? { dataset: { fsCopies: "mac|/Users/x/golf<1>/golf-report.pptx|2000000" } } : null) } });
    let out = String(files.render(c));
    for (const w of ["<mark>golf</mark>-report.pptx", "共 1 个文件匹配", "数据集", "同名、同大小的有 1 个", "D:\\docs\\golf-report.pptx", "（就是这个）", "/Users/x/<mark>golf</mark>&lt;1&gt;"]) assert.ok(out.includes(w), `文件页没有「${w}」：\n${out.slice(0, 2500)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
    DATA["/api/space/summary"] = { ok: true, cats: [{ host: "mac", cat: "cache", size: 5e9 }, { host: "mac", cat: "dup", size: 1e9 }], scans: [{ host: "mac", scanned_at: now - 600 }],
      top: { cache: [{ host: "mac", path: "/Users/x/node_modules", size: 5e9 }], dataset: [] }, big: [{ host: "mac", dir: "/v", name: "big<.mov", size: 3e9 }] };
    DATA["/api/space?host=mac&path="] = { ok: true, path: "", roots: [{ path: "/Users", free: 2e11 }], children: [{ path: "/Users/x", size: 6e9, files: 100 }], specials: [{ path: "/Users/x", cat: "cache", size: 5e9, files: 10 }], big: [] };
    const space = (await imp("views/space.js")).default;
    space.mount(root, c);
    await space.load(c, true);
    await fire("click", { target: { closest: (s) => (s === "[data-sp-host]" ? { dataset: { spHost: "mac" } } : null) } });
    out = String(space.render(c));
    for (const w of ["5.6 GB", "逐层查看", 'data-sp-path="/Users/x"', "/Users · 盘剩", "big&lt;.mov", "未扫描", "缓存"]) assert.ok(out.includes(w), `空间页没有「${w}」：\n${out.slice(0, 2500)}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
  }
  const { errors } = await imp("views/settings.js");
  assert.equal(errors({ disk_warn_pct: 90, disk_crit_pct: 85 }, spec).disk_crit_pct, "要比“磁盘偏紧”高");
  assert.deepEqual(Object.keys(errors({ disk_warn_pct: "x", disk_crit_pct: 100 }, spec)).sort(), ["disk_crit_pct", "disk_warn_pct"]);
  // 风向页（views/radar.js）：统计与三标签页、XSS 转义、javascript:/http: 外链拦截、切换标签与行家筛选、记入灵感池调 /api/feedback 变「已在需求池」
  {
    const fetch0 = globalThis.fetch, win0 = globalThis.window;
    const posted = [], toasts = [];
    const fbItems = [{ id: "FB-0001", kind: "want", status: "new", title: "已有灵感标题", component: "agent-kit 脚本" }];
    globalThis.window = { toast: (m) => toasts.push(m) };
    globalThis.fetch = async (url, opt) => {
      if (url === "/api/feedback" && opt?.method === "POST") {
        const body = JSON.parse(opt.body);
        posted.push([url, body]);
        fbItems.push({ id: "FB-0002", status: "new", ...body });
        return { ok: true, status: 200, json: async () => ({ ok: true, id: "FB-0002", dup: false }) };
      }
      if (url === "/api/feedback") return { ok: true, status: 200, json: async () => ({ ok: true, items: fbItems }) };
      throw new Error("未预期的请求：" + url);
    };
    const { default: radar, safeUrl, cleanTitle } = await imp("views/radar.js");
    assert.equal(safeUrl("https://github.com/cursor/plugins/tree/main/pstack"), "https://github.com/cursor/plugins/tree/main/pstack");
    assert.equal(safeUrl("https://simonwillison.net"), "https://simonwillison.net/");
    for (const bad of ["javascript:alert(1)", "javascript://evil.com/%0aalert(1)", "http://github.com/poteto", "data:text/html,<script>1</script>", 'https://a.com/"onclick="x'])
      assert.equal(safeUrl(bad), "", `safeUrl 未拦截：${bad}`);
    // 代理对（Emoji）按码点截断不产生孤立代理项，截断后尾空格自动去除以对齐后端去重
    const emojiCut = cleanTitle("a".repeat(119) + "🚀tail");
    assert.ok(emojiCut.endsWith("🚀") && !/[\uD800-\uDBFF](?![\uDC00-\uDFFF])/.test(emojiCut), emojiCut);
    assert.equal(cleanTitle("a".repeat(119) + " tail"), "a".repeat(119));

    const RD = {
      pioneers: {
        pioneers: [
          {
            id: "poteto", short: "土豆姐 @poteto", name: "Lauren Tan <script>alert(1)</script>", handle: "@poteto",
            role: "pstack 作者", url: "javascript:alert(1)",
            projects: [{ name: "pstack", url: "https://github.com/cursor/plugins/tree/main/pstack", upstream: "pstack", desc: "24 条原则" }],
            methodology: "先把不变量写成机械检查", adopted: ["poteto-mode 落地", "verify-bridge 闭环"],
            next_ideas: [{ title: "给 e2e 加视觉基线对比", detail: "自动生成左右对比页" }],
          },
          {
            id: "simonw", short: "Simon Willison", name: "Simon Willison", handle: "@simonw",
            role: "simonw/datasette & simonw/llm 作者", url: "https://simonwillison.net/tags/ai-assisted-programming/",
            projects: [{ name: "llm", url: "http://insecure.example.com/llm", desc: "命令行模型工具" }],
            methodology: "用短脚本验证边界", adopted: ["只读探索隔离"], next_ideas: ["已有灵感标题"],
          },
        ],
        dispatches: [
          { id: "d1", pioneer: "poteto", kind: "实战", date: "2026-11-20", title: "Prove It Works <script>x</script>",
            summary: "拒绝只看编译通过", takeaway: "合入前跑整行测试与真浏览器截图", url: "https://github.com/cursor/plugins/tree/main/pstack" },
          { id: "d2", pioneer: "simonw", kind: "架构", date: "2026-11-19", title: "已有灵感标题",
            summary: "用小工具串起工作流", takeaway: "不造重框架", url: "javascript:alert(2)" },
        ],
      },
      upstream: {
        ubuntu: {
          collected_at: now - 300,
          repos: [
            { name: "pstack", role: "vendor", pin: "412990b837dd", latest: "9f3c1d2e4a5b", state: "card-open", why: "命中规则 <img onerror=x>", card: "c1", url: "https://github.com/michael-denyer/pstack-claude" },
            { name: "ponytail", role: "vendor", pin: "96608e078b2d", latest: "96608e078b2d", state: "same", why: "" },
          ],
          feed_items: [
            { id: "f1", pioneer: "simonw", title: "Agentic Coding Notes", at: now - 120, summary: "最新博客摘要", takeaway: "借力 CLI 组合", url: "https://simonwillison.net/2025/Jun/16/the-lethal-trifecta/" },
          ],
          recent_commits: [
            { repo: "pstack", sha: "9f3c1d2e4a5b6071", subject: "feat: add formal check <script>", author: "poteto", at: now - 600, url: "https://github.com/michael-denyer/pstack-claude/commit/9f3c1d2e4a5b6071" },
          ],
        },
      },
    };
    const envOut = String((await imp("views/env.js")).default.render({ active: () => false }, { ...STATUS, upstream: RD.upstream }));
    assert.ok(envOut.includes('href="#radar">去「风向」看人物与提交流 →</a>'), "环境页上游块应带 #radar 跳转链接");

    const H = {}, root = { addEventListener: (t, f) => { (H[t] ||= []).push(f); } }, c = { active: () => true, rerender() {} };
    const fire = async (t, ev) => { for (const f of H[t] || []) await f(ev); };
    radar.mount(root, c);
    await radar.load(c, true);
    assert.equal(radar.head(RD).map(String).join("|"), '行家 <b class="">2</b>|上游仓 <b class="">2</b>|新动态 <b class="hot">3</b>');
    let out = String(radar.render(c, RD));
    for (const w of [
      "<b>2</b><span>关注行家</span>", "<b>2</b><span>追踪代码仓</span>", "<b>4</b><span>动态与最近提交</span>", "<b>3</b><span>已吸收落地实践</span>",
      'id="rd-tab-news"', 'id="rd-tab-pioneers"', 'id="rd-tab-code"', 'data-rd-who="poteto"', 'id="rd-q"',
      "实时博客", "实战", "Prove It Works &lt;script&gt;x&lt;/script&gt;", "怎么借力到我们四机体系",
      'href="https://github.com/cursor/plugins/tree/main/pstack" target="_blank" rel="noopener noreferrer"',
      '<span class="pill ok">已在需求池</span>', "本地模型标疑点 · 已开卡", 'href="#today">去处理金卡 →</a>',
      "feat: add formal check &lt;script&gt;", "命中规则 &lt;img onerror=x&gt;", "把下一步记入灵感池",
    ]) assert.ok(out.includes(w), `风向页缺少「${w}」：\n${out.slice(0, 3500)}`);
    assert.ok(!/<script>|<img\b|href="javascript:|href="http:\/\/insecure/i.test(out), "风向页未拦截 XSS 或不安全外链");
    for (const bad of ["https://127.0.0.1/x", "https://10.0.0.10:8790/api", "https://100.88.1.2/x", "https://ubuntu/x", "https://box.ts.net/x", "https://nas.local/x", "https://u:p@github.com/x", "https://github.com\\@evil.com"])
      assert.equal(safeUrl(bad), "", `safeUrl 未拦截 ${bad}`);
    assert.ok(!/undefined|\[object Object\]|NaN|aria-(pressed|expanded)=""/.test(out), out.slice(0, 2000));
    shortNotes("radar", out);

    // 切换 data-rd-tab 到人物与代码标签，再按土豆姐筛选
    await fire("click", { target: { closest: () => ({ dataset: { rdTab: "pioneers" } }) } });
    out = String(radar.render(c, RD));
    assert.ok(out.includes('id="rd-tab-pioneers" data-rd-tab="pioneers" aria-selected="true"') && !out.includes('id="rd-pane-pioneers" aria-labelledby="rd-tab-pioneers" hidden'));
    await fire("click", { target: { closest: () => ({ dataset: { rdWho: "poteto" } }) } });
    out = String(radar.render(c, RD));
    assert.ok(out.includes('data-rd-who="poteto" aria-pressed="true"') && !out.includes("Agentic Coding Notes"), "按土豆姐筛选后不应出现 Simon 的实时博客");

    // 点 data-rd-save 调 /api/feedback，成功后变成「已在需求池」
    await fire("click", { target: { closest: () => ({ dataset: { rdSave: "disp:d1" } }) } });
    assert.equal(posted.length, 1);
    assert.equal(posted[0][0], "/api/feedback");
    assert.deepEqual(
      { op: posted[0][1].op, kind: posted[0][1].kind, title: posted[0][1].title, component: posted[0][1].component, severity: posted[0][1].severity, agent: posted[0][1].agent },
      { op: "new", kind: "want", title: "Prove It Works <script>x</script>", component: "agent-kit 脚本", severity: "normal", agent: "你（风向）" },
    );
    out = String(radar.render(c, RD));
    assert.ok(!out.includes('data-rd-save="disp:d1"') && out.includes('<span class="pill ok">已在需求池</span>'), "记入灵感池后按钮应变为已在需求池");

    // 空提交流提示与完全空数据渲染
    await fire("click", { target: { closest: () => ({ dataset: { rdClear: "1" } }) } });
    const emptyCommitsOut = String(radar.render(c, { pioneers: RD.pioneers, upstream: { ubuntu: { repos: RD.upstream.ubuntu.repos, recent_commits: [] } } }));
    assert.ok(emptyCommitsOut.includes("等待下一轮上游巡检拉取提交记录。"));
    assert.ok(String(radar.render(c, {})).includes("等待下一轮上游巡检拉取提交记录。"));
    assert.ok(String(radar.render(c, { pioneers: { pioneers: [null], dispatches: [null] }, upstream: { ubuntu: { repos: [null], feed_items: [null], recent_commits: [null] } } })).includes("还没有登记行家档案"));
    globalThis.fetch = fetch0;
    if (win0 === undefined) delete globalThis.window; else globalThis.window = win0;
  }
}
// 本机网络页（views/net.js）：:8791 本机直控模式 vs :8790 中枢模式、固定出口二次警告、Exit-Node 防环路告警、安全分级操作、XSS 转义与 shortNotes
{
  const now = Math.floor(Date.now() / 1000);
  const fetch0 = globalThis.fetch, timer0 = globalThis.setTimeout, win0 = globalThis.window;
  globalThis.setTimeout = () => 0;
  globalThis.window ||= globalThis;
  globalThis.window.toast = () => {};
  const netMod = (await imp("views/net.js")).default;
  const H = {}, root = { addEventListener: (t, f) => { (H[t] ||= []).push(f); } };
  const ctx = { active: () => false, rerender() {} };
  netMod.mount(root, ctx);

  // 1) 本机代理 :8791 模式（/api/local/net 可用）
  const sentLocal = [];
  const LOCAL_DATA = {
    ok: true, host: "mac", collected_at: now - 20,
    proxy: {
      ok: true, listening: true, port: 7897, mode: "rule", connections: 12,
      traffic: { up: 2e6, down: 3e6, upTotal: 1e8, downTotal: 2e9 },
      groups: [{ name: "OPENAI", type: "Select", now: "US-1", fixed: "US-1", egress: "OpenAI",
        nodes: [{ name: "US-1", type: "VLESS", alive: true, delay: 180 }, { name: "JP<x>", type: "VMess", alive: true, delay: 95 }] }],
    },
    verify: {
      gate_ok: false, collected_at: now - 30, expected_country: "US",
      proxy: { listening: true, port: 7897, pinned_ok: true, pinned_now: "US-1" },
      egress_trace: { ok: true, loc: "JP", ms: 42 },
      tailscale: { exit_active: true },
      browser_hygiene: { webrtc_locked: true, doh_off: true },
      issues: [{ code: "tailscale-exit-loop" }],
    },
    tailscale: {
      installed: true, state: "Running", version: "1.76.0", tailnet: "example.ts.net",
      self: { name: "mac", ip: "100.64.0.2", dns: "mac.example.ts.net", exit_node: true },
      exit_node: { active: true, id: "n1", name: "exit-<bad>" },
      netcheck: { at: now - 60, udp: true, hard_nat: false, nearest: "hkg", derp: [{ code: "hkg", name: "Hong Kong", ms: 25 }] },
      peers: [{ name: "ubuntu", ip: "100.64.0.1", dns: "ubuntu.example.ts.net", online: true, active: true, cur_addr: "10.0.0.10:41641", rx: 1024, tx: 2048 },
        { name: "win-desktop", ip: "100.64.0.3", online: true, relay: "hkg" }],
    },
  };
  globalThis.fetch = async (url, opt) => {
    if (opt?.method === "POST") {
      sentLocal.push([url, JSON.parse(opt.body), opt.headers?.["X-Bridge"]]);
      return { status: 200, json: async () => ({ ok: true, now: "JP<x>", ms: 12.3, via: "10.0.0.10:41641", kind: "lan", netcheck: LOCAL_DATA.tailscale.netcheck }) };
    }
    if (url.startsWith("/api/local/net")) return { ok: true, status: 200, json: async () => LOCAL_DATA };
    throw new Error("unexpected url " + url);
  };
  await netMod.load(ctx, true);
  let out = String(netMod.render(ctx, {}));
  for (const w of ["本机直控 :8791", "mac", "JP&lt;x&gt;", "OpenAI 固定出口", "Exit-Node 防环路告警", "exit-&lt;bad&gt;", "10.0.0.10:41641", "中转 hkg", "清除 Exit-Node", "重连 Tailscale (up)", 'data-node="run"'])
    assert.ok(out.includes(w), `net.js 本机模式缺少「${w}」`);
  assert.ok(!out.includes("tailscale down") && !out.includes("net-ts-down"), "严禁提供 down");
  assert.ok(!/<bad>|<x>|undefined|\[object Object\]|NaN/.test(out), "net.js 本机模式漏出未转义标签或 undefined");
  shortNotes("net", out);

  // 点两下切固定出口节点（第一下只警告 arm，第二下发 confirm_egress: true + X-Bridge: 1）
  const activeCtx = { active: () => true, rerender() {} };
  netMod.mount(root, activeCtx);
  const fireNet = async (ds) => { for (const f of H.click) await f({ target: { closest: () => ({ dataset: ds }) } }); };
  const selKey = JSON.stringify(["OPENAI", "JP<x>"]);
  await fireNet({ netPxSel: selKey, egress: "OpenAI" });
  assert.equal(sentLocal.length, 0, "固定出口第一下只进入二次确认态");
  assert.ok(String(netMod.render(activeCtx, {})).includes("警告：会换 OpenAI 固定出口，确认切换"));
  await fireNet({ netPxSel: selKey, egress: "OpenAI" });
  assert.deepEqual(sentLocal[0], ["/api/local/action", { action: "proxy_select", group: "OPENAI", name: "JP<x>", confirm_egress: true }, "1"]);

  // 2) 中枢 :8790 模式（/api/local/net 返回 404）
  const sentHub = [];
  globalThis.fetch = async (url, opt) => {
    if (opt?.method === "POST") {
      sentHub.push([url, JSON.parse(opt.body), opt.headers?.["X-Bridge"]]);
      return { status: 200, json: async () => ({ ok: true, action: "clear-exit", exit_active: false }) };
    }
    if (url.startsWith("/api/local/net")) return { ok: false, status: 404, json: async () => ({ ok: false }) };
    if (url.startsWith("/api/proxy")) return { ok: true, status: 200, json: async () => ({ ...LOCAL_DATA.proxy, hub: "ubuntu" }) };
    if (url.startsWith("/api/tailscale")) return { ok: true, status: 200, json: async () => ({ ok: true, machine: "ubuntu", nodes: { ubuntu: { ts: LOCAL_DATA.tailscale }, mac: { ts: { installed: true, state: "Running", self: { ip: "100.64.0.2" } } } } }) };
    throw new Error("unexpected url " + url);
  };
  await netMod.load(ctx, true);
  out = String(netMod.render(ctx, { net_verify: { ubuntu: LOCAL_DATA.verify, mac: { ...LOCAL_DATA.verify, gate_ok: true, tailscale: { exit_active: false }, collected_at: now - 30 } } }));
  for (const w of ["中枢模式 :8790", "切非 ubuntu 本机请在本机 :8791 或桌面端操作", "四台机器网络摘要", "请在该机 :8791 或桌面端操作"])
    assert.ok(out.includes(w), `net.js 中枢模式缺少「${w}」`);
  shortNotes("net", out);
  await fireNet({ netTsClearExit: "1" });
  assert.equal(sentHub.length, 0, "清除 Exit-Node 第一下只确认");
  await fireNet({ netTsClearExit: "1" });
  assert.deepEqual(sentHub[0], ["/api/tailscale/clear-exit", {}, "1"]);

  globalThis.fetch = fetch0;
  globalThis.setTimeout = timer0;
  if (win0 === undefined) delete globalThis.window; else globalThis.window = win0;
}
// 舰艇的「设备」页（第 3 步「设备看护」）：设备名、盘名、告警读成一句话、排序、三块数字
{
  const f = await imp("views/pod_fleet.js");
  assert.deepEqual(f.deviceLabel("_vessel:host", true), { title: "舰艇主机", owner: "" });
  assert.deepEqual(f.deviceLabel("alice:desk", false), { title: "desk", owner: "alice" });
  assert.equal(f.diskLabel("repos", true), "仓库");
  assert.equal(f.diskLabel("repos", false), "repos");
  assert.equal(f.diskLabel("disk-1", false), "磁盘");
  assert.equal(f.diskLabel("disk-2", false, 2), "磁盘 2");
  assert.equal(f.bytes(1536), "1.5 KB"); assert.equal(f.bytes(500 * 1024 ** 3), "500 GB"); assert.equal(f.bytes(-1), "—");
  const now = 10_000;
  assert.equal(f.ago(now - 30, now), "刚刚"); assert.equal(f.ago(now - 125, now), "2 分钟前"); assert.equal(f.ago(0, now), "—");
  const disk = { id: "a", device: "_vessel:host", hub: true, kind: "disk", level: "critical", item: "repos", since: now - 60, used_pct: 96.4, state: "open" };
  assert.deepEqual(f.alertLine(disk, now), { title: "磁盘占用过高", where: "舰艇主机", detail: "仓库用了 96%", critical: true });
  const offline = { id: "b", device: "alice:desk", hub: false, kind: "offline", level: "critical", item: "connection", since: now - 60, state: "acknowledged" };
  assert.equal(f.alertLine(offline, now).detail, "最后一次报到在 16 分钟前");
  assert.equal(f.alertLine(offline, now).where, "desk（alice）");
  const warn = { ...disk, id: "c", level: "warning", device: "alice:desk", hub: false, item: "disk-1", since: now - 10 };
  assert.deepEqual(f.sortAlerts([offline, warn, disk]).map((a) => a.id), ["a", "c", "b"]);
  const devices = [{ name: "bob:pc", status: "offline", disks: [] }, { name: "alice:desk", status: "online", disks: [{ mount: "disk-1", used_pct: 91 }] },
    { name: "_vessel:host", hub: true, status: "online", disks: [{ mount: "data", used_pct: 40 }, { mount: "repos", used_pct: null }] }];
  assert.deepEqual(f.sortDevices(devices).map((d) => d.name), ["_vessel:host", "alice:desk", "bob:pc"]);
  assert.deepEqual(f.summary(devices, [offline, warn, disk]), { open: 2, critical: true, online: 2, total: 3,
    fullest: { used_pct: 91, where: "desk" } });
  assert.equal(f.summary([devices[2]], []).fullest.where, "舰艇主机 数据");
  assert.ok(!/innerHTML|insertAdjacentHTML|outerHTML/.test(readFileSync(path.join(root, "views", "pod_fleet.js"), "utf8")), "设备页只用 textContent");
}
// 项目舱周报组件（pod_weekly.js）与组件/自研插件页（pod_plugins.js）：纯函数 + 零 XSS 静态门禁
{
  const wk = await imp("views/pod_weekly.js");
  assert.equal(wk.isoWeekOf("2026-01-01"), "2026-W01");
  assert.equal(wk.isoWeekOf("2025-12-29"), "2026-W01");
  assert.equal(wk.isoWeekOf("2026-01-04"), "2026-W01");
  assert.equal(wk.isoWeekOf("2026-01-05"), "2026-W02");
  assert.equal(wk.isoWeekOf("2026-12-31"), "2026-W53");
  assert.equal(wk.isoWeekOf("2021-01-01"), "2020-W53");
  assert.equal(wk.isoWeekOf(new Date("2026-12-05T00:00:00Z")), "2026-W49");
  assert.match(wk.isoWeekOf(), /^\d{4}-W(?:0[1-9]|[1-4]\d|5[0-3])$/);
  assert.equal(wk.isoWeekOf("not-a-date"), "");
  assert.equal(wk.isoWeekOf("2026-02-30"), "");

  for (const goodPeriod of ["2026-W01", "2026-W53", "2020-W53", "2025-W52", "2024-02-29", "1970-01-01"]) {
    assert.equal(wk.isValidWeeklyPeriod(goodPeriod), true, `应允许有效周期：${goodPeriod}`);
  }
  for (const badPeriod of ["2025-W53", "2024-W53", "2026-02-29", "2026-02-31", "2026-04-31", "0000-W01", "1969-12-31", "2026-W00", "2026-W54"]) {
    assert.equal(wk.isValidWeeklyPeriod(badPeriod), false, `应拒绝非法周期：${badPeriod}`);
  }

  for (const good of [
    "shot.png", "photo.JPG", "pic.jpeg", "anim.webp", "loop.gif",
    "demo.mp4", "clip.webm", "rec.MOV", "spec.pdf", "notes.md",
    "readme.txt", "metrics.csv", "meta.json", "build.log",
    "bundle.zip", "sheet.xlsx", "report.docx", "deck.pptx",
    "阶段汇报-v2.pdf", "report.v1.2.pdf", "中".repeat(38) + ".png",
  ]) {
    assert.equal(wk.isAllowedAttachmentName(good), true, `应允许白名单附件：${good}`);
  }
  for (const bad of [
    "", "noext", ".env", ".hidden.png", "secret.env", "xss.svg", "page.html", "x.htm",
    "run.js", "mod.mjs", "go.sh", "app.exe", "cmd.bat", "script.ps1", "lib.dll", "lib.so",
    "tls.key", "cert.pem", "../a.png", "a/b.png", "a\\b.png", "a.png ", " a.png", "   .pdf",
    "oauth_creds.json", "credentials.json", "auth.json",
    "evil.svg.png", "secret.key.txt", "app.env.json", "page.html.pdf", "run.sh.log", "x.js.txt", "cert.pem.txt", "bin.exe.zip",
    "foo. html .png", "foo. .png", "vault.kdbx.txt", "shell.php.txt", "run.cgi.log", "app.jar.zip", "setup.msi.zip", "macro.vbs.txt", "page.hta.txt", "screen.scr.png", "cmd.com.txt", "link.pif.txt", "keys.reg.txt",
    "bad\n.png", "a.".repeat(62) + "png", "x".repeat(117) + ".png", "中".repeat(39) + ".png",
  ]) {
    assert.equal(wk.isAllowedAttachmentName(bad), false, `应拒绝危险或非法附件：${JSON.stringify(bad)}`);
  }

  const sampleItems = [
    { id: "w1", source: "manual", period: "2026-W49", title: "完成插件面板", body: "联调通过", author: "alice", attachments: [{ path: "weekly/alice/2026-W49/a_demo.png", name: "demo.png", size: 1024 }] },
    { id: "w2", source: "auto", period: "2026-W48", title: "自动周汇总", body: "合并 4 张卡", author: "vessel-bot", attachments: [] },
    { id: "w3", source: "legacy_report", period: "2025-11-20", title: "历史迁移周报", body: "阶段总结", author: "bob", attachments: [] },
    { id: "w4", source: "legacy_entry", period: "2025-11-12", title: "历史进度记录", body: "基准数据", author: "carol", attachments: [] },
  ];
  assert.equal(wk.filterWeeklyItems(sampleItems).length, 4);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { source: "manual" }).map((r) => r.id), ["w1"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { source: "auto" }).map((r) => r.id), ["w2"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { source: "legacy" }).map((r) => r.id), ["w3", "w4"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { source: "legacy_report" }).map((r) => r.id), ["w3"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { period: "2026-W4" }).map((r) => r.id), ["w1", "w2"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { query: "DEMO.PNG" }).map((r) => r.id), ["w1"]);
  assert.deepEqual(wk.filterWeeklyItems(sampleItems, { query: "carol" }).map((r) => r.id), ["w4"]);
  assert.deepEqual(wk.filterWeeklyItems(null), []);

  assert.equal(
    wk.buildWeeklyUploadUrl("demo_proj", "2026-W49", "shot.png"),
    "/api/vessel/weekly/upload?project=demo_proj&period=2026-W49&filename=shot.png",
  );
  assert.equal(
    wk.buildWeeklyUploadUrl("8092-1", "2026-12-05", "周报.pdf"),
    "/api/vessel/weekly/upload?project=8092-1&period=2026-12-05&filename=%E5%91%A8%E6%8A%A5.pdf",
  );
  for (const args of [
    ["../escape", "2026-W49", "shot.png"],
    ["demo", "2025-W53", "shot.png"],
    ["demo", "2026-02-31", "shot.png"],
    ["demo", "2026-W99", "shot.png"],
    ["demo", "bad", "shot.png"],
    ["demo", "2026-W49", "xss.svg"],
    ["demo", "2026-W49", "evil.svg.png"],
    ["demo", "2026-W49", "../shot.png"],
  ]) {
    assert.throws(() => wk.buildWeeklyUploadUrl(...args), `应拒绝非法上传参数：${JSON.stringify(args)}`);
  }

  const pl = await imp("views/pod_plugins.js");
  assert.equal(pl.pluginStatusMeta("running").tone, "ok");
  assert.equal(pl.pluginStatusMeta("running").running, true);
  assert.equal(pl.pluginStatusMeta("running").canStop, true);
  assert.equal(pl.pluginStatusMeta("pending").tone, "warn");
  assert.equal(pl.pluginStatusMeta("pending").canApprove, true);
  assert.equal(pl.pluginStatusMeta("pending").canReject, true);
  assert.equal(pl.pluginStatusMeta("approved").tone, "info");
  assert.equal(pl.pluginStatusMeta("approved").canStart, true);
  assert.equal(pl.pluginStatusMeta("crashed").tone, "danger");
  assert.equal(pl.pluginStatusMeta("crashed").canStart, true);
  assert.equal(pl.pluginStatusMeta("revoked").tone, "danger");
  assert.equal(pl.pluginStatusMeta("revoked").canStart, false);
  assert.equal(pl.pluginStatusMeta("revoked").canRevoke, false);
  assert.equal(pl.pluginStatusMeta("weird").label, "weird");

  const validSha = "A".repeat(64);
  const okDraft = pl.validatePluginDraft({
    id: "metrics-agent",
    name: "指标常驻插件",
    version: "1." + "0".repeat(38),
    description: "定期采样公开构建指标\n支持多行说明",
    entrypoint: "bin/metrics-agent",
    sha256: validSha,
    capabilities: ["ui_panel", "dispatch_subtasks", "ui_panel"],
    projects: "alpha, beta, alpha",
    resident: true,
  });
  assert.equal(okDraft.ok, true, JSON.stringify(okDraft));
  assert.equal(okDraft.value.sha256, "a".repeat(64));
  assert.equal(okDraft.value.description, "定期采样公开构建指标\n支持多行说明");
  assert.deepEqual(okDraft.value.capabilities, ["ui_panel", "dispatch_subtasks"]);
  assert.deepEqual(okDraft.value.projects, ["alpha", "beta"]);
  assert.equal(pl.validatePluginDraft({ ...okDraft.value, description: "说".repeat(500) }).ok, true);
  assert.equal(pl.validatePluginDraft({ ...okDraft.value, name: "🚀".repeat(80) }).ok, true);

  assert.equal(pl.buildExtPanelUrl("metrics-agent", "alpha", ["alpha", "beta"]), "/api/vessel/ext/metrics-agent/?project=alpha");
  assert.equal(pl.buildExtPanelUrl("metrics-agent", "Alpha", ["alpha", "beta"]), "/api/vessel/ext/metrics-agent/?project=Alpha");
  assert.equal(pl.buildExtPanelUrl("metrics-agent", "alpha", ["beta"]), "/api/vessel/ext/metrics-agent/");
  assert.equal(pl.buildExtPanelUrl("metrics-agent", "alpha", []), "/api/vessel/ext/metrics-agent/");

  const baseDraft = okDraft.value;
  for (const [label, patch] of [
    ["保留内置名", { id: "weekly" }],
    ["非法大写 ID", { id: "BadPlugin" }],
    ["过短 ID", { id: "a" }],
    ["目录穿越入口", { entrypoint: "../bin/a" }],
    ["绝对路径入口", { entrypoint: "/usr/bin/a" }],
    ["反斜杠入口", { entrypoint: "bin\\a" }],
    ["敏感文件名入口", { entrypoint: "conf/.env" }],
    ["非法 SHA-256", { sha256: "1234" }],
    ["空能力集", { capabilities: [] }],
    ["未知能力", { capabilities: ["root_shell"] }],
    ["非法项目 ID", { projects: ["../secret"] }],
    ["空版本号", { version: "" }],
    ["超长版本号", { version: "1." + "0".repeat(39) }],
    ["说明超 500 字", { description: "说".repeat(501) }],
    ["说明含控制字符", { description: "bad\tcontrol" }],
    ["说明含 CR", { description: "bad\rline" }],
    ["空名称", { name: "   " }],
    ["名称超 80 字符", { name: "🚀".repeat(81) }],
  ]) {
    const res = pl.validatePluginDraft({ ...baseDraft, ...patch });
    assert.equal(res.ok, false, `validatePluginDraft 应拦截「${label}」`);
    assert.ok(res.errors.length > 0);
  }

  // 零 XSS 静态门禁 + pod_shell 页签顺序兼容断言
  const xssSinkRe = /\b(?:innerHTML|insertAdjacentHTML|outerHTML|eval)\b|\bnew\s+Function\b|\bdocument\.write\b/;
  for (const file of ["pod_weekly.js", "pod_plugins.js", "pod_shell.js"]) {
    const src = readFileSync(path.join(root, "views", file), "utf8");
    assert.ok(!xssSinkRe.test(src), `${file} 命中禁用 DOM/代码执行 API（严禁 innerHTML/insertAdjacentHTML/outerHTML/eval/new Function/document.write）`);
  }
  const podShellSrc = readFileSync(path.join(root, "views", "pod_shell.js"), "utf8");
  assert.ok(
    podShellSrc.includes("const labels = ['概览与周报', '分支与 PoW', '文件与清理', '项目群聊', '智力中枢', '组件与插件'];"),
    "pod_shell.js 必须保留前 5 个页签原顺序并把「组件与插件」放在第 6 位（下标 5）",
  );
  assert.ok(podShellSrc.includes("disposeChat?.setVisible(index === 3);"), "项目群聊页签下标必须保持为 3");
}
// 项目舱的验收项按档位数（12-04）：轻档三项；标准档、严格档四项，标准档的第四项是出卡人的一次审查
{
  const { describeTaskPow } = await imp("views/pod_shell.js");
  const all = { commit: true, test: true, diff_scope: true, blind_reviews: true, reviews_required: true };
  const light = describeTaskPow({ tier: "light", pow: { ready: true, checks: { ...all, blind_reviews: false } } });
  assert.deepEqual([light.ready, light.summary, light.lamps.length], [true, "三项验证通过", 3]);
  const standard = describeTaskPow({ tier: "standard", pow: { ready: false, checks: { ...all, blind_reviews: false } } });
  assert.deepEqual([standard.summary, standard.lamps.map((l) => l.label)], ["3 / 4 项已通过", ["提交祖先链", "验收测试", "变更范围", "审查"]]);
  const strict = describeTaskPow({ tier: "strict", pow: { ready: true, checks: all } });
  assert.deepEqual([strict.summary, strict.lamps[3].label], ["四项验证通过", "跨厂双盲审查"]);
}
console.log(`前端新结构：html 转义、组件、${MIGRATED.length} 个页面模块都对；M8 搬过来的页都画得出来；舰艇设备页的读法对；项目舱按档位数验收项`);

"use strict";
// 5 组导航（总计划 M2）的纯函数：每个页签都明确归到一组、每组至少一页、手机底栏的组都存在、旧地址照样打开。node tools/test_nav.js
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const source = fs.readFileSync(path.join(__dirname, "../static/app.js"), "utf8").replace(/\r\n/g, "\n");   // Windows 检出可能是 CRLF
const grab = (re, what) => { const m = source.match(re); assert.ok(m, `${what} 在 app.js 里找不到`); return m[0]; };
const code = [
  grab(/^const TABS = \[[\s\S]*?\]\.map\([^\n]*\n/m, "TABS"),
  grab(/^const GROUPS = \[[\s\S]*?\.map\([^\n]*\n/m, "GROUPS"),
  grab(/^const TAB_GROUP = \{[\s\S]*?\};\n/m, "TAB_GROUP"),
  grab(/^const PHONE_GROUPS = [^\n]*\n/m, "PHONE_GROUPS"),
  grab(/^const tabFromHash = [^\n]*\n/m, "tabFromHash"),
  grab(/^const KEY_GROUP = [^\n]*\n/m, "KEY_GROUP"),
  grab(/^const keyPlan = [\s\S]*?\]\);\n/m, "keyPlan"),
  "({ TABS, GROUPS, TAB_GROUP, PHONE_GROUPS, tabFromHash, KEY_GROUP, keyPlan })",
].join("");
const { TABS, GROUPS, TAB_GROUP, PHONE_GROUPS, tabFromHash, KEY_GROUP, keyPlan } = vm.runInNewContext(code);
const groupIds = Array.from(GROUPS, (g) => g.id);   // vm 里来的数组原型不同：先拷到这边

for (const t of TABS) assert.ok(groupIds.includes(TAB_GROUP[t.id]), `页签 ${t.id} 没有明确归到哪一组`);
for (const g of groupIds) assert.ok(TABS.some((t) => TAB_GROUP[t.id] === g), `组 ${g} 一页都没有`);
for (const g of PHONE_GROUPS) assert.ok(groupIds.includes(g), `手机底栏的组 ${g} 不存在`);
assert.equal(PHONE_GROUPS.length, 4, "手机底栏 4 组 + 更多");
assert.equal(TABS.length, 26, "共有 26 个页签");
assert.equal(TAB_GROUP.overview, "today");
assert.equal(TAB_GROUP.radar, "radar");
assert.equal(TAB_GROUP.proxy, "machines");
assert.equal(TAB_GROUP.net, "machines", "「本机网络」页签归入 machines 组");
assert.equal(TAB_GROUP.monitor, "machines");
assert.equal(TAB_GROUP.plugins, "settings", "「插件」页（阶段 2）在设置组");
assert.deepEqual(groupIds, ["today", "work", "radar", "machines", "projects", "files", "settings"]);
for (const g of GROUPS) assert.ok(TABS.some((t) => t.id === g.ic) || g.ic === "overview", `组 ${g.id} 的图标 ${g.ic} 不是任何页签的图标`);

// 旧地址：#overview、#today 都是总览；带参数的链接（审批卡、手机通知）取 ? 前面
assert.equal(tabFromHash("#today"), "overview");
assert.equal(tabFromHash("#overview"), "overview");
assert.equal(tabFromHash("#net"), "net");
assert.equal(tabFromHash("#projects?project=example"), "projects");
assert.equal(tabFromHash(""), "");
assert.equal(tabFromHash("monitor"), "monitor");

// 键盘（M8）：g 之后的字母换组，每组都有一个字母；没按 g 时 t / m 这些字母不做事；其余键各对各的
assert.deepEqual(Object.values(KEY_GROUP).sort(), [...groupIds].sort());
assert.deepEqual(Array.from(keyPlan("w", true)), ["group", "work"]);
assert.deepEqual(Array.from(keyPlan("r", true)), ["group", "radar"]);
assert.deepEqual(Array.from(keyPlan("r", false)), ["none"]);
assert.deepEqual(Array.from(keyPlan("w", false)), ["none"]);
assert.deepEqual(Array.from(keyPlan("g", false)), ["wait-g"]);
assert.deepEqual(Array.from(keyPlan("j", false)), ["move", 1]);
assert.deepEqual(Array.from(keyPlan("k", true)), ["move", -1]);
for (const [k, a] of [["/", "search"], ["Enter", "enter"], ["?", "help"], ["Escape", "esc"], ["x", "none"]]) assert.equal(keyPlan(k, false)[0], a, k);
console.log(`导航：${TABS.length} 个页签分到 ${GROUPS.length} 组，旧地址都能打开；键盘换组 ${Object.keys(KEY_GROUP).length} 个字母`);

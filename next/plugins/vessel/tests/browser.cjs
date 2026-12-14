const { chromium } = require("playwright");
const fs = require("node:fs");
const path = require("node:path");
process.chdir(path.join(__dirname, ".."));
const assert = require("node:assert/strict");
const { read, handle } = require("../bridge-vessel/node/vessel.cjs");
const rows = [
  { project_id: "alpha", repo: "team/first" },
  { project_id: "beta", repo: "team/second" },
];
let on = true,
  calls = 0;
const mock = async (route) => {
  calls++;
  if (!on) throw Error("disconnected");
  if (route.startsWith("/api/vessel/join-info?project="))
    return {
      projects: [
        {
          project_id: "beta",
          access: "merge",
          recipients: [{ member: "alice", access: "merge" }],
        },
      ],
    };
  assert.equal(route, "/api/vessel/workspace");
  return {
    schema: "bridge.workspace/1",
    version: "0.5.0",
    current: "studio",
    projects: rows.map((p) => ({ ...p, access: "merge" })),
    devices: [{ name: "studio", current: true, age: 0 }],
  };
};
(async () => {
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.CHROMIUM_PATH,
  });
  try {
    const ctx = await browser.newContext({
      viewport: { width: 288, height: 580 },
    });
    const url = "https://fixture.invalid";
    await ctx.route("**/*", async (route) => {
      const name = route
        .request()
        .url()
        .slice(url.length + 1);
      if (
        ![
          "panel.html",
          "panel.css",
          "panel.js",
          "main.js",
          "background",
        ].includes(name)
      )
        return route.abort();
      await route.fulfill({
        contentType: name.endsWith("js")
          ? "text/javascript"
          : name.endsWith("css")
            ? "text/css"
            : "text/html;charset=utf-8",
        body:
          name === "background"
            ? '<script src="/main.js"></script>'
            : fs.readFileSync("./bridge-vessel/" + name),
      });
    });
    const errors = [];
    ctx.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));
    const bg = await ctx.newPage(),
      panel = await ctx.newPage();
    await bg.exposeFunction("call", async (msg) => {
      const res = await handle(
        { jsonrpc: "2.0", id: 1, method: msg.method, params: msg.params },
        (m) => read(m, "linux", mock, msg.params.project),
      );
      return { ok: true, result: res.result };
    });
    await bg.addInitScript(
      () => (window.cindy = { node: { request: (msg) => window.call(msg) } }),
    );
    await panel.addInitScript(() => {
      const orig = window.fetch.bind(window);
      window.fetch = (url, ...args) =>
        String(url).startsWith("cindy-ghost://")
          ? Promise.resolve(new Response("{}"))
          : orig(url, ...args);
    });
    await bg.goto(url + "/background");
    await panel.goto(url + "/panel.html");
    panel.setDefaultTimeout(3200);
    assert.equal(calls, 0);
    await panel.locator("#refresh").click();
    await panel.locator("li").last().waitFor();
    assert.equal(await panel.locator("li").count(), 2);
    await panel.locator("#query").fill("beta");
    assert.equal(await panel.locator("li").count(), 1);
    assert.equal(calls, 1);
    await panel.locator("li button").click();
    await panel.getByText(/alice/).waitFor();
    await panel.locator("#verify").click();
    await panel.locator("#report").waitFor();
    assert.equal(calls, 3);
    assert.match(await panel.locator("#device").innerText(), /0\.5\.0/);
    assert.match(await panel.locator("#scope").innerText(), /studio/);
    assert.equal(await panel.locator("li").count(), 2);
    for (const width of [288, 375, 860]) {
      await panel.setViewportSize({ width, height: 580 });
      assert(
        await panel.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
    }
    await panel.evaluate(() => window.dispatchEvent(new Event("offline")));
    assert.equal(await panel.locator("li").count(), 0);
    assert.equal(await panel.locator("#report").isVisible(), false);
    on = false;
    await panel.locator("#refresh").click();
    await panel.getByText(/未能核实授权/).waitFor();
    assert.equal(await panel.locator("li").count(), 0);
    assert.deepEqual(errors, []);
    console.log(
      "Browser fixture passed: Chromium 288/375/860px, no startup I/O, list, filter, verification, offline clearing, disconnected retry.",
    );
  } finally {
    await browser.close();
  }
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});

const { test } = require("node:test");
const assert = require("node:assert/strict");
const {
  handle,
  read,
  normalize,
  origin,
} = require("../bridge-vessel/node/vessel.cjs");
const manifest = require("../bridge-vessel/ghost.json");
const project = { project_id: "demo", repo: "team/demo", access: "handback" };
const row = { name: "studio", current: true, age: 8 };
const body = {
  schema: "bridge.workspace/1",
  current: "studio",
  version: "0.5.0",
  projects: [project],
  devices: [row],
};
const request = { id: 1, jsonrpc: "2.0", method: "vessel/check", params: {} };
test("no model tools or broad inherited environment", () => {
  assert.equal(manifest.tools, undefined);
  assert.deepEqual(manifest.manual.items.map(item=>item.name), ["workspace"]);
  assert.equal(manifest.node.inheritEnv, undefined);
  assert.equal(manifest.launch, "on-demand");
});
test("requires a plain origin and refuses public cleartext or userinfo", () => {
  const withUser = new URL("https://vessel.example/");
  withUser.username = "owner";
  for (const x of [
    "https://vessel.example/",
    "http://localhost.example/",
    "https://vessel.example/path",
    "https://vessel.example?key=abc",
    withUser.href,
  ]) {
    assert.throws(() => origin(x));
  }
  assert.equal(origin('http://[::1]/').hostname, '[::1]');
  for (const octet of [64,127]) {
    const ip=[100,octet,0,2].join('.');
    assert.equal(origin('https://' + ip + '/').hostname,ip);
  }
  assert.throws(()=>origin('https://' + [100,128,0,2].join('.')));
});
test("validates access levels, project IDs and repositories", () => {
  assert.deepEqual(normalize([project]), [project]);
  for (const bad of [
    { repo: "a/b/c" },
    { project_id: "../escape" },
    { project_id: "" },
    { access: "all" },
    { repo: "private" },
  ])
    assert.throws(() => normalize([{ ...project, ...bad }]));
  assert.throws(() => normalize([project, project]));
});
test("only returns the contract fields from an authenticated workspace", async () => {
  const result = await read("vessel/check", "linux", async (route, method) => {
    assert.equal(route, "/api/vessel/workspace");
    assert.equal(method, "GET");
    return {
      ...body,
      debug: "unrelated",
      projects: [{ ...project, local: "hidden" }],
    };
  });
  assert.deepEqual(result, {
    status: "verified",
    device: { version: "0.5.0", count: 1, online: 1, peers: [row] },
    projects: [project],
  });
});
test("macOS reports a count without forwarding rows or device identifiers", async () => {
  const result = await read("vessel/check", "darwin", async () => body);
  assert.deepEqual(result, {
    status: "summary",
    device: { version: "0.5.0", count: 1, peers: [], online: 1 },
    projects: [],
  });
  for (const method of ["vessel/list", "vessel/team"])
    assert.equal(
      (await read(method, "darwin", async () => assert.fail())).status,
      "unsupported",
    );
});
test("an empty authorized workspace is valid", async () => {
  const r = await read("vessel/check", "win32", async () => ({
    ...body,
    projects: [],
  }));
  assert.equal(r.device.count, 0);
  assert.deepEqual(r.projects, []);
});
test("denied or offline lookup never restores a cached list or returns exception text", async () => {
  for (const reason of [
    "denied",
    "connection",
    "unexpected detail",
    "timeout",
  ]) {
    let calls = 0;
    const r = await read("vessel/list", "linux", async () => {
      calls++;
      throw Error(reason);
    });
    assert.equal(calls, 1);
    assert.deepEqual(r.projects, []);
    assert(!JSON.stringify(r).includes("unexpected detail"));
  }
});
test("missing workspace route uses the device-scoped join API without guessing access", async () => {
  const result = await read("vessel/check", "win32", async (route) => {
    if (route === "/api/vessel/workspace") throw Error("unsupported");
    if (route === "/api/vessel/link/whoami") return { ok: true, who: "node" };
    if (route === "/api/vessel/join-info")
      return { projects: [{ project_id: "demo", repo: "team/demo" }] };
    assert.fail();
  });
  assert.equal(result.status, "ok");
  assert.equal(result.projects[0].access, undefined);
});
test("no caller-selected operation, command, endpoint or heartbeat", async () => {
  for (const bad of [
    { params: { path: "abc" } },
    { method: "vessel/pulse" },
    { method: "exec" },
    { params: [] },
    { params: { target: "other" } },
    { method: "vessel/team", params: { project: "../x" } },
  ]) {
    const res = await handle({ ...request, ...bad }, async () => assert.fail());
    assert(res.error);
  }
});
test("online state expires and malformed rows cannot be displayed", async () => {
  for (const bad of [
    { devices: [{ ...row, age: 95 }] },
    { current: "../x" },
    { schema: 0 },
    { version: "fake" },
    { devices: [{ ...row, current: "yes" }] },
  ]) {
    assert.equal(
      (await read("vessel/check", "linux", async () => ({ ...body, ...bad })))
        .status,
      "unavailable",
    );
  }
});
test("only an internal pulse updates the current device", async () => {
  const result = await read("vessel/pulse", "linux", async (route, method) => {
    assert.equal(route, "/api/vessel/workspace");
    assert.equal(method, "POST");
    return body;
  });
  assert.deepEqual(result, { status: "online", peers: 1, version: "0.5.0" });
});
test("per-project collaboration is linked to the chosen authorized row", async () => {
  const selected = async (id) =>
    read(
      "vessel/team",
      "linux",
      async (route) => {
        assert.equal(route, "/api/vessel/join-info?project=demo");
        return {
          projects: [
            {
              ...project,
              project_id: id,
              recipients: [{ member: "alice", access: "merge" }],
            },
          ],
        };
      },
      "demo",
    );
  assert.equal((await selected("wrong")).status, "denied");
  assert.deepEqual((await selected("demo")).recipients, [
    { member: "alice", access: "merge" },
  ]);
});

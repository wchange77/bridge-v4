"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { resolve } = require("node:path");
const { createHash } = require("node:crypto");
const { read, normalize, checkProbe, fingerprint, handle } = require("../bridge-vessel/node/vessel.cjs");
const manifest = require("../bridge-vessel/ghost.json");
const batch = "a".repeat(32);
const rows = [
  { project_id: "zeta", repo: "app" },
  { project_id: "alpha", repo: "team/web" },
];
const digest = createHash("sha256").update('[["alpha","team/web"],["zeta","app"]]').digest("hex");

function observation(challenge, os = "linux", at = 100) {
  return {
    schema: 1,
    platform: os,
    batch_id: challenge,
    online: true,
    observed_at: at,
    device_id: "hidden",
    process: {
      running: true,
      pid: 42,
      started_at: 1,
      instance_id: "1".repeat(32),
      version: "0.4.6",
      sha256: "0".repeat(64),
    },
    retest: {
      passed: true,
      at,
      instance_id: "1".repeat(32),
      batch_id: challenge,
      project_count: 2,
      projects_sha256: digest,
    },
  };
}

test("no model tools, network grant or extra inherited environment", () => {
  assert.equal(manifest.schemaVersion, 3);
  assert.equal(manifest.panel.position, "tab");
  assert.equal(manifest.launch, "on-demand");
  assert.equal(manifest.node.protocol, "json-rpc-stdio");
  for (const field of ["network", "tools", "agent", "harnesses", "secrets"])
    assert.equal(manifest[field], undefined);
  assert.equal(manifest.node.inheritEnv, undefined);
  assert.equal(manifest.node.secretBindings, undefined);
});

test("the CLI may return only safe, unambiguous project pairs", () => {
  const withExtras = rows.map((row) => ({ ...row, other: "removed" }));
  assert.deepEqual(normalize(JSON.stringify({ projects: withExtras })), rows);
  assert.equal(fingerprint(rows), digest);
  assert.deepEqual(normalize('{"projects":[]}'), []);
  for (const project of [
    null,
    {},
    { project_id: "../a", repo: "a" },
    { project_id: "r", repo: "/a" },
    { project_id: "x", repo: "a//b" },
    { project_id: "x", repo: "<em>i</em>" },
    { project_id: "zeta", repo: "other" },
    { project_id: "x", repo: "a..b" },
  ])
    assert.throws(() => normalize(JSON.stringify({ projects: [...rows, project] })));
  assert.throws(() => normalize("{}"));
  assert.throws(() => normalize(JSON.stringify({ projects: Array(5001).fill(rows[0]) })));
});

test("no caller-chosen method, command, path or arguments", async () => {
  let calls = 0;
  const run = async () => {
    calls++;
  };
  const req = { jsonrpc: "2.0", id: 1, method: "vessel/list" };
  for (const extra of [
    { id: null },
    { method: "write" },
    { jsonrpc: "1.0" },
    { method: "vessel/check", params: { path: "ignored" } },
    { params: ["x"] },
    { params: { repo: "other" } },
  ]) {
    assert.ok((await handle({ ...req, ...extra }, run)).error);
  }
  assert.equal(calls, 0);
});

test("ordinary read runs only the list interface", async () => {
  const result = await read("vessel/list", "linux", async (_bin, args) => {
    assert.deepEqual(args, ["--vessel-projects"]);
    return JSON.stringify({ projects: rows });
  });
  assert.deepEqual(result, { status: "ok", projects: rows });
});

test("empty grants are not a device verification", async () => {
  const run = async (_bin, args) => {
    assert.deepEqual(args, ["--vessel-projects"]);
    return '{"projects":[]}';
  };
  assert.equal((await read("vessel/list", "linux", run)).status, "ok");
  assert.equal((await read("vessel/check", "linux", run)).status, "empty");
});

test("Windows version and count are disclosed only after a matching fresh observation", async () => {
  const commands = [];
  const invoke = async (bin, args) => {
    assert.ok(bin.endsWith("bridge-v4-desktop.exe"));
    commands.push(args);
    if (args[0] === "--vessel-projects") return JSON.stringify({ projects: rows });
    return JSON.stringify(observation(args[1], "win32", Math.floor(Date.now() / 1000)));
  };
  const result = await read("vessel/check", "win32", invoke);
  assert.deepEqual(result, { status: "verified", projects: rows, device: { version: "0.4.6", count: 2 } });
  assert.equal(commands[1][0], "--fleet-probe");
  assert.match(commands[1][1], /^[a-f0-9]{32}$/);
  await read("vessel/check", "win32", invoke);
  assert.notEqual(commands[1][1], commands[3][1]);
});

test("a changed grant clears both list and device data", async () => {
  const result = await read("vessel/check", "linux", async (_bin, args) => {
    if (args[0] === "--vessel-projects") return JSON.stringify({ projects: rows });
    const p = observation(args[1], "linux", Math.floor(Date.now() / 1000));
    p.retest.projects_sha256 = "b".repeat(64);
    return JSON.stringify(p);
  });
  assert.deepEqual(result, { status: "changed", projects: [] });
});

test("a malformed probe cannot claim success", () => {
  const decode = (obs) => checkProbe(JSON.stringify(obs), batch, "linux", 99, 101);
  for (const mutate of [
    (o) => (o.schema = 2),
    (o) => (o.platform = "win32"),
    (o) => (o.online = false),
    (o) => (o.process.running = false),
    (o) => (o.process.pid = 0),
    (o) => (o.process.version = "invalid"),
    (o) => (o.process.sha256 = "1"),
    (o) => (o.process.instance_id = "2".repeat(32)),
    (o) => (o.batch_id = "other"),
    (o) => (o.retest.batch_id = "other"),
    (o) => (o.retest.passed = false),
    (o) => (o.retest.project_count = 0),
    (o) => (o.retest.at = 98),
    (o) => (o.observed_at = 105),
    (o) => (o.process.started_at = 102),
    (o) => (o.retest.projects_sha256 = "malformed"),
    (o) => (o.retest = null),
  ]) {
    const obs = observation(batch);
    mutate(obs);
    assert.throws(() => decode(obs));
  }
});

test("macOS has only the device summary and never requests project names", async () => {
  const calls = [];
  const run = async (_bin, args) => {
    calls.push(args);
    return JSON.stringify(observation(args[1], "darwin", Math.floor(Date.now() / 1000)));
  };
  assert.deepEqual(await read("vessel/list", "darwin", run), { status: "unsupported", projects: [] });
  assert.deepEqual(await read("vessel/check", "darwin", run), {
    status: "summary",
    projects: [],
    device: { version: "0.4.6", count: 2 },
  });
  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], "--fleet-probe");
});

test("offline and missing executables do not leak errors or identifiers", async () => {
  for (const [error, status] of [
    [{ killed: true }, "timeout"],
    [{ code: "ENOENT" }, "missing"],
    [{ stderr: "redacted" }, "unavailable"],
  ]) {
    assert.deepEqual(
      await read("vessel/list", "linux", async () => {
        throw error;
      }),
      { status, projects: [] },
    );
  }
  assert.deepEqual(await read("vessel/list", "other", () => assert.fail()), {
    status: "unsupported",
    projects: [],
  });
});

for (const entry of ["direct", "createRequire"]) {
  test("JSON-RPC from " + entry + " handles multiple calls and malformed input", () => {
    const p = resolve(__dirname, "../bridge-vessel", manifest.node.entry);
    const args =
      entry === "direct"
        ? [p]
        : [
            "-e",
            "const p=process.argv[1];const stream=new(require('node:stream').PassThrough);process.stdin.pipe(stream);Object.defineProperty(process,'stdin',{value:stream});require('node:module').createRequire(p)(p);",
            p,
          ];
    const input =
      [
        "{",
        JSON.stringify({ jsonrpc: "2.0", id: 1, method: "unknown" }),
        JSON.stringify({ jsonrpc: "2.0", id: 2, method: "vessel/list", params: ["x"] }),
      ].join("\n") + "\n";
    const r = spawnSync(process.execPath, args, { input, encoding: "utf8", timeout: 5000 });
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stderr, "");
    const output = r.stdout
      .trim()
      .split("\n")
      .map((s) => JSON.parse(s));
    assert.deepEqual(
      output.map((v) => [v.id, v.error.code]),
      [
        [null, -32700],
        [1, -32601],
        [2, -32602],
      ],
    );
  });
}

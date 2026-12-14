"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { runInNewContext } = require("node:vm");
const { randomUUID } = require("node:crypto");
function fixture() {
  const files = (name) => readFileSync(join(__dirname, "../bridge-vessel", name), "utf8");
  const messages = [],
    jobs = new Map(),
    calls = [],
    nodes = new Map(),
    listeners = {};
  let count = 0;
  class Node {
    constructor() {
      this.hidden = false;
      this.textContent = this.value = "";
      this.handlers = {};
      this.children = [];
    }
    addEventListener(k, v) {
      this.handlers[k] = v;
    }
    append(...entries) {
      this.children.push(...entries);
    }
    replaceChildren(...entries) {
      this.children = entries;
    }
  }
  const node = (id) => {
    if (!nodes.has(id)) nodes.set(id, new Node());
    return nodes.get(id);
  };
  const channel = { postMessage: (data) => messages.push(data) };
  const document = {
    hidden: false,
    getElementById: node,
    createElement: () => new Node(),
    addEventListener: (k, f) => {
      listeners[k] = f;
    },
  };
  function schedule(fn, ms) {
    jobs.set(++count, { fn, ms });
    return count;
  }
  const base = {
    BroadcastChannel: class {
      constructor() {
        return channel;
      }
    },
  };
  runInNewContext(files("panel.js"), {
    ...base,
    document,
    window: document,
    location: { host: "fixture" },
    crypto: { randomUUID },
    fetch: async () => ({ ok: true }),
    setTimeout: schedule,
    clearTimeout: (id) => jobs.delete(id),
    setInterval: schedule,
    clearInterval: (id) => jobs.delete(id),
  });
  return { node, messages, channel, calls, jobs, document, listeners, files };
}
const data = {
  status: "verified",
  device: { version: "0.4.6", count: 1 },
  projects: [{ project_id: "demo", repo: "repo" }],
};
const reply = (f, req, result) =>
  f.channel.onmessage({ data: { kind: "list", request: req.request, result } });

test("only user actions fetch data; acknowledgement stops retries", async () => {
  const f = fixture();
  assert.equal(f.messages.length, 0);
  await f.node("verify").handlers.click();
  assert.equal(f.messages[0].kind, "check");
  f.channel.onmessage({ data: { ...f.messages[0], kind: "ack" } });
  assert.equal([...f.jobs.values()].filter((j) => j.ms === 700).length, 0);
  reply(f, f.messages[0], data);
  assert.equal(f.node("projects").children.length, 1);
  assert.equal(f.node("report").hidden, false);
  f.node("query").value = "other";
  f.node("query").handlers.input();
  assert.equal(f.node("projects").children.length, 0);
  assert.equal(f.messages.length, 1);
  await f.node("refresh").handlers.click();
  assert.equal(f.node("report").hidden, true);
  assert.equal(f.node("projects").children.length, 0);
  reply(f, f.messages[1], { status: "changed", projects: [] });
  assert.match(f.node("status").textContent, /不一致/);
});

test("late responses after hiding or timing out never restore old records", async () => {
  const f = fixture();
  await f.node("refresh").handlers.click();
  f.document.hidden = true;
  f.listeners.visibilitychange();
  reply(f, f.messages[0], data);
  assert.equal(f.node("projects").children.length, 0);
  f.document.hidden = false;
  await f.node("refresh").handlers.click();
  [...f.jobs.values()].find((j) => j.ms === 30000).fn();
  reply(f, f.messages[1], data);
  assert.equal(f.node("projects").children.length, 0);
  assert.equal(f.node("report").hidden, true);
  assert.match(f.node("status").textContent, /超时/);
});

test("previously visible rows expire and no new request starts", async () => {
  const f = fixture();
  await f.node("refresh").handlers.click();
  reply(f, f.messages[0], data);
  [...f.jobs.values()].find((j) => j.ms === 120000).fn();
  assert.equal(f.node("projects").children.length, 0);
  assert.equal(f.node("device").textContent, "");
  assert.equal(f.messages.length, 1);
});

test("offline immediately clears the project list and device summary", async () => {
  const f = fixture();
  await f.node("verify").handlers.click();
  reply(f, f.messages[0], data);
  f.listeners.offline();
  assert.equal(f.node("device").textContent, "");
  assert.equal(f.node("projects").children.length, 0);
  assert.equal(f.node("report").hidden, true);
  assert.match(f.node("status").textContent, /断开/);
});

test("the background rejects foreign operations and deduplicates request IDs", async () => {
  const f = fixture();
  const cindy = {
    node: {
      request: async (options) => {
        f.calls.push(options);
        return { ok: true, result: data };
      },
    },
  };
  runInNewContext(f.files("main.js"), {
    cindy,
    BroadcastChannel: class {
      constructor() {
        return f.channel;
      }
    },
  });
  const request = randomUUID();
  await f.channel.onmessage({ data: { kind: "inject", request } });
  assert.equal(f.calls.length, 0);
  await f.channel.onmessage({ data: { kind: "check", request } });
  await f.channel.onmessage({ data: { kind: "check", request } });
  assert.equal(f.calls.length, 1);
  assert.equal(f.calls[0].method, "vessel/check");
  assert.deepEqual(
    f.messages.map((m) => m.kind),
    ["ack", "list"],
  );
});

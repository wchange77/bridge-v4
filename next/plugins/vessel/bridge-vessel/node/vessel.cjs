"use strict";

const { execFile } = require("node:child_process");
const { createHash, randomBytes } = require("node:crypto");
const { promisify } = require("node:util");

const providers = {
  linux: "/usr/bin/bridge-v4-desktop",
  win32: "C:\\Program Files\\Bridge\\bridge-v4-desktop.exe",
  darwin: "/Applications/Bridge.app/Contents/MacOS/bridge-v4-desktop",
};
const empty = (status) => ({ status, projects: [] });
const hex = (value, length) =>
  typeof value === "string" && value.length === length && /^[a-f0-9]+$/.test(value);

function slug(value, limit) {
  return (
    typeof value === "string" &&
    value.length <= limit &&
    /^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(value) &&
    !value.includes("..") &&
    !/private|\.env|\.ssh|\.gemini|\.claude|\.codex|oauth|credential|cookie|api_key|access_token|refresh_token|secret_key|client_secret|passwd/i.test(
      value,
    )
  );
}

function normalize(raw) {
  const { projects } = JSON.parse(raw);
  if (!Array.isArray(projects) || projects.length > 5000) throw Error("Invalid list");
  const ids = new Set();
  return projects.map(({ project_id, repo }) => {
    const parts = typeof repo === "string" ? repo.split("/") : [];
    if (
      !slug(project_id, 80) ||
      ids.has(project_id) ||
      !parts.length ||
      parts.length > 2 ||
      !parts.every((p) => slug(p, parts.length === 1 ? 100 : 80))
    )
      throw Error("Invalid project");
    ids.add(project_id);
    return { project_id, repo };
  });
}

function fingerprint(projects) {
  const pairs = projects.map((p) => [p.project_id, p.repo]);
  pairs.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return createHash("sha256").update(JSON.stringify(pairs)).digest("hex");
}

function checkProbe(raw, batch, platform, start, end) {
  const p = JSON.parse(raw);
  const run = p.process,
    test = p.retest;
  if (
    p.schema !== 1 ||
    p.platform !== platform ||
    p.online !== true ||
    !hex(batch, 32) ||
    p.batch_id !== batch ||
    test?.batch_id !== batch ||
    run?.running !== true ||
    !hex(run.instance_id, 32) ||
    test.instance_id !== run.instance_id ||
    !Number.isSafeInteger(run.pid) ||
    run.pid <= 0 ||
    !hex(run.sha256, 64) ||
    typeof run.version !== "string" ||
    !/^\d{1,5}\.\d{1,5}\.\d{1,5}$/.test(run.version) ||
    ![run.started_at, test.at, p.observed_at].every(Number.isSafeInteger) ||
    !(
      run.started_at > 0 &&
      run.started_at <= test.at &&
      start <= test.at &&
      test.at <= p.observed_at &&
      p.observed_at <= end
    ) ||
    test.passed !== true ||
    !Number.isSafeInteger(test.project_count) ||
    test.project_count < 1 ||
    test.project_count > 5000 ||
    !hex(test.projects_sha256, 64)
  )
    throw Error("Inconsistent observation");
  return { version: run.version, count: test.project_count, digest: test.projects_sha256 };
}

async function invoke(bin, args) {
  const env = {};
  for (const key of ["HOME", "XDG_DATA_HOME", "LOCALAPPDATA", "SystemRoot", "USERPROFILE", "LANG"])
    if (process.env[key]) env[key] = process.env[key];
  const result = await promisify(execFile)(bin, args, {
    env,
    windowsHide: true,
    timeout: 12000,
    maxBuffer: 1048576,
    encoding: "utf8",
    shell: false,
  });
  return result.stdout;
}

async function read(kind, platform = process.platform, run = invoke) {
  const bin = providers[platform];
  if (!bin || (platform === "darwin" && kind === "vessel/list")) return empty("unsupported");
  try {
    const projects = platform === "darwin" ? [] : normalize(await run(bin, ["--vessel-projects"]));
    if (kind === "vessel/list") return { status: "ok", projects };
    if (!projects.length && platform !== "darwin") return empty("empty");
    const batch = randomBytes(16).toString("hex");
    const start = Math.floor(Date.now() / 1000);
    const raw = await run(bin, ["--fleet-probe", batch]);
    const { version, count, digest } = checkProbe(raw, batch, platform, start, Math.floor(Date.now() / 1000));
    if (platform === "darwin") return { status: "summary", projects: [], device: { version, count } };
    if (projects.length !== count || fingerprint(projects) !== digest) return empty("changed");
    return { status: "verified", projects, device: { version, count } };
  } catch (e) {
    if (e?.code === "ENOENT") return empty("missing");
    if (e?.killed) return empty("timeout");
    return empty("unavailable");
  }
}

async function handle(r, call = read) {
  const id = (typeof r?.id === "string" && r.id.length <= 120) || Number.isSafeInteger(r?.id) ? r.id : null;
  const error = (code, message) => ({ jsonrpc: "2.0", id, error: { code, message } });
  if (r?.jsonrpc !== "2.0" || id === null) return error(-32600, "Invalid Request");
  if (r.method !== "vessel/list" && r.method !== "vessel/check") return error(-32601, "Method not found");
  if (
    r.params != null &&
    (typeof r.params !== "object" || Array.isArray(r.params) || Object.keys(r.params).length)
  )
    return error(-32602, "No arguments allowed");
  return { jsonrpc: "2.0", id, result: await call(r.method) };
}
module.exports = { handle, read, checkProbe, normalize, fingerprint };

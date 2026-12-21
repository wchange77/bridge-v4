const fs = require("node:fs");
const path = require("node:path");
const { createRequire } = require("node:module");
const { localAssets } = require("./local-assets.cjs");
const base = fs.realpathSync(path.resolve(__dirname, "../.work/cindy-100"));
const crypto = require("node:crypto");
const next = path.resolve(__dirname, "..");
const sum = (file) =>
  crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const outputs = fs
  .readFileSync(path.join(next, "out/SHA256SUMS"), "utf8")
  .trim()
  .split(/\r?\n/);
if (outputs.length !== 7 + Number(outputs.some(row=>row.endsWith("  crush-net-kit-1.2.1.crush"))))
  throw Error("Run next/pack.py before compiling");
const packages = {};
for (const line of outputs) {
  const [sha, file] = line.split(/\s+/);
  if (
    !/^crush-(?:agy|claude|codex|deepseek|gemini|history|vessel|net-kit)-\d+\.\d+\.\d+\.crush$/.test(file) ||
    Object.hasOwn(packages,file) ||
    sha !== sum(path.join(next, "out", file))
  )
    throw Error("Unexpected built-in module");
  packages[file] = sha;
}
for (const id of ["agy","claude","codex","deepseek","gemini","history","vessel"]) {
  if (!Object.keys(packages).some(name=>name.startsWith("crush-"+id+"-")))
    throw Error("Missing package "+id);
}
const piPackage = fs.readFileSync(path.join(next, "out/optional/crush-pi-1.0.0.crush"));
const piDigest = crypto.createHash("sha256").update(piPackage).digest("hex");
if (piPackage.length > 128 * 1024 || fs.readFileSync(path.join(next, "out/optional/SHA256SUMS"), "utf8").trim() !== piDigest+"  crush-pi-1.0.0.crush")
  throw Error("Optional Pi package integrity mismatch");
Object.assign(process.env, {
  BRIDGE_OPTIONAL_PI: JSON.stringify({ digest: piDigest, payload: piPackage.toString('base64') }),
  VITE_BRIDGE_PERSONAL: "1",
  VITE_CINDY_AUTH_REGION: "global",
  CINDY_AUTH_REGION: "global",
  BRIDGE_BUILTINS: JSON.stringify(packages),
  BRIDGE_CONNECTOR_SHA: crypto.createHash("sha256").update(require("./desktop-connector.cjs")()).digest("hex"),
});
const desktop = path.join(base, "apps/desktop");
process.chdir(desktop);
const local = createRequire(path.join(desktop, "package.json"));
const vite = local("vite");
const Generator = local(
  path.join(
    base,
    "node_modules/@electron-forge/plugin-vite/dist/ViteConfig.js",
  ),
).default;
const text = fs.readFileSync("forge.config.ts", "utf8");
const spec = text.split("new VitePlugin({")[1].split("}), serialCiVite)")[0];
const build = Array.from(
  spec.matchAll(
    /entry:\s*'([^']+)',\s*config:\s*'([^']+)',\s*target:\s*'([^']+)'/g,
  ),
  (m) => ({ entry: m[1], config: m[2], target: m[3] }),
);
const renderer = Array.from(
  spec.matchAll(/name:\s*'([^']+)',\s*config:\s*'([^']+)'/g),
  (m) => ({ name: m[1], config: m[2] }),
);
if (
  !build.length ||
  build.length !== spec.split("entry:").length - 1 ||
  renderer.length !== 2
)
  throw Error("unsupported forge target declaration");
const gen = new Generator({ build, renderer }, desktop, true);
console.log(
  "targets",
  build.length,
  renderer.map((v) => v.name),
);
const filter = process.argv.slice(2);
(async () => {
  for (const [i, entry] of [...build, ...renderer].entries()) {
    const label = entry.entry || entry.name;
    if (filter.length && !filter.some((s) => label.includes(s))) continue;
    if (process.env.RESUME_BUILD && i < Number(process.env.RESUME_BUILD))
      continue;
    console.log("build", i, label);
    const cfg = await gen.resolveConfig(entry, entry.target || "renderer");
    await vite.build({
      ...cfg,
      plugins: [localAssets(base), ...(cfg.plugins || [])],
      configFile: false,
      logLevel: "error",
      build: {
        ...cfg.build,
        watch: null,
        emptyOutDir: entry.target ? false : cfg.build?.emptyOutDir,
      },
    });
  }
  console.log("CINDY_VITE_OK");
})().catch((err) => {
  console.error(err.message, err.id || "", err.stack?.slice(0, 1400));
  process.exitCode = 1;
});

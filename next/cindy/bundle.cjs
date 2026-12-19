// Assemble a local derivative from Electron, our compiled source and platform dependencies.
const fs = require("node:fs"),
  p = require("node:path");
const { createRequire } = require("node:module");
process.chdir(p.resolve(__dirname, "../.work"));
const source = fs.realpathSync("cindy-100");
const use = createRequire(p.join(source, "package.json"));
const asar = use("@electron/asar"),
  sharp = use("sharp");
const plat = process.argv[2];
if (!["win", "mac", "linux"].includes(plat)) throw Error("platform");
const out = p.resolve(
  "build-100/" +
    plat +
    "-shell" +
    (plat === "mac" ? "/舰桥.app/Contents" : "") +
    (plat === "mac" ? "/Resources" : "/resources"),
);
const platform = p.resolve("build-100/" + plat + "-deps");
const { resourcesFor, verifyPlatform } = require("./platform-runtime.cjs");
const macHelpers = require("./mac-helpers.cjs");
const native = p.join(source, "apps/desktop/native");
const compiled = p.resolve(source, "apps/desktop/.vite");
if (
  !fs.existsSync(p.join(out, "default_app.asar")) &&
  !fs.existsSync(p.join(out, "bridge-plugins"))
)
  throw Error("Prepare an Electron shell in a dedicated build directory first");
const copy = (a, b) =>
  fs.cpSync(a, b, { recursive: true, verbatimSymlinks: true });
const del = (x) => fs.rmSync(x, { recursive: true, force: true });
const icon = fs.readFileSync(p.join(source, "apps/desktop/src/renderer/assets/bot-presets/crush.png"));
async function prepare(stage) {
  await verifyPlatform(plat, platform, use, { upstream: true });
  const dep = p.join(stage, "app");
  fs.mkdirSync(dep);
  let macInput;
  if (plat === "mac") {
    if (process.platform === "darwin") {
      macInput = p.join(stage, "mac-helpers");
      macHelpers.build(native, macInput);
    } else {
      macInput = p.resolve("build-100/mac-helpers");
      macHelpers.verify(native, macInput);
    }
  }
  const platformKey = {linux: "linux-x64", win: "win32-x64", mac: "darwin-arm64"}[plat];
  const manifest = JSON.parse(fs.readFileSync(p.join(source, "tools/pi/latest.json"), "utf8"));
  const asset = manifest.runtimeAssets[platformKey];
  const name = p.basename(new URL(asset.url).pathname);
  const runtime = p.join(out, "bridge-runtime");
  const copyVerified = (file, digest, size) => {
    const input = p.resolve("build-100/pi-archives", file);
    const content = fs.readFileSync(input);
    if ((size && content.length !== size) || require("node:crypto").createHash("sha256").update(content).digest("hex") !== digest)
      throw Error("Pi input verification failed for " + file);
    fs.mkdirSync(runtime, {recursive: true});
    fs.writeFileSync(p.join(runtime, file), content);
  };
  copyVerified(name, asset.sha256, asset.size);
  copyVerified("Pi-LICENSE", "4780a6e9d4b2213784027092b8f305d49059728495fab1ddb93f3c6fb8b283c7");
  const archive = p.join(platform, "app.asar");
  const original = JSON.parse(asar.extractFile(archive, "package.json"));
  if (original.version !== "0.1.184") throw Error("unexpected runtime");
  asar.extractAll(archive, dep);
  require("./release-files.cjs").separateTests(stage);
  if (plat === "win") require("./windows-excel.cjs").compact(dep, p.join(stage, "duplicates"));
  // The pinned upstream packages include build-only npm launchers. On Unix
  // they retain paths from the packaging machine and are dangling links.
  // Keep all runtime modules, including sharp's semver library.
  for (const name of ["better-sqlite3", "sharp"]) {
    const base = p.join(dep, "node_modules", name, "node_modules");
    if (fs.realpathSync(base) !== p.join(fs.realpathSync(dep), p.relative(dep, base)))
      throw Error("Unexpected dependency directory");
    del(p.join(base, ".bin"));
  }
  // All paths here are named generated resources of this disposable shell.
  // A merge-copy can retain native helpers for the wrong target on rebuild.
  if (fs.realpathSync(out) !== out) throw Error("Unexpected shell resource directory");
  for (const name of resourcesFor(plat)) {
    const target = p.join(out, name);
    del(target);
    copy(p.join(platform, name), target);
  }
  for (const n of ["LICENSE", "NOTICE"])
    copy(p.join(source, n), p.join(out, "Cindy-" + n));
  // The upstream schema requires all keys. Use non-routable service names for disabled transports.
  const endpoints = JSON.parse(fs.readFileSync(p.join(source, "config/endpoint.json"), "utf8"));
  for (const [key, val] of Object.entries(endpoints)) {
    if (typeof val !== "string" || !/^(https?|wss?):\/\//.test(val)) continue;
    const url = new URL(val);
    url.hostname = key.toLowerCase() + ".bridge.invalid";
    endpoints[key] = url.href.replace(/\/$/, "");
  }
  // Ship the immutable local manifest in the same application archive as the
  // code that reads it. It cannot retain a stale installation's file permissions.
  fs.writeFileSync(p.join(dep, "bridge-endpoint.json"), JSON.stringify(endpoints));
  del(p.join(out, "bridge-endpoint.json"));
  copy(
    "../plugins/vessel/bridge-vessel/node/vessel.cjs",
    p.join(out, "bridge-connector.cjs"),
  );
  const logo = await sharp(Buffer.from(icon)).resize(512, 512).png().toBuffer();
  fs.writeFileSync(p.join(out, "icon.png"), logo);
  fs.writeFileSync(p.join(out, "icon-dock.png"), logo);
  copy(
    p.join(source, "apps/desktop/resources/crush-tray.png"),
    p.join(out, "crush-tray.png"),
  );
  copy(
    p.join(source, "apps/desktop/src/renderer/assets/bot-presets/crush.png"),
    p.join(out, "companion-preset-avatars/cindy.png"),
  );
  fs.mkdirSync(p.join(out, "app-icons"), { recursive: true });
  for (const appIcon of ["mark-light.png", "mark-dark.png", "wordmark-light.png", "wordmark-dark.png", "cat.png"]) {
    copy(
      p.join(source, "apps/desktop/resources/app-icons", appIcon),
      p.join(out, "app-icons", appIcon),
    );
  }
  const menubarOut = p.join(out, "tools/menubar");
  if (fs.existsSync(menubarOut)) {
    for (const mode of ["light", "dark"]) {
      copy(
        p.join(source, `apps/desktop/native/menubar/wordmark-${mode}.png`),
        p.join(menubarOut, `wordmark-${mode}.png`),
      );
    }
    if (plat !== "mac") {
      const plistPath = p.join(menubarOut, "xdt-macos-menubar-helper.Info.plist");
      const plist = fs.readFileSync(p.join(native, "menubar/Info.plist"), "utf8")
        .replace("$(PRODUCT_BUNDLE_IDENTIFIER)", "work.bridge.vessel.menubar");
      fs.writeFileSync(plistPath, plist, "utf8");
    }
  }
  const islandOut = p.join(out, "tools/agent-island");
  if (fs.existsSync(islandOut)) {
    const mascotsDir = p.join(islandOut, "mascots");
    if (fs.existsSync(mascotsDir)) {
      copy(
        p.join(source, "apps/desktop/native/agent-island/mascots/cindy.png"),
        p.join(mascotsDir, "cindy.png"),
      );
    }
  }
  if (plat === "mac") macHelpers.assemble(native, macInput, p.join(out, "tools"));
  const icons = [16, 32, 48, 64, 128, 256];
  const pngs = await Promise.all(
    icons.map((size) =>
      sharp(Buffer.from(icon)).resize(size, size).png().toBuffer(),
    ),
  );
  const hdr = Buffer.alloc(6 + 16 * icons.length);
  hdr.writeUInt16LE(1, 2);
  hdr.writeUInt16LE(icons.length, 4);
  let pos = hdr.length;
  for (const [i, img] of pngs.entries()) {
    const start = 6 + i * 16;
    hdr[start] = hdr[start + 1] = icons[i] % 256;
    hdr.writeUInt16LE(1, start + 4);
    hdr.writeUInt16LE(32, start + 6);
    hdr.writeUInt32LE(img.length, start + 8);
    hdr.writeUInt32LE(pos, start + 12);
    pos += img.length;
  }
  fs.writeFileSync(p.join(out, "icon.ico"), Buffer.concat([hdr, ...pngs]));
  const plug = p.join(out, "bridge-plugins");
  del(plug);
  fs.mkdirSync(plug, { recursive: true });
  for (const line of fs
    .readFileSync("../out/SHA256SUMS", "utf8")
    .trim()
    .split("\n")) {
    const [h, name] = line.split(/\s+/);
    if (!/^crush-(?:[a-z]+|net-kit)-\d+\.\d+\.\d+\.crush$/.test(name)) throw Error("bad file");
    const buf = fs.readFileSync("../out/" + name);
    if (require("crypto").createHash("sha256").update(buf).digest("hex") !== h)
      throw Error("bad package");
    fs.writeFileSync(p.join(plug, name), buf);
  }
  const vite = p.join(dep, ".vite");
  del(vite);
  const build = p.join(vite, "build");
  fs.mkdirSync(build, { recursive: true });
  const files = fs.readdirSync(p.join(compiled, "build"));
  const toCopy = new Set(files.filter((n) => !/-[\w-]{8}\.js$/.test(n)));
  for (const n of toCopy) {
    const f = p.join(compiled, "build", n);
    copy(f, p.join(build, n));
    if (n.endsWith(".js"))
      for (const hit of fs
        .readFileSync(f, "utf8")
        .matchAll(/['"]\.\/([\w.-]+\.js)['"]/g))
        if (files.includes(hit[1])) toCopy.add(hit[1]);
  }
  if (![...toCopy].some((n) => n.startsWith("bootstrap-electron-")))
    throw Error("missing desktop entry");
  copy(p.join(compiled, "renderer"), p.join(vite, "renderer"));
  const stamp=require("node:crypto").createHash("sha256");
  for(const f of [p.join(build,"index.js"),p.join(vite,"renderer","main_window","index.html"),"../out/SHA256SUMS"])
    stamp.update(fs.readFileSync(f));
  const metadata = {
    crushBuild:{id:stamp.digest("hex").slice(0,12),created:fs.statSync(p.join(compiled,"build","index.js")).mtime.toISOString()},
    name: "bridge-vessel",
    productName: "crush",
    description: "crush · 舰桥和舰艇",
    version: require("./version.json").desktop,
    main: plat === "mac" ? ".vite/build/index.js" : "local-dictionaries.cjs",
    private: true,
  };
  if (plat !== "mac") copy(p.join(__dirname, "local-dictionaries.cjs"), p.join(dep, metadata.main));
  fs.writeFileSync(p.join(dep, "package.json"), JSON.stringify(metadata));
  del(p.join(out, "default_app.asar"));
  del(p.join(out, "app.asar.unpacked"));
  del(p.join(out, "app.asar"));
  // The macOS PTY helper is an executable. A zip/asar round trip can drop its mode.
  if (plat === "mac") {
    const helper = p.join(dep, "node_modules/node-pty/prebuilds", platformKey, "spawn-helper");
    if (!fs.lstatSync(helper).isFile() || fs.realpathSync(helper) !== p.join(fs.realpathSync(dep), p.relative(dep, helper)))
      throw Error("missing or unexpected node-pty spawn-helper");
    fs.chmodSync(helper, 0o755);
  }
  await asar.createPackageWithOptions(dep, p.join(out, "app.asar"), {
    unpackDir: "{node_modules,native}",
    dot: true,
  });
  const content = asar.listPackage(p.join(out, "app.asar"));
  if (plat === "mac") {
    const extracted = p.join(out, "app.asar.unpacked/node_modules/node-pty/prebuilds", platformKey, "spawn-helper");
    if (!fs.lstatSync(extracted).isFile() || fs.realpathSync(extracted) !== p.join(fs.realpathSync(out), p.relative(out,extracted)))
      throw Error("node-pty helper not extracted");
    fs.chmodSync(extracted, 0o755);
  }
  for (const name of [
    "/bridge-endpoint.json",
    "/.vite/build/index.js",
    "/.vite/renderer/main_window/index.html",
    "/node_modules/better-sqlite3/build/Release/better_sqlite3.node",
  ])
    if (!content.includes(name)) throw Error("missing " + name);
  console.log("built", plat, toCopy.size, content.length, "entries");
}
const staging = fs.mkdtempSync(p.resolve("build-100/" + plat + "-stage-"));
prepare(staging).finally(() => del(staging)).catch((e) => {
  console.error(e.message, e.stack?.slice(0, 300));
  process.exitCode = 1;
});

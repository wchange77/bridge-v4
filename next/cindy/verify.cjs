// Verify an assembled shell without starting it or opening a user profile.
const assert = require("node:assert/strict");
const {createHash} = require("node:crypto");
const fs = require("node:fs");
const {createRequire} = require("node:module");
const path = require("node:path");
const next = path.resolve(__dirname, "..");
const source = path.resolve(next, ".work/cindy-100");
const load = createRequire(path.join(source, "package.json"));
const asar = load("@electron/asar");
const { verifyPlatform, verifyShellLinks, verifyShellBinaries } = require("./platform-runtime.cjs");
const digest = data => createHash("sha256").update(data).digest("hex");
const read = f => fs.readFileSync(f);
const options = {linux:"linux-x64", mac:"darwin-arm64", win:"win32-x64"};
const platform = process.argv[2];
assert(Object.hasOwn(options, platform), "Expected linux, mac or win");
const resources = path.resolve(next,".work/build-100",platform+"-shell",platform==="mac"?"舰桥.app/Contents/Resources":"resources");
const packagePath=path.join(resources,"app.asar");
const shell=path.resolve(next,".work/build-100",platform+"-shell");
verifyShellLinks(shell);
const binaries=verifyShellBinaries(platform,shell);
const members=asar.listPackage(packagePath);
require("./release-files.cjs").verifyReleaseFiles(members, resources, platform);
assert(!members.some(name=>name.startsWith("/node_modules/") && name.includes("/.bin/")),
  "Build-only launcher found in runtime archive");
const file = name => asar.extractFile(packagePath,name);
const app = JSON.parse(file("package.json"));
if (platform === "win") {
  require("./windows-excel.cjs").verify(path.join(resources, "app.asar.unpacked"));
}
assert.equal(app.productName,"crush");
assert.equal(app.version,require("./version.json").desktop);
assert.match(app.crushBuild.id,/^[a-f0-9]{12}$/);
assert(Number.isFinite(Date.parse(app.crushBuild.created)));
if (platform === "mac") {
  const contents = path.join(fs.realpathSync(path.join(next, ".work/build-100")), "mac-shell", "舰桥.app", "Contents");
  const python = process.platform === "win32" ? "python" : "python3";
  require("node:child_process").execFileSync(python, ["-I", "-B", path.join(__dirname, "mac_helper_plists.py"), contents],
    { stdio: "pipe", timeout: 20000 });
  require("./mac-helpers.cjs").verify(path.join(source, "apps/desktop/native"), path.join(resources, "tools"));
  assert.equal(app.main, ".vite/build/index.js");
  const rel = "node_modules/node-pty/prebuilds/" + options.mac + "/spawn-helper";
  const helper = path.join(resources, "app.asar.unpacked", rel);
  assert(fs.lstatSync(helper).isFile(), "Missing native terminal helper");
  assert.equal(fs.realpathSync(helper), path.join(fs.realpathSync(resources), "app.asar.unpacked", rel));
  assert.equal(fs.statSync(helper).mode & 0o777, 0o755, "Terminal helper must be executable");
  assert.equal(asar.statFile(packagePath, rel).unpacked, true);
}
else {
  assert.equal(app.main, "local-dictionaries.cjs");
  assert.equal(digest(file(app.main)),digest(read(path.join(__dirname,app.main))));
}
const local = JSON.parse(file("bridge-endpoint.json"));
const origins = Object.values(local).filter(x=>typeof x==="string" && /^(?:https?|wss?):/.test(x));
assert(origins.length>0);
assert(origins.every(x=>new URL(x).hostname.endsWith(".bridge.invalid")));
assert(!fs.existsSync(path.join(resources,"bridge-endpoint.json")));
assert.equal(digest(read(path.join(resources,"bridge-connector.cjs"))),
  digest(read(path.join(next,"plugins/vessel/bridge-vessel/node/vessel.cjs"))));
const issued=read(path.join(next,"out/SHA256SUMS")).toString().trim().split(/\r?\n/);
assert.equal(issued.length,7+Number(issued.some(row=>row.endsWith("  crush-net-kit-1.2.1.crush"))));
const dir=path.join(resources,"bridge-plugins");
const expected=[];
for (const row of issued) {
  const [sha,name]=row.split(/\s+/);
  assert.match(name,/^crush-(?:[a-z]+|net-kit)-\d+\.\d+\.\d+\.crush$/);
  assert.equal(digest(read(path.join(dir,name))),sha);
  expected.push(name);
}
assert.deepEqual(fs.readdirSync(dir).sort(),expected.sort());
const mainBuild=asar.listPackage(packagePath).find(x=>/\/\.vite\/build\/bootstrap-electron-[\w-]+\.js$/.test(x));
assert(mainBuild,"Missing main bundle");
const host=file(mainBuild.slice(1)).toString("utf8");
const optional=read(path.join(next,"out/optional/crush-pi-1.0.0.crush"));
assert(!expected.some(name=>name.startsWith("crush-pi-")),"Pi must not be activated at first launch");
assert(host.includes(digest(optional))&&host.includes(optional.toString("base64")),"Optional Pi package differs from the build");
for(const rel of ['splash/illustration.webp','splash/wordmark.png']) {
  const old=read(path.join(source,'apps/desktop/src/renderer/assets',rel)).toString('base64');
  assert(!host.includes(old),'Old privacy screen artwork: '+rel);
}
assert(!host.includes('<title>Cindy</title>')&&!host.includes('alt="Cindy"'),'Legacy window brand');
assert(!host.includes('Download Cindy')&&!host.includes('Opening Cindy')&&
  !host.includes("location.href = el('open').href"),"Unexpected invitation fallback");
assert(host.includes('默认伙伴叫 crush')&&host.includes('网络巡线'),'Missing local help');
assert(host.includes('Open crush') && host.includes('data:image/png;base64,'+
  read(path.join(next,'assets/crush.png')).toString('base64').slice(0,96)),"Local invitation artwork missing");
assert(host.includes("invalid local selection"),"Recent import route removed by optimizer");
for(const row of issued) assert(host.includes(row.split(/\s+/)[0]),"Compile again with the selected plugin packages");
const manifest=JSON.parse(read(path.join(source,"tools/pi/latest.json")));
const release=manifest.runtimeAssets[options[platform]];
const runtime=path.join(resources,"bridge-runtime");
const archive=read(path.join(runtime,path.basename(new URL(release.url).pathname)));
assert.equal(archive.length,release.size);
assert.equal(digest(archive),release.sha256);
assert.equal(digest(read(path.join(runtime,"Pi-LICENSE"))),"4780a6e9d4b2213784027092b8f305d49059728495fab1ddb93f3c6fb8b283c7");
const images=asar.listPackage(packagePath).filter(x=>x.includes("/renderer/main_window/assets/") && /\.(png|webp|jpg)$/.test(x));
assert(!images.some(v=>/\/(?:cindy[-\w]*|agent-island-cindy|dune-sphere|planet-dawn|night-launch|silent-orbits|dune-dawn|indigo-folds|rose-quartz|ocean-clouds)-/i.test(v)));
const wallpapers=path.join(next,"assets/wallpapers");
const scenes=fs.readdirSync(wallpapers).filter(f=>f.endsWith(".png"));
assert.equal(scenes.length,16);
const imageDigests=new Map(images.map(f=>[f,digest(file(f.replace(/^\//,"")))]));
// Loading and sharing used different, generically named PNGs in the upstream
// build. Check their bytes as well as asset names in the finished renderer.
const emittedImages=new Set(imageDigests.values());
for (const stem of ['logo-light','logo-dark','cindy-logo-light','cindy-logo-dark','head-image-light','head-image-dark',
  'login/wordmark','login/wordmark@2x','login/wordmark-dark','login/wordmark-dark@2x','login/hero','login/hero@2x',
  'login/slogan','login/slogan@2x','login/slogan-dark','login/slogan-dark@2x','bot-presets/cindy','../components/xmas/assets/cindy-xmas','../components/xmas/assets/wordmark-night']) {
  const original=path.join(source,'apps/desktop/src/renderer/assets',stem+'.png');
  if (fs.existsSync(original)) assert(!emittedImages.has(digest(read(original))),'Legacy renderer graphic: '+stem);
}
function verifyImage(folder,name) {
  const expected=digest(read(path.join(folder,name)));
  const stem=path.basename(name,".png")+"-";
  const matches=images.filter(f=>path.basename(f).startsWith(stem));
  if (matches.length===1) {
    assert.equal(imageDigests.get(matches[0]),expected,name);
    return;
  }
  // Vite deduplicates byte-identical PNG imports (e.g. crush.png & icon.png) into one emitted asset.
  assert([...imageDigests.values()].includes(expected),name);
}
for (const name of scenes) verifyImage(wallpapers,name);
verifyImage(path.join(next,"assets"),"crush.png");
for (const appIcon of ["mark-light.png","mark-dark.png","wordmark-light.png","wordmark-dark.png","cat.png"]) {
  verifyImage(path.join(next,"assets/app-icons"),appIcon);
}
for (const mode of ["light","dark"]) {
  verifyImage(path.join(next,"assets/menubar"),`wordmark-${mode}.png`);
}
assert.equal(digest(read(path.join(resources,"icon.png"))),
  digest(read(path.join(resources,"icon-dock.png"))));
assert.equal(digest(read(path.join(resources,"crush-tray.png"))),
  digest(read(path.join(next,"assets/crush-tray.png"))));
assert.equal(digest(read(path.join(resources,"companion-preset-avatars/cindy.png"))),
  digest(read(path.join(next,"assets/crush.png"))));
for (const appIcon of ["mark-light.png","mark-dark.png","wordmark-light.png","wordmark-dark.png","cat.png"]) {
  assert.equal(digest(read(path.join(resources,"app-icons",appIcon))),
    digest(read(path.join(next,"assets/app-icons",appIcon))), appIcon);
}
const menubarDir = path.join(resources,"tools/menubar");
if (fs.existsSync(menubarDir)) {
  for (const mode of ["light","dark"]) {
    assert.equal(digest(read(path.join(menubarDir,`wordmark-${mode}.png`))),
      digest(read(path.join(next,`assets/menubar/wordmark-${mode}.png`))), `menubar wordmark-${mode}`);
  }
  const plist = read(path.join(menubarDir,"xdt-macos-menubar-helper.Info.plist")).toString("utf8");
  assert(plist.includes("crush Menu Bar") && !/cindy/i.test(plist), "menubar plist must be branded crush");
}
const islandMascot = path.join(resources,"tools/agent-island/mascots/cindy.png");
if (fs.existsSync(islandMascot)) {
  assert.equal(digest(read(islandMascot)), digest(read(path.join(next,"assets/crush.png"))));
}
verifyPlatform(platform, resources, load).then(() => {
  console.log(platform,app.version,"verified",binaries,"binaries,",expected.length,"plugins,",scenes.length,"wallpapers, Pi",manifest.version,
    "network, relay, file service and remote daemon", digest(read(packagePath)).slice(0,12));
}).catch(error => { console.error(error.message); process.exitCode = 1; });

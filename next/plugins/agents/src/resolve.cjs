'use strict';
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const {spawnSync} = require('node:child_process');

function dirs(name) {
  const home = os.homedir();
  const entries = (process.env.PATH || '').split(path.delimiter);
  if (process.platform === 'win32') {
    const { APPDATA, LOCALAPPDATA, ProgramFiles } = process.env;
    if (APPDATA) entries.push(path.join(APPDATA, 'npm'));
    if (ProgramFiles) entries.push(path.join(ProgramFiles, 'nodejs'));
    if (name==='agy') entries.push(path.join(home,'.gemini','bin'));
    const app = { 'claude-cage':'Cage', reclaude:'ReClaude', ffsb:'FFSB' }[name];
    if (LOCALAPPDATA && app) {
      const installed = path.join(LOCALAPPDATA, 'Programs', app);
      entries.push(installed, path.join(installed, 'resources'));
    }
  } else {
    // Desktop and SSH sessions may put system aliases (and a different Node)
    // ahead of the user's CLI launchers. Match the terminal shortcuts.
    entries.unshift(path.join(home, '.local/bin'),path.join(home, '.npm-global/bin'));
    if (name==='agy') entries.push(path.join(home,'.gemini','bin'));
    entries.push('/usr/local/bin','/usr/bin','/opt/homebrew/bin');
    // A graphical login need not have sourced nvm's shell hook.
    const versions = path.join(home,'.nvm','versions','node');
    try {
      const choices = fs.readdirSync(versions,{withFileTypes:true})
        .filter(x=>x.isDirectory() && /^v\d+\.\d+\.\d+$/.test(x.name))
        .map(x=>x.name).sort((a,b)=>b.localeCompare(a,'en',{numeric:true}));
      for (const v of choices.slice(0,8)) entries.push(path.join(versions,v,'bin'));
    } catch {}
    if (process.platform === 'darwin' && name === 'claude-cage')
      entries.push('/Applications/Cage.app/Contents/Resources');
  }
  return [...new Set(entries.filter(p =>
    path.isAbsolute(p) && path.resolve(p) !== process.cwd() &&
    !(process.platform === 'win32' && p.startsWith('\\\\'))))];
}

function executable(file) {
  try {
    const real = fs.realpathSync(file);
    if (!fs.statSync(real).isFile() || path.dirname(real) === process.cwd()) return false;
    fs.accessSync(file, fs.constants.X_OK);
    return true;
  } catch { return false; }
}

function npmEntry(dir, packageName, key) {
  try {
    if (!fs.existsSync(path.join(dir,key+'.cmd'))) return null;
    const root = fs.realpathSync(path.join(dir,'node_modules',packageName));
    const pkg = JSON.parse(fs.readFileSync(path.join(root,'package.json'),'utf8'));
    const bin = typeof pkg.bin === 'string' ? pkg.bin : pkg.bin?.[key];
    if (pkg.name !== packageName || !bin || !/\.[cm]?js$/.test(bin)) return null;
    const target = fs.realpathSync(path.resolve(root,bin));
    if (!target.startsWith(root + path.sep) || !fs.statSync(target).isFile()) return null;
    const node = dirs('node').map(p=>path.join(p,'node.exe')).find(executable);
    return node ? { program:node, args:[target] } : null;
  } catch { return null; }
}

// macOS app launchers may exist without any shim in the user's PATH. Verify
// the bundle and the embedded file, never run the graphical binary as a CLI.
const macBundles=Object.freeze({
  gemini:['Gemini.app','com.google.GeminiMacOS','EQHXZ8M8AV','MacOS/Gemini'],
  agy:['Gemini.app','com.google.GeminiMacOS','EQHXZ8M8AV','Helpers/agy'],
  dsh:['DeepSeek Harness.app','com.deepseek.dsh','NAN929V4UM','Resources/runtime/cli/bin/dsh'],
});
function macEntry(name) {
  if (process.platform!=='darwin' || !Object.hasOwn(macBundles,name)) return null;
  const [app,id,team,rel]=macBundles[name];
  for (const root of ['/Applications',path.join(os.homedir(),'Applications')]) {
    const bundle=path.join(root,app),file=path.join(bundle,'Contents',rel);
    if (!executable(file)) continue;
    try {
      if (fs.realpathSync(file)!==file || fs.realpathSync(bundle)!==bundle) continue;
      const rule='anchor apple generic and identifier "'+id+'" and certificate leaf[subject.OU] = "'+team+'"';
      const r=spawnSync('/usr/bin/codesign',['--verify','--strict','-R='+rule,bundle],
        {env:{PATH:'/usr/bin:/bin'},timeout:7500,stdio:'ignore',shell:false});
      if (r.status===0 && fs.realpathSync(file)===file) return file;
    } catch {}
  }
  return null;
}

function locate(name) {
  const win = process.platform === 'win32';
  for (const dir of dirs(name)) {
    const binary = name === 'claude-cage' && path.basename(dir).toLowerCase() === 'resources' ? 'cage' : name;
    const program = path.join(dir,binary+(win?'.exe':''));
    if (executable(program)) {
      if (name==='dsh' && process.platform==='darwin' &&
          fs.realpathSync(program).endsWith('/Contents/Resources/runtime/cli/bin/dsh')) {
        const file=macEntry('dsh');
        if (file && file===fs.realpathSync(program)) return {program:file,args:[],bundle:'deepseek'};
        continue;
      }
      return { program, args:[] };
    }
    const pkg = {codex:'@openai/codex',gemini:'@google/gemini-cli', dsh:'@deepseek-ai/dsh', claude:'@anthropic-ai/claude-code'}[name];
    if (win && pkg) {
      const launch = npmEntry(dir,pkg,name);
      if (launch) return launch;
    }
  }
  if (name==='dsh' || name==='agy') {
    const program=macEntry(name);
    if (program) return {program,args:[],bundle:name==='dsh'?'deepseek':'gemini'};
  }
  return null;
}

const profileKeys = Object.freeze({
  codex: 'CODEX_HOME', gemini: 'GEMINI_CLI_HOME', agy: 'ANTIGRAVITY_HOME',
  dsh: 'DSH_HOME', claude: 'CLAUDE_CONFIG_DIR',
});

function profileEnvironment(engine, inherited=process.env, platform=process.platform) {
  if (!Object.hasOwn(profileKeys,engine)) return {};
  const key=profileKeys[engine];
  const win=platform==='win32';
  const name=win ? Object.keys(inherited).find(k=>k.toUpperCase()===key) : key;
  const value=name && inherited[name];
  if (value===undefined) return {};
  const paths=win ? path.win32 : path.posix;
  if (!value || value!==value.trim() || /[\0-\x1f\x7f]/.test(value) || value.length>4096 ||
      !paths.isAbsolute(value) || /^[/\\]{2}/.test(value) ||
      (win && (!/^[a-z]:[/\\]/i.test(value) || value.slice(2).includes(':'))) ||
      paths.parse(value).root===paths.resolve(value) || value.split(win?/[\\/]/:/\//).includes('..')) {
    throw Error('本机配置目录无效，请检查 '+key+'。');
  }
  return {[key]:paths.resolve(value)};
}

function activeProfile(engine) {
  const profile=profileEnvironment(engine);
  const key=profileKeys[engine];
  if (profile[key]) {
    try {
      const real=process.platform==='darwin'?fs.realpathSync.native(profile[key]):fs.realpathSync(profile[key]);
      const stat=fs.statSync(real);
      if (!stat.isDirectory() || (process.getuid && stat.uid!==process.getuid()) ||
          path.parse(real).root===real || /^[/\\]{2}/.test(real)) throw Error();
      profile[key]=real;
    } catch {
      throw Error('本机配置目录不可用，请检查 '+key+'。');
    }
  }
  return profile;
}

function environment(program, engine) {
  const env = {};
  for (const k of ['PATH','PATHEXT','SystemRoot','SystemDrive','WINDIR','LANG','LC_ALL',
    'HOME','USERPROFILE','HOMEDRIVE','HOMEPATH','APPDATA','LOCALAPPDATA','ProgramData',
    'TMPDIR','TEMP','TMP','XDG_CONFIG_HOME','XDG_RUNTIME_DIR','XDG_SESSION_TYPE',
    'DBUS_SESSION_BUS_ADDRESS','DISPLAY','WAYLAND_DISPLAY','XAUTHORITY']) {
    if (process.env[k] !== undefined) env[k] = process.env[k];
  }
  // These variables are prepared for an approved, local harness by the host.
  // The resolver must preserve both casings across npm and native launches.
  for (const key of ['HTTP_PROXY','HTTPS_PROXY','ALL_PROXY','NO_PROXY']) {
    const lower=key.toLowerCase();
    const upperValue=process.env[key],lowerValue=process.env[lower];
    if (upperValue===undefined && lowerValue===undefined) continue;
    env[key]=upperValue??lowerValue;
    env[lower]=lowerValue??upperValue;
  }
  if (process.platform!=='win32' && program && path.isAbsolute(program)) {
    const dir=path.dirname(program);
    const local=executable(path.join(dir,'node')) ? dir :
      dirs('node').find(d=>d.startsWith(path.join(os.homedir(),'.nvm','versions','node')+path.sep) && executable(path.join(d,'node')));
    if (local) env.PATH=[local,env.PATH].filter(Boolean).join(path.delimiter);
  }
  return Object.assign(env,activeProfile(engine));
}
module.exports = { locate, environment, macEntry, profileEnvironment, activeProfile };

'use strict';
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');

function dirs(name) {
  const home = os.homedir();
  const entries = (process.env.PATH || '').split(path.delimiter);
  if (process.platform === 'win32') {
    const { APPDATA, LOCALAPPDATA, ProgramFiles } = process.env;
    if (APPDATA) entries.push(path.join(APPDATA, 'npm'));
    if (ProgramFiles) entries.push(path.join(ProgramFiles, 'nodejs'));
    const app = { 'claude-cage':'Cage', reclaude:'ReClaude', ffsb:'FFSB' }[name];
    if (LOCALAPPDATA && app) {
      const installed = path.join(LOCALAPPDATA, 'Programs', app);
      entries.push(installed, path.join(installed, 'resources'));
    }
  } else {
    // Desktop and SSH sessions may put system aliases (and a different Node)
    // ahead of the user's CLI launchers. Match the terminal shortcuts.
    entries.unshift(path.join(home, '.local/bin'),path.join(home, '.npm-global/bin'));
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

function locate(name) {
  if (name === 'dsh' && process.platform === 'darwin') return null;
  const win = process.platform === 'win32';
  for (const dir of dirs(name)) {
    const binary = name === 'claude-cage' && path.basename(dir).toLowerCase() === 'resources' ? 'cage' : name;
    const program = path.join(dir,binary+(win?'.exe':''));
    if (executable(program)) return { program, args:[] };
    const pkg = {codex:'@openai/codex',gemini:'@google/gemini-cli', dsh:'@deepseek-ai/dsh', claude:'@anthropic-ai/claude-code'}[name];
    if (win && pkg) {
      const launch = npmEntry(dir,pkg,name);
      if (launch) return launch;
    }
  }
  return null;
}

function environment(program) {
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
  return env;
}
module.exports = { locate, environment };

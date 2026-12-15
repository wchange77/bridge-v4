'use strict';
// Crush Net Kit — on-demand JSON-RPC stdio worker wrapping workstation-net-kit v0.7.0.
// Strictly uses execFile (zero shell interpolation), never launches floating WardWidget windows,
// resolves the real installed wnk binary first, and redacts any secret-looking fields.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { execFile,spawn } = require('node:child_process');

const EMBEDDED = path.resolve(__dirname,'../runtime');
const REVISION = '56dc5cb';
function reply(obj) { process.stdout.write(JSON.stringify(obj) + '\n'); }
function localFile(p) {
  if (!path.isAbsolute(p) || p.startsWith('\\\\') || p.startsWith('//')) return false;
  try { const real=fs.realpathSync(p); return !real.startsWith('\\\\') && fs.statSync(real).isFile(); } catch {return false;}
}
function findWnkCli(configuredRoot) {
  // Reuse the OS user's existing native configuration. The executable lives
  // with the plugin, independent of any GUI, login item, repository or PATH shim.
  const root=configuredRoot || EMBEDDED;
  if (!path.isAbsolute(root)) return null;
  const cli=path.join(root,'bin','wnk-cli.py');
  if (!localFile(cli) || !localFile(path.join(root,'bin','wnk-env.py'))) return null;
  return {kind:root===EMBEDDED?'embedded':'selected',root,cli};
}
function findPython() {
  if (process.platform!=='win32') return ['/opt/homebrew/bin/python3','/usr/local/bin/python3','/usr/bin/python3'].find(localFile);
  const dirs=String(process.env.PATH||'').split(path.delimiter);
  for (const base of [path.join(os.homedir(),'AppData','Local','Programs','Python'),process.env.ProgramFiles].filter(Boolean)) {
    try { for(const x of fs.readdirSync(base,{withFileTypes:true})) if(x.isDirectory()&&/^Python3\d+$/.test(x.name))dirs.push(path.join(base,x.name)); }catch{}
  }
  return dirs.filter(d=>path.isAbsolute(d) && !/WindowsApps/i.test(d) && path.resolve(d)!==process.cwd())
    .flatMap(d=>['python.exe','python3.exe'].map(bin=>path.join(d,bin))).find(localFile);
}
function redactOutput(text) {
  return String(text || '')
    .replace(/\b(hysteria2|hy2|vless|ss|trojan):\/\/[^\s'"`]+/gi, '$1://<redacted>')
    .replace(/(password|uuid|secret|token)\s*[:=]\s*[^\s,;]+/gi, '$1=<redacted>')
    .slice(0, 12000);
}

// Read-only probe to detect if the user already has a standalone Dynamic Island (ward_widget / WardWidget) running.
// NEVER spawns, signals, or modifies the existing Dynamic Island process.
function detectExistingDynamicIsland() {
  if (process.platform === 'win32') {
    return Promise.resolve({ existingDynamicIslandRunning: null, dynamicIslandSpawned: false, mode: 'docked-statusbar-only' });
  }
  const pattern = process.platform === 'darwin' ? 'WardWidget' : 'ward_widget\\.py';
  return new Promise((resolve) => {
    execFile('pgrep', ['-f', pattern], { timeout: 2000 }, (err, stdout) => {
      const pids = String(stdout || '')
        .trim()
        .split(/\s+/)
        .filter((s) => /^\d+$/.test(s) && Number(s) !== process.pid);
      resolve({
        existingDynamicIslandRunning: !err && pids.length > 0,
        dynamicIslandSpawned: false,
        mode: 'docked-statusbar-only',
      });
    });
  });
}

function runWnk(configuredRoot, args, timeoutMs = 20000) {
  const found = findWnkCli(configuredRoot);
  if (!found) {
    return Promise.resolve({
      ok: false,
      installed: false,
      errorCode: 'WNK_NOT_FOUND',
      message: 'Check the embedded network runtime or the selected local source directory.',
    });
  }

  const exe=findPython();
  if (!exe) return Promise.resolve({ok:false,installed:true,errorCode:'PYTHON_UNAVAILABLE',message:'没有找到可用的 Python 3。'});
  const fullArgs=['-B','-s',found.cli,...args];

  return new Promise((resolve) => {
    execFile(exe, fullArgs, { cwd: found.root, timeout: timeoutMs, maxBuffer: 2 * 1024 * 1024, windowsHide:true,
      shell:false,env:{...process.env,PYTHONUTF8:'1',PYTHONDONTWRITEBYTECODE:'1'} }, (err, stdout, stderr) => {
      const cleanOut = redactOutput(stdout);
      const cleanErr = redactOutput(stderr);
      let parsed = null;
      try {
        parsed = project(args[0],JSON.parse(stdout));
      } catch {
        // non-JSON output is fine
      }
      if (err) {
        resolve({
          ok: true,
          installed: true,
          wnkRoot: found.root,
          sourceKind: found.kind,
          exitCode: typeof err.code === 'number' ? err.code : 1,
          timedOut: Boolean(err.killed),
          parsed,
          stdout: cleanOut,
          stderr: cleanErr,
        });
        return;
      }
      resolve({
        ok: true,
        installed: true,
        wnkRoot: found.root,
        sourceKind: found.kind,
        exitCode: 0,
        timedOut: false,
        parsed,
        stdout: cleanOut,
        stderr: cleanErr,
      });
    });
  });
}

// The worker owns raw reports. Webviews, tools, model contexts and evidence
// get counters and fixed status identifiers only, never a local file or URI.
function project(method,report) {
  if (!report || typeof report!=='object' || Array.isArray(report)) return null;
  const count=x=>Number.isSafeInteger(x)&&x>=0&&x<=1000000?x:undefined;
  const kind=x=>['init','tailscale','mihomo','antify','proxybridge','verify','vps','per_app_router'].includes(x)?x:'other';
  const summary=report.summary||{};
  if (method==='doctor') return {summary:{
    total:count(summary.total),ready:count(summary.ready),all_ready:summary.all_ready===true,
    missing_installs:Array.isArray(summary.missing_installs)?summary.missing_installs.map(kind).slice(0,20):[],
    needs_vps:summary.needs_vps===true,
  },items:(Array.isArray(report.items)?report.items:[]).slice(0,32).map(i=>({
    component:kind(i?.component),installed:typeof i?.installed==='boolean'?i.installed:undefined,ready:i?.ready===true,
  }))};
  if (method==='verify') return {ok:report.ok===true,blocking_count:count(report.blocking_count),
    warning_count:Array.isArray(report.issues)?report.issues.filter(x=>x?.blocking===false).length:undefined,
    mihomo:{alive_nodes:count(report.mihomo?.alive_nodes),listening:report.mihomo?.listening===true,
      port:count(report.mihomo?.port),controller:report.mihomo?.controller_ok===true && report.mihomo?.controller_loopback===true,
      ownerOk:report.mihomo?.port_owner_ok!==false},
    issues:Array.isArray(report.issues)?report.issues.slice(0,40).map(i=>({
      code:/^[a-z][a-z-]{0,48}$/.test(i?.code)?i.code:'unknown',blocking:i?.blocking===true
    })):[]};
  if (method==='fleet') return {summary:Object.fromEntries(['total','ok','warnings','offline','errors','pending']
    .map(key=>[key,count(summary[key])])),hosts:Array.isArray(report.hosts)?report.hosts.slice(0,64).map(h=>({
      status:['ok','warn','error'].includes(h?.status)?h.status:'unknown',reachable:h?.reachable===true
    })):[]};
  if (method==='plan') return Array.isArray(report.actions)?{actions:report.actions.slice(0,128).map(a=>({
    type:typeof a?.kind==='string' && /^[a-z_-]{1,48}$/.test(a.kind)?a.kind:'local-change'
  }))}:null;
  if (method==='lint') return {ok:report.ok===true,scanned_files:count(report.scanned_files),
    findings_count:Array.isArray(report.findings)?report.findings.length:count(report.findings_count)};
  return null;
}

let embedded=null;
let connecting;
function closePanel() {
  const active=embedded;
  embedded=null;
  if(active) active.child.stdin.end();
}
process.once('exit',closePanel);
process.stdin.once('end',closePanel);
async function panel() {
  if (embedded && embedded.child.exitCode===null && embedded.child.signalCode===null)
    return {port:embedded.port};
  if (connecting) return connecting;
  const python=findPython();
  const script=path.join(EMBEDDED,'bin','wnk-ui.py');
  if(!python||!localFile(script))throw Error('内置巡线台启动条件不完整');
  connecting=new Promise((resolve,reject)=>{
    const child=spawn(python,['-B','-s',script,'--embedded'],{
      cwd:EMBEDDED,windowsHide:true,shell:false,stdio:['pipe','pipe','ignore'],
      env:{...process.env,PYTHONUTF8:'1',PYTHONDONTWRITEBYTECODE:'1',WNK_UI_VERBOSE:'0'}
    });
    let banner='',ready=false;
    const fail=()=>{
      clearTimeout(timer);
      if (embedded?.child===child)embedded=null;
      if(!ready){child.stdin.end();child.kill();reject(Error('本机巡线台未就绪'));}
    };
    const timer=setTimeout(fail,12000);
    child.once('error',fail);child.once('exit',fail);
    child.stdin.once('error',()=>{});
    child.stdout.setEncoding('utf8');
    child.stdout.on('data',data=>{
      if(ready)return;
      banner+=data;
      if(banner.length>128)return fail();
      if(!banner.includes('\n'))return;
      const m=/^WNK-EMBED\/1 (\d+) (\d+)\r?\n$/.exec(banner);
      if(!m || Number(m[1])!==child.pid || Number(m[2])<1 || Number(m[2])>65535) return fail();
      ready=true;clearTimeout(timer);
      embedded={child,port:Number(m[2])};
      resolve({port:embedded.port});
    });
  }).finally(()=>{connecting=null;});
  return connecting;
}

async function handle(method, params = {}) {
  if (method==='panel/ensure') return panel();
  const root = typeof params.wnkRoot === 'string' ? params.wnkRoot.trim() : '';
  if (method==='network/route') {
    // The host can only request the embedded runtime, local config and offline checks.
    const state=await handle('runtime');
    if (!state.machine) return {configured:false,ready:false,revision:REVISION};
    if (!state.python || state.source!=='embedded') return {configured:true,ready:false,reason:'runtime'};
    const check=await handle('verify');
    const proxy=check?.data?.mihomo,port=proxy?.port;
    const ready=check?.passed===true && proxy?.listening && proxy.controller && proxy.ownerOk &&
      Number.isSafeInteger(port) && port>0 && port<=65535;
    return {configured:true,ready:!!ready,revision:REVISION,
      ...(ready?{port}:{reason:check?.passed?'endpoint':'verification'}),
      listening:!!proxy?.listening,controller:!!proxy?.controller,
      blocking:check?.data?.blocking_count,availableNodes:proxy?.alive_nodes};
  }
  if (method==='runtime') {
    const cli=findWnkCli(root);
    const folder=path.join(os.homedir(),'.config','workstation-net-kit');
    return {installed:!!cli,source:cli?.kind??'missing',revision:cli?.kind==='embedded'?REVISION:undefined,
      python:!!findPython(),machine:localFile(path.join(folder,'machine.json')),fleet:localFile(path.join(folder,'fleet.json'))};
  }

  if (method === 'doctor') {
    const [r, coexistence] = await Promise.all([runWnk(root, ['doctor', '--pretty'], 20000), detectExistingDynamicIsland()]);
    if (!r.ok) return { ...r, coexistence };
    const ready = r.parsed?.summary?.ready;
    const total = r.parsed?.summary?.total;
    const summaryText =
      typeof ready === 'number' && typeof total === 'number'
        ? `Doctor ${ready}/${total} ready (${r.parsed?.summary?.all_ready ? 'all ready' : 'attention needed'}).`
        : r.exitCode === 0
          ? 'Doctor did not provide a readiness report.'
          : `Doctor exited with code ${r.exitCode}.`;
    return {
      installed: true,
      sourceKind: r.sourceKind,
      revision: r.sourceKind==='embedded'?REVISION:undefined,
      healthy: r.exitCode === 0 && r.parsed?.summary?.all_ready === true &&
        Number.isSafeInteger(total) && total > 0 && ready === total,
      exitCode: r.exitCode,
      dynamicIslandSpawned: false,
      coexistence,
      summary: summaryText,
      data: r.parsed,

    };
  }

  if (method === 'verify') {
    const args = params.live === true ? ['verify', '--live', '--gate', '--pretty'] : ['verify', '--offline', '--gate', '--pretty'];
    const [r, coexistence] = await Promise.all([runWnk(root, args, 25000), detectExistingDynamicIsland()]);
    if (!r.ok) return { ...r, coexistence };
    const alive = r.parsed?.mihomo?.alive_nodes;
    const blocking = r.parsed?.blocking_count;
    const passed = r.exitCode === 0 && r.parsed?.ok === true && blocking === 0;
    return {
      installed: true,
      mode: params.live === true ? 'live' : 'offline',
      passed,
      exitCode: r.exitCode,
      dynamicIslandSpawned: false,
      coexistence,
      summary: passed
        ? `Verify gate PASS${typeof alive === 'number' ? ` (${alive} alive)` : ''}.`
        : `Verify gate failed (exit ${r.exitCode}, blocking=${blocking ?? '?'}).`,
      data: r.parsed,

    };
  }

  if (method === 'plan') {
    const r = await runWnk(root, ['plan'], 15000);
    if (!r.ok) return r;
    const actionsCount = Array.isArray(r.parsed?.actions) ? r.parsed.actions.length : null;
    return {
      installed: true,
      exitCode: r.exitCode,
      summary:
        r.exitCode === 0
          ? actionsCount !== null
            ? `Plan preview ready (${actionsCount} pending action(s)).`
            : 'Plan generated (read-only preview).'
          : `Plan exited with code ${r.exitCode}.`,
      data: r.parsed,

    };
  }

  if (method === 'fleet') {
    const args = params.live === true ? ['fleet', '--live', '--pretty'] : ['fleet', '--pretty'];
    const r = await runWnk(root, args, 25000);
    if (!r.ok) return r;
    const s = r.parsed?.summary;
    const summaryText =
      s && typeof s.ok === 'number' && typeof s.total === 'number'
        ? `Fleet ${s.ok}/${s.total} online (warnings=${s.warnings ?? 0}, errors=${s.errors ?? 0}, offline=${s.offline ?? 0}).`
        : r.exitCode === 0
          ? 'Fleet probe completed.'
          : `Fleet probe exited with code ${r.exitCode}.`;
    return {
      installed: true,
      exitCode: r.exitCode,
      summary: summaryText,
      data: r.parsed,

    };
  }

  if (method === 'lint') {
    const found = findWnkCli(root);
    if (!found) {
      return {
        ok: false,
        installed: false,
        errorCode: 'WNK_NOT_FOUND',
        message: 'workstation-net-kit CLI not found.',
      };
    }
    const targetRoot =
      typeof params.targetRoot === 'string' && params.targetRoot.trim() ? params.targetRoot.trim() : found.root;
    const r = await runWnk(root, ['lint', '--json', '--root', targetRoot, '--all'], 20000);
    if (!r.ok) return r;
    const findingsCount = Array.isArray(r.parsed?.findings)
      ? r.parsed.findings.length
      : typeof r.parsed?.findings_count === 'number'
        ? r.parsed.findings_count
        : r.exitCode === 0
          ? 0
          : 1;
    const clean = r.exitCode === 0 && findingsCount === 0 &&
      (Array.isArray(r.parsed?.findings) || Number.isSafeInteger(r.parsed?.findings_count) || r.parsed?.ok === true);
    return {
      installed: true,
      clean,
      exitCode: r.exitCode,
      findingsCount,
      filesScanned: r.parsed?.files_scanned ?? r.parsed?.scanned_files ?? undefined,
      summary: clean ? `Privacy lint PASS (0 findings under ${path.basename(targetRoot)}).` : `Privacy lint found ${findingsCount} issue(s).`,
      data: r.parsed,

    };
  }

  if (method === 'safe_apply') {
    const action = params.action;
    if (!['apply', 'confirm', 'rollback'].includes(action)) {
      throw new Error('Invalid safe_apply action');
    }
    const fuseSeconds = Math.max(30, Math.min(300, Number.isInteger(params.fuseSeconds) ? params.fuseSeconds : 60));
    const args = action === 'apply' ? ['apply', '--fuse', String(fuseSeconds)] : [action];
    const r = await runWnk(root, args, 25000);
    if (!r.ok) {
      return { effectState: 'not_executed', ...r };
    }
    if (r.timedOut) {
      return {
        effectState: 'unknown',
        action,
        message: 'Command timed out; state is unknown. Do NOT blindly retry — run net_doctor/net_verify.',

      };
    }
    return {
      effectState: r.exitCode === 0 ? 'executed' : 'not_executed',
      action,
      fuseSeconds: action === 'apply' ? fuseSeconds : undefined,
      exitCode: r.exitCode,

    };
  }

  throw new Error(`Unknown method: ${method}`);
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  if (!line.trim()) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  const id = req.id;
  try {
    const result = await handle(req.method, req.params || {});
    reply({ jsonrpc: '2.0', id, result });
  } catch (err) {
    reply({
      jsonrpc: '2.0',
      id,
      error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
    });
  }
});

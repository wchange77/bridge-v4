'use strict';
const {readFileSync,realpathSync}=require('node:fs');
const path=require('node:path');
const {createRequire}=require('node:module');

// Run the compiled fixture in an empty user profile, including on a GUI test
// machine that has only Node and the native Codex binaries installed.
function isolated() {
  const fs=require('node:fs'),os=require('node:os'),path=require('node:path');
  const {spawnSync}=require('node:child_process');
  if(process.platform!=='win32'||process.argv.length!==4||
     !path.isAbsolute(process.argv[3])||!/^codex\.exe$/i.test(path.basename(process.argv[3]))) {
    throw Error('Use --isolated with the full path to a local codex.exe on Windows');
  }
  const program=fs.realpathSync(process.argv[3]);
  if(!/^[a-z]:\\/i.test(program)||!fs.statSync(program).isFile())throw Error('Local file required');
  const root=fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(),'crush-projection-')));
  try {
    const env={};
    for(const key of ['SystemRoot','ComSpec','WINDIR','PATHEXT','OS','PROCESSOR_ARCHITECTURE']){
      if(process.env[key])env[key]=process.env[key];
    }
    const system=path.join(env.SystemRoot,'System32');
    Object.assign(env,{HOME:root,USERPROFILE:root,TEMP:root,TMP:root,TEST_CODEX:program,
      PATH:[path.dirname(process.execPath),path.dirname(program),system,path.join(system,'WindowsPowerShell/v1.0')].join(path.delimiter)});
    for(const key of ['CODEX_HOME','APPDATA','LOCALAPPDATA']){
      env[key]=path.join(root,key);
      fs.mkdirSync(env[key]);
    }
    const run=spawnSync(process.execPath,[__filename],{cwd:root,env,timeout:55000,stdio:['ignore','pipe','pipe'],encoding:'utf8'});
    const ok=run.status===0&&run.stdout?.includes('WINDOWS_PROJECTION_OK');
    const result=run.stderr?.split(/\r?\n/).find(line=>/^CASE_FAILED /.test(line));
    console.log(ok?'WINDOWS_PROJECTION_OK':result?.slice(0,120)||'CASE_FAILED fixture');
    process.exitCode=ok?0:1;
  }finally{fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:100});}
}

async function build(root) {
  const file=path.join(root,'apps/desktop/src/main/remote-agent/__tests__/execServerProjection.e2e.test.ts');
  const source=readFileSync(file,'utf8');
  const imports=source.slice(0,source.indexOf('const REPO =')).replace(/^import .* from 'vitest';$/m,'');
  const start=source.indexOf("  it.skipIf(process.platform !== 'win32')");
  const end=source.indexOf("\n  it('starts an executable",start);
  if(start<1||end<start||!source.slice(start,end).includes('windowsRestrictedToken'))throw Error('Check Windows case boundaries');
  const body=source.slice(start,end);
  const runner=[
    "const assert=require('node:assert/strict');",
    "if(process.platform!=='win32'||!process.env.TEST_CODEX)throw Error('Windows and TEST_CODEX required');",
    "const CODEX=fs.realpathSync(process.env.TEST_CODEX);",
    "let checks=0, tasks=0;",
    "process.once('beforeExit',()=>{if(tasks!==1||checks<16)process.exitCode=1});",
    "const expect=(value)=>{checks++;return {toBeDefined:()=>assert.notEqual(value,undefined),",
    "toBeUndefined:()=>assert.equal(value,undefined),toBe:v=>assert.equal(value,v),toEqual:v=>assert.deepEqual(value,v),",
    "toContain:v=>assert.ok(value.includes(v)),toBeGreaterThan:v=>assert.ok(value>v)}};",
    "expect.poll=(read,options)=>new Proxy({},{get:(_,matcher)=>async(...args)=>{",
    "const end=Date.now()+options.timeout;for(;;){try{return expect(await read())[matcher](...args)}",
    "catch(e){if(Date.now()>=end)throw e;await new Promise(resolve=>setTimeout(resolve,25))}}}});",
    "const it={skipIf:skip=>(name,fn)=>{if(skip||tasks++)throw Error('Expected one Windows test');",
    "fn().then(()=>{assert.ok(checks>=16);console.log('WINDOWS_PROJECTION_OK')}).catch(e=>{",
    "const code=e.expected===0&&Number.isInteger(e.actual)?'0x'+(e.actual>>>0).toString(16).padStart(8,'0'):'';",
    "console.error('CASE_FAILED',e.code||e.name,checks,code,String(e.stack).split('\\n').filter(l=>l.includes('projection.cjs:')).slice(0,2).map(l=>l.match(/projection.cjs:\\d+/)?.[0]).join(' '));process.exitCode=1})}};",
  ].join('\n');
  const esbuild=createRequire(path.join(root,'package.json'))('esbuild');
  const sourceText=(await esbuild.build({stdin:{contents:[imports,runner,body].join('\n'),loader:'ts',resolveDir:path.dirname(file)},
    bundle:true,plugins:[{name:'projection-imports',setup(context){
      context.onResolve({filter:/^@cindy\/maker-core$/},()=>({path:'entry',namespace:'focused'}));
      context.onLoad({filter:/.*/,namespace:'focused'},()=>({
        resolveDir:path.join(root,'packages/maker-core/src/agents/shared'),
        contents:"export {getDefaultImageResizer} from './image-resizer'; export {isSensitiveCredentialPath} from './sensitive-credential-paths';"
      }));
    }}],alias:{'@cindy/device-link':path.join(root,'packages/device-link/src/remoteAgent.ts')},platform:'node',target:'node22',write:false,format:'cjs',legalComments:'none'})).outputFiles[0].text;
  return "if(process.argv[2]==='--isolated') {("+isolated.toString()+")()} else {\n"+sourceText+"\n}\n";
}
if (require.main===module) build(realpathSync(path.resolve(__dirname,'../.work/cindy-100'))).then(source=>process.stdout.write(source));
module.exports={build};

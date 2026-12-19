'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {profileEnvironment}=require('../src/resolve.cjs');
const {handshake}=require('../src/discovery.cjs');

const profiles={codex:'CODEX_HOME',gemini:'GEMINI_CLI_HOME',agy:'ANTIGRAVITY_HOME',dsh:'DSH_HOME',claude:'CLAUDE_CONFIG_DIR'};
for(const platform of ['darwin','linux','win32']){
  const root=platform==='win32'?'D:\\配置\\':'/用户/配置/';
  const env=Object.fromEntries(Object.entries(profiles).map(([id,key])=>[key,root+id]));
  Object.assign(env,{OPENAI_API_KEY:'secret',ANTHROPIC_API_KEY:'secret',NODE_OPTIONS:'bad'});
  test(platform+' exports just the matching profile',()=>{
    for(const [id,key] of Object.entries(profiles))
      assert.deepEqual(profileEnvironment(id,env,platform),{[key]:root+id});
    assert.deepEqual(profileEnvironment('unknown',env,platform),{});
    assert.deepEqual(profileEnvironment('__proto__',env,platform),{});
    for(const invalid of ['','./relative',root+'../wrong',root+'bad\n','//server/share','\\\\server\\share','/','C:\\'])
      assert.throws(()=>profileEnvironment('agy',{ANTIGRAVITY_HOME:invalid},platform),/ANTIGRAVITY_HOME/);
  });
}
test('Windows handles environment case, volume-relative paths and alternate data streams',()=>{
  assert.deepEqual(profileEnvironment('codex',{Codex_Home:'D:/Data/one'},'win32'),{CODEX_HOME:'D:\\Data\\one'});
  for(const value of ['\\path','C:relative','D:\\x:stream','\\\\?\\C:\\x'])
    assert.throws(()=>profileEnvironment('codex',{CODEX_HOME:value},'win32'));
});

for(const [name,capabilities,expected] of [
  ['resume',{sessionCapabilities:{resume:{}}},'session/resume'],
  ['load',{loadSession:true},'session/load'],
  ['neither',{sessionCapabilities:{resume:false}},null],
  ['invalid',{sessionCapabilities:{resume:[]},loadSession:'true'},null],
])test('ACP negotiates '+name+' without creating a session',async()=>{
  const script='require("node:readline").createInterface({input:process.stdin}).on("line",line=>{'+
    'const msg=JSON.parse(line);if(msg.method!=="initialize")process.exit(6);'+
    'console.log(JSON.stringify({jsonrpc:"2.0",id:msg.id,result:{protocolVersion:1,agentCapabilities:'+JSON.stringify(capabilities)+'}}))});';
  const result=await handshake({program:process.execPath,args:['-e',script]},[],{engine:{id:'fixture',version:'1'}});
  assert.deepEqual(result,{ready:true,resumeMethod:expected});
});

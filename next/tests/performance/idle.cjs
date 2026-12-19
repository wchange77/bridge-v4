'use strict';
// Standalone measurement, not a CI performance threshold. No live harness or
// production database participates. Each sample gets a fresh process and home.
const {performance}=require('node:perf_hooks');
const {once}=require('node:events');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {fixture}=require('../fixture.cjs');
const {runtime,client}=require('../native/driver-fixtures.cjs');

function stats(rows){
  if(!rows.length)return null;
  const values=rows.toSorted((a,b)=>a-b);
  const read=f=>Number(values[Math.ceil(values.length*f)-1].toFixed(3));
  return {n:values.length,p50:read(.50),p95:read(.95)};
}
async function measure(){
  const startup=[],roundTrip=[],declarations=[],rss=[];
  const sources=['codex','claude','gemini','antigravity','deepseek','zcode'];
  for(let n=0;n<24;n++){
    const cleanup=[];
    const f=fixture({after:fn=>cleanup.push(fn)});
    try{
      const args=[runtime,'stdio','--workspace',f.workspace,'--private',
        ...sources.flatMap(source=>['--enable',source])];
      const start=performance.now();
      const child=f.child(args);
      const exit=once(child,'close');
      child.stderr.resume();
      const c=client(child.stdout,child.stdin);
      const first=await c.call('runtime/list');
      startup.push(performance.now()-start);
      assert.equal(first.adapters.filter(e=>e.enabled).length,sources.length);
      assert.ok(first.adapters.every(e=>!e.loaded&&!e.active));
      for(let i=0;i<20;i++){
        const sent=performance.now();
        const current=await c.call('runtime/status');
        roundTrip.push(performance.now()-sent);
        assert.deepEqual(current,{sessions:0,starting:0,approvals:0,projectBusy:false});
        const startList=performance.now();
        const {plugins}=await c.call('runtime/plugins');
        declarations.push(performance.now()-startList);
        assert.equal(plugins.length,first.adapters.length);
        assert.deepEqual(plugins.map(({extension,...state})=>{
          assert.equal(extension.id,state.plugin);
          assert.equal(extension.health,'passive');
          return state;
        }),first.adapters);
      }
      if(process.platform==='linux'){
        const status=fs.readFileSync('/proc/'+child.pid+'/status','utf8');
        const match=/^VmRSS:\s+(\d+) kB$/m.exec(status);
        if(match)rss.push(Number(match[1])/1024);
      }
      assert.deepEqual(await c.call('runtime/list'),first);
      child.stdin.end();
      assert.equal((await exit)[0],0);
    }finally{for(const fn of cleanup)await fn();}
  }
  console.log(JSON.stringify({node:process.version,platform:process.platform,
    startupMs:stats(startup),statusMs:stats(roundTrip),pluginsMs:stats(declarations),residentMiB:stats(rss)}));
}
measure().catch(e=>{console.error('measurement failed',e.code||e.name);process.exitCode=1;});

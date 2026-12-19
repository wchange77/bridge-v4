'use strict';
// Inject a single lost acknowledgement or a barrier immediately before send.
// The request itself always goes to the packaged service.
const fs=require('node:fs');
const path=require('node:path');
const {createInterface}=require('node:readline');
const {setTimeout:delay}=require('node:timers/promises');
const {Receiver}=require('/bundle/services/vessel/worker.cjs');
const {runLink}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver}=require('/bundle/adapters/index.cjs');

const send=runLink();
const marker=name=>path.join(process.env.HOME,name);
const output=o=>console.log(JSON.stringify(o));
const [mode,raw]=process.argv.slice(2);
let fired=false,finishes=0;
const client=new Receiver({root:process.cwd(),publicOnly:true,route:JSON.parse(raw),catalog,driver,
  emit:output,post:async request=>{
    const op=request.action.op;
    if(!fired&&mode==='wait-'+op){
      fired=true;
      output({event:'waiting',op});
      while(!fs.existsSync(marker('proceed')))await delay(10);
    }
    // The first completion never reaches the server. On reconnection its
    // replacement commits, but the caller still loses the acknowledgement.
    if(mode==='interrupted-finish'&&op==='finish'){
      if(++finishes===1){
        output({event:'isolated',op});
        throw Error('connection');
      }
      if(finishes===2){
        await send(request);
        output({event:'unconfirmed',op});
        throw Error('timeout');
      }
      output({event:'unexpected-finish',op});
    }
    const result=await send(request);
    if(!fired&&mode==='drop-'+op){
      fired=true;
      output({event:'dropped',op});
      throw Error('connection');
    }
    return result;
  }});
async function run(){
  for await(const action of createInterface({input:process.stdin})){
    if(action==='stop')break;
    if(action!=='tick')throw Error('test command');
    try{
      const status=await client.tick();
      await client.idle();
      output({event:'step',ready:status.ready});
    }catch(error){output({event:'step',error:error.kind||'failed'});}
  }
  await client.stop().catch(()=>{});
}
run().catch(()=>{process.exitCode=1;});

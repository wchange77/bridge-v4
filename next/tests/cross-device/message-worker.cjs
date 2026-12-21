'use strict';

const {createInterface}=require('node:readline');
const {Room}=require('/bundle/services/messages/room.cjs');
const {Delivery}=require('/bundle/services/messages/delivery.cjs');
const {Receiver}=require('/bundle/services/vessel/worker.cjs');
const {runLink}=require('/bundle/plugins/vessel/bridge-vessel/node/vessel.cjs');
const {catalog,driver}=require('/bundle/adapters/index.cjs');
const [mode]=process.argv.slice(2);
const room=new Room('demo');
const status=mode==='workspace'?new (require('/bundle/services/workflow/project.cjs').Project)(process.cwd()):undefined;
const delivery=new Delivery(room,mode!=='local',status);
const post=runLink();
const emit=event=>console.log(JSON.stringify(event));
let interrupted=false;
const client=new Receiver({delivery,route:room.route,root:process.cwd(),publicOnly:true,catalog,driver,emit,
  post:async payload=>{
    if(!interrupted&&mode==='defer-'+payload.action.op){
      interrupted=true;
      throw Error('connection');
    }
    const result=await post(payload);
    if(!interrupted&&mode==='drop-'+payload.action.op){
      interrupted=true;
      throw Error('connection');
    }
    return result;
  }});
(async()=>{
  for await(const cmd of createInterface({input:process.stdin})){
    if(cmd==='stop')break;
    try{
      const state=await client.tick();
      await client.idle();
      emit({event:'step',ready:state.ready});
    }catch(error){emit({event:'step',error:error.kind||error.message});}
  }
  await client.stop().catch(()=>{});
})().catch(()=>{process.exitCode=1;});

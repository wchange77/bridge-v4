'use strict';
const {createInterface}=require('node:readline');
const {check}=require('../../packages/protocol/index.cjs');
const {runLink}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {Room,initRoom}=require('./room.cjs');
const {Delivery}=require('./delivery.cjs');
const {Gateway,codeOf}=require('./gateway.cjs');
const {Mobile}=require('./mobile.cjs');
const {Local,pluginEvent}=require('./local.cjs');
const {supported}=require('./inbox.cjs');
const {serve:receive}=require('../vessel/cli.cjs');
const path=require('node:path');

const usage=[
  'node messages.cjs describe',
  'node messages.cjs init --room NAME --project PROJECT --repo REPO --from DEVICE --to DEVICE --source codex|claude',
  'node messages.cjs info --room NAME',
  'node messages.cjs receive --room NAME --workspace ABSOLUTE --public [--share-answer [--share-workspace]]',
  'node messages.cjs serve --room NAME [--mobile PORT [--origin https://HOST [--cloud]]] [--desktop view|read|send] [--im CHANNELS] [--stdio]',
  'node messages.cjs plugin --channel CHANNEL < verified-event.json',
  'CHANNELS: '+supported.join(','),
  'Local controls: pair [view|read|send], allow CODE [view|read|send], list, revoke ID, stop',
  'Protect the generated room file on both endpoints. Never send room keys through a chat.',
  'Mobile and desktop access require an explicit choice. Sending can use the execution device’s provider account.',
].join('\n')+'\n';
function parse(args){
  const [command,...rest]=args;
  const required={'--help':[],describe:[],init:['room','from','to','repo','project','source'],info:['room'],
    receive:['room','workspace','public'],serve:['room'],plugin:['channel']};
  const optional={receive:['share-answer','share-workspace'],serve:['mobile','origin','cloud','desktop','im','stdio']};
  check(Object.hasOwn(required,command));
  const allowed=new Set([...required[command],...optional[command]??[]]);
  const data={command};
  while(rest.length){
    const token=rest.shift();
    check(/^--[a-z]+(-[a-z]+)?$/.test(token));
    const key=token.slice(2);
    check(allowed.delete(key));
    if(['public','share-answer','share-workspace','cloud','stdio'].includes(key))data[key]=true;
    else{
      const value=rest.shift();
      check(typeof value==='string'&&value&&!value.startsWith('--'));
      data[key]=value;
    }
  }
  check(required[command].every(k=>Object.hasOwn(data,k)));
  if(command==='receive')check(path.isAbsolute(data.workspace)&&(!data['share-workspace']||data['share-answer']));
  if(command==='plugin')check(supported.includes(data.channel));
  if(command==='serve'){
    check(data.mobile||data.desktop||data.im);
    check(!data.origin||data.mobile);
    check(!data.cloud||data.origin);
    if(data.mobile)check(/^(0|[1-9][0-9]{0,4})$/.test(data.mobile)&&Number(data.mobile)<=65535);
    if(data.desktop)check(['view','read','send'].includes(data.desktop));
    data.im=data.im?.split(',')??[];
    check(new Set(data.im).size===data.im.length&&data.im.every(channel=>supported.includes(channel)));
  }
  return data;
}
async function plugin(channel){
  let size=0;
  const chunks=[];
  for await(const part of process.stdin){
    size+=part.length;
    check(size<=16384,'overflow');
    chunks.push(part);
  }
  const data=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(Buffer.concat(chunks)));
  return pluginEvent(channel,data);
}
function output(data){process.stdout.write(JSON.stringify(data)+'\n');}
async function run(room,options){
  check(options.stdio||process.stdin.isTTY&&process.stdout.isTTY,'denied');
  const g=new Gateway(room,runLink());
  let local,mobile,reader;
  const end=()=>reader?.close();
  try{
    await g.start();
    if(options.desktop||options.im.length){
      local=new Local(g,room,options);
      await local.listen();
    }
    let web;
    if(options.mobile){
      mobile=new Mobile(g,room,{external:options.origin,cloud:options.cloud});
      web=await mobile.listen(Number(options.mobile));
    }
    reader=createInterface({input:process.stdin,terminal:false,crlfDelay:Infinity});
    process.once('SIGTERM',end);
    process.once('SIGINT',end);
    output({ready:true,project:room.route.project,to:room.route.to,web,desktop:options.desktop,im:options.im});
    for await(const line of reader){
      if(line.trim()==='stop')break;
      try{
        room.current();
        check(line.length<=128);
        const parts=line.trim().split(/\s+/);
        const [command,value,role]=parts;
        if(command==='pair'&&mobile&&parts.length<=2)output({pair:mobile.issue(value),seconds:120,role:value??'view'});
        else if(command==='allow'&&local?.inbox&&parts.length<=3)
          output({allowed:local.inbox.allow(value,role)});
        else if(command==='list'&&parts.length===1)
          output({mobile:mobile?.list()??[],im:local?.inbox?.list()??[]});
        else if(command==='revoke'&&parts.length===2&&/^[a-f0-9]{12}$/.test(value)){
          const target=mobile?.list().some(row=>row.id===value)?mobile:local?.inbox;
          check(target,'missing');
          output({revoked:await target.revoke(value)});
        }else output({error:'invalid'});
      }catch(e){output({error:codeOf(e)});}
    }
  }finally{
    process.off('SIGTERM',end);
    process.off('SIGINT',end);
    end();
    try{await Promise.all([mobile?.close(),local?.close()]);}
    finally{g.close();}
  }
}
async function main(args=process.argv.slice(2)){
  try{
    const options=parse(args);
    if(options.command==='--help')return process.stdout.write(usage);
    if(options.command==='describe')return output({
      ...require('./manifest.json'),version:require('../../adapters/builtins.json').version,
      channels:supported,engines:['codex','claude'],roles:['view','read','send'],
    });
    if(options.command==='plugin')return output(await plugin(options.channel));
    const {command,room:name,...route}=options;
    const room=command==='init'?initRoom(name,route):new Room(name);
    if(command==='receive'){
      const shareStatus=options['share-workspace']===true;
      check(!shareStatus||room.route.source==='codex','denied');
      const project=shareStatus?new (require('../workflow/project.cjs').Project)(options.workspace):undefined;
      const delivery=new Delivery(room,options['share-answer'],project);
      try{
        return await receive({root:options.workspace,publicOnly:true,route:room.route,delivery});
      }catch(error){delivery.close();throw error;}
    }
    if(command==='serve')return await run(room,options);
    return output({stream:room.stream,route:room.route});
  }catch(error){output({error:codeOf(error)});process.exitCode=1;}
}
module.exports={main,parse};

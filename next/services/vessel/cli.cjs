'use strict';
const path=require('node:path');
const {randomBytes}=require('node:crypto');
const {check}=require('../../packages/protocol/index.cjs');
const {runLink,runAction,runRoute}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {Receiver,localReceipt}=require('./worker.cjs');

const usage=[
  'node vessel.cjs list',
  'node vessel.cjs new-id',
  'node vessel.cjs recent ROUTE',
  'node vessel.cjs submit ROUTE --id ID --offer OFFER --confirm  < public-task.txt',
  'node vessel.cjs get ROUTE --id ID',
  'node vessel.cjs cancel ROUTE --id ID',
  'node vessel.cjs work ROUTE --workspace ABSOLUTE --public',
  'node vessel.cjs local --source codex|claude --workspace ABSOLUTE --id ID --public',
  'ROUTE = --project PROJECT --repo REPOSITORY --from DEVICE --to DEVICE --source codex|claude',
  'Select a separate public workspace. Submitting a task may use the native provider account.',
  'Save the ID before submitting. If a response is missing, use get. Never retry an uncertain turn.',
].join('\n')+'\n';

function parse(args){
  const [command,...rest]=args;
  const flags={'--help':[],'new-id':[],list:[],recent:[],get:['id'],cancel:['id'],
    submit:['id','offer','confirm'],work:['workspace','public'],local:['source','workspace','id','public']};
  check(Object.hasOwn(flags,command));
  if(['--help','new-id','list'].includes(command)){
    check(!rest.length);
    return {command};
  }
  const fields=command==='local'?[]:['project','repo','from','to','source'];
  const expected=new Set([...fields,...flags[command]]),values={};
  while(rest.length){
    const flag=rest.shift();
    check(/^--[a-z]+$/.test(flag));
    const name=flag.slice(2);
    check(expected.delete(name));
    if(name==='public'||name==='confirm')values[name]=true;
    else{
      const value=rest.shift();
      check(typeof value==='string'&&value&&!value.startsWith('--'));
      values[name]=value;
    }
  }
  check(expected.size===0);
  if(command==='local'){
    check(['codex','claude'].includes(values.source)&&path.isAbsolute(values.workspace)&&/^[a-f0-9]{32}$/.test(values.id));
    return {command,id:values.id,source:values.source,root:values.workspace,publicOnly:values.public};
  }
  const route=runRoute(values);
  if(command==='work'){
    check(path.isAbsolute(values.workspace));
    return {command,route,root:values.workspace,publicOnly:values.public};
  }
  if(values.id)check(/^[a-f0-9]{32}$/.test(values.id));
  if(values.offer)check(/^[a-f0-9]{64}$/.test(values.offer));
  return {command,route,...(values.id?{id:values.id}:{}),
    ...(values.confirm?{confirmed:true,offer:values.offer}:{})};
}
async function readText(input){
  const chunks=[];
  let size=0;
  for await(const chunk of input){
    size+=chunk.length;check(size<=8192,'overflow');
    chunks.push(chunk);
  }
  return new TextDecoder('utf-8',{fatal:true}).decode(Buffer.concat(chunks));
}
function issue(error){
  const code=error?.kind??error?.message;
  return ['invalid','denied','private','disabled','timeout','transport','connection','unsupported',
    'stale','mismatch','state','integrity','overflow','missing'].includes(code)?code:'unavailable';
}
function write(data){process.stdout.write(JSON.stringify(data)+'\n');}
async function serve(options,create=init=>new Receiver(init)){
  const {catalog,driver}=require('../../adapters/index.cjs');
  const receiver=create({...options,catalog,driver,post:runLink(),emit:write});
  let stopping=false,wake,previous='',delay=0;
  const stop=()=>{stopping=true;wake?.();};
  process.once('SIGINT',stop);process.once('SIGTERM',stop);
  const state=value=>{
    if(value!==previous){write({event:'worker',state:value});previous=value;}
  };
  try{
    while(!stopping){
      try{
        const result=await receiver.tick();
        if(!result)break;
        state(result.ready?'online':'recovery-only');
        delay=result.busy?4500:2500;
      }catch(error){
        const code=issue(error);
        state(code);
        if(['denied','private','disabled','stale','mismatch','invalid','transport','unsupported','state'].includes(code)){
          process.exitCode=1;
          break;
        }
        delay=Math.min(15000,Math.max(2500,delay*2));
      }
      if(!stopping)await new Promise(resolve=>{
        const timer=setTimeout(resolve,delay);
        wake=()=>{clearTimeout(timer);resolve();};
      });
    }
  }finally{
    process.off('SIGINT',stop);process.off('SIGTERM',stop);
    await receiver.stop();
    state('stopped');
  }
}
async function main(args=process.argv.slice(2)){
  let submitted;
  try{
    const options=parse(args);
    const {command,route,id,confirmed,offer}=options;
    if(command==='--help'){process.stdout.write(usage);return;}
    if(command==='new-id'){write({id:randomBytes(16).toString('hex')});return;}
    if(command==='work'){await serve(options);return;}
    if(command==='local'){
      write(await localReceipt({...options,catalog:require('../../adapters/index.cjs').catalog}));
      return;
    }
    const input={op:'run-'+command,...route,...(id?{id}:{})};
    if(command==='submit'){
      input.text=await readText(process.stdin);
      input.offer=offer;
      submitted=id;
    }
    const result=await runAction(input,undefined,()=>confirmed===true);
    if(!result.ok)throw Error(result.error);
    write(result.data);
  }catch(error){
    write({error:issue(error),...(submitted?{id:submitted,next:'get'}:{})});
    process.exitCode=1;
  }
}
module.exports={main,parse,readText,serve};

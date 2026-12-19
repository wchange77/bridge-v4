'use strict';
const {check}=require('../../packages/protocol/index.cjs');
const {Station,codeOf,FRESH,publicOwner}=require('./station.cjs');
const {LocalPort}=require('../vessel/port.cjs');
const {endpoint}=require('./direct.cjs');

function options(argv){
  const [command,...args]=argv;
  if(['describe','--help','list'].includes(command)&&!args.length)return {command};
  check(command==='serve'&&args[0]==='--public'&&[1,3].includes(args.length));
  if(args.length===1)return {command};
  check(['--listen','--connect'].includes(args[1]));
  endpoint(args[2]);
  return {command,[args[1]==='--listen'?'listen':'dial']:args[2]};
}

const write=value=>process.stdout.write(JSON.stringify(value)+'\n');
async function main(argv=process.argv.slice(2)){
  let service,port;
  try{
    const config=options(argv);
    if(config.command==='--help')return write({usage:[
      'node control.cjs describe','node control.cjs list',
      'node control.cjs serve --public [--listen PRIVATE_IP:PORT | --connect PRIVATE_IP:PORT]',
    ]});
    if(config.command==='describe')return write({...require('./manifest.json'),
      version:require('../../adapters/builtins.json').version,freshnessMs:FRESH});
    check(publicOwner(),'private');
    service=new Station(config);
    if(config.command==='list'){
      const {routes}=await service.call({op:'list'});
      return write({routes:routes.map(({route,files,side,busy,offer})=>({route,files,side,busy,available:!!offer}))});
    }
    port=new LocalPort('control',(_,input,current)=>service.call(input,current),codeOf);
    await port.listen();
    write({event:'listening',scope:'public',mode:config.listen?'listen':config.dial?'dial':'relay'});
    await new Promise(resolve=>{
      for(const signal of ['SIGINT','SIGTERM','SIGHUP'])process.once(signal,resolve);
    });
  }catch(error){
    process.exitCode=1;
    write({error:codeOf(error)});
  }finally{
    await Promise.all([service?.close(),port?.close()]);
  }
}
module.exports={main,options};

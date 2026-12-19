'use strict';
const fs=require('node:fs');
const net=require('node:net');
const path=require('node:path');
const {randomBytes}=require('node:crypto');
const {Server}=require('./server.cjs');
const {catalog,driver}=require('../../adapters/index.cjs');
const {privateDirectory}=require('../../packages/session-core/index.cjs');
const {check,fault,Fault,line,errorBody,frames}=require('../../packages/protocol/index.cjs');

function options(args){
  const command=args.shift();
  if(command==='--help'||command==='help')return {command:'help'};
  if(command==='attach'){
    check(args.length===1&&/^[a-f0-9]{24}$/.test(args[0]));
    return {command,endpoint:args[0]};
  }
  check(command==='stdio'||command==='serve');
  const parsed={command,allow:[],allowWrite:false,privateWorkspace:false};
  while(args.length){
    const key=args.shift();
    if(key==='--workspace'&&!parsed.root)parsed.root=args.shift();
    else if(key==='--enable'){
      const source=args.shift();
      check(catalog.some(x=>x.source===source)&&!parsed.allow.includes(source));
      parsed.allow.push(source);
    }else if(key==='--allow-write'&&!parsed.allowWrite)parsed.allowWrite=true;
    else if(key==='--private'&&!parsed.privateWorkspace)parsed.privateWorkspace=true;
    else throw new Fault('invalid');
  }
  check(parsed.root&&path.isAbsolute(parsed.root)&&parsed.allow.length);
  if(parsed.allowWrite)check(parsed.allow.includes('codex'),'denied');
  if(parsed.privateWorkspace)check(command==='stdio','private');
  return parsed;
}
function socketFile(endpoint){
  check(process.platform!=='win32','unsupported');
  const root=privateDirectory(),name='r-'+endpoint+'.sock';
  const file=path.join(root,name);
  if(Buffer.byteLength(file)<103)return file;
  // Only the dedicated serve/attach CLI process changes directory. Both bind
  // and unlink must use the same short relative path for the process lifetime.
  // The validated workspace and all adapter launch directories remain absolute.
  const before=fs.lstatSync(root,{bigint:true});
  process.chdir(root);
  const current=fs.statSync('.',{bigint:true});
  check(before.isDirectory()&&before.dev===current.dev&&before.ino===current.ino&&
    current.uid===BigInt(process.getuid())&&(current.mode&0o077n)===0n,'state');
  return name;
}
function attach(endpoint){
  const file=socketFile(endpoint);
  const stat=fs.lstatSync(file);
  check(stat.isSocket()&&stat.uid===process.getuid(),'denied');
  const socket=net.createConnection(file);
  // A one-shot pipe closes stdin before the service has had time to reply.
  // Keep the attachment until every request, including asynchronous opens,
  // has its reply. Killing the client still detaches immediately.
  let waiting=0,eof=false,failed=false;
  const finish=()=>{if(eof&&!waiting&&!socket.destroyed)socket.end();};
  const fail=error=>{
    if(failed)return;
    failed=true;process.exitCode=1;socket.destroy();
    if(error instanceof Fault&&process.stdout.writable)
      process.stdout.write(line({jsonrpc:'2.0',id:null,error:errorBody(error)}));
  };
  const relay=(from,to,raw)=>{
    if(!to.write(Buffer.concat([raw,Buffer.from('\n')]))){
      from.pause();
      to.once('drain',()=>{if(!failed&&!socket.destroyed)from.resume();});
    }
  };
  socket.once('connect',()=>{
    frames(process.stdin,(_,raw)=>{
      check(waiting<48,'overflow');
      waiting++;
      relay(process.stdin,socket,raw);
    },fail);
    frames(socket,(message,raw)=>{
      // A refused attachment has no matching request. Keep the structured
      // error on stdout and signal failure to the invoking shell as well.
      if(message.id===null&&message.error){
        process.exitCode=1;
        process.stdin.pause();
      }
      if(message.method===undefined&&Object.hasOwn(message,'id')&&waiting)waiting--;
      relay(socket,process.stdout,raw);
      finish();
    },fail,4*1024*1024);
    process.stdin.once('end',()=>{eof=true;finish();});
  });
  socket.once('error',fail);
  socket.once('close',()=>{if(waiting)process.exitCode=1;process.stdin.pause();});
  process.stdout.once('error',fail);
}
function main(argv=process.argv.slice(2)){
  let runtime,listener,stopping=false;
  function exit(){
    if(stopping)return;
    stopping=true;
    listener?.close();
    runtime?.shutdown().catch(()=>{process.exitCode=1;});
  }
  try{
    const config=options(argv);
    if(config.command==='help'){
      process.stdout.write('node runtime.cjs stdio --workspace ABSOLUTE --enable codex [--enable gemini] [--allow-write] [--private]\n'+
        'node runtime.cjs serve --workspace ABSOLUTE --enable codex\nnode runtime.cjs attach ENDPOINT\n');
      return;
    }
    if(config.command==='attach'){attach(config.endpoint);return;}
    if(config.command==='serve')check(process.platform!=='win32','unsupported');
    runtime=new Server({...config,catalog,driver});
    process.once('SIGINT',exit);process.once('SIGTERM',exit);
    if(config.command==='stdio'){
      runtime.connect(process.stdin,process.stdout,{onDetach:exit});return;
    }
    const endpoint=randomBytes(12).toString('hex');
    const file=socketFile(endpoint);
    listener=net.createServer(socket=>{
      socket.on('error',()=>socket.destroy());
      if(!runtime.connect(socket,socket,{persistent:true,onDetach:()=>socket.end()})){
        socket.end(line({jsonrpc:'2.0',id:null,error:errorBody(new Fault('occupied'))}));
      }
    });
    listener.once('error',()=>{process.exitCode=1;exit();});
    listener.listen(file,()=>process.stdout.write(line({endpoint})));
  }catch(error){
    process.stderr.write(fault(error).message+'\n');process.exitCode=1;exit();
  }
}
module.exports={main,options};

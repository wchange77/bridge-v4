'use strict';
// The desktop keeps its existing ACP client. A single boundary owns the
// native child, the current profile and the same lease used by local-runtime.
const {randomUUID}=require('node:crypto');
const {spawn}=require('node:child_process');
const {Journal}=require('../session-core/index.cjs');
const {identity,workspace,verifyBinding,scope}=require('../session-core/identity.cjs');
const {exposure}=require('../permissions/index.cjs');
const {check,frames,digest,line,errorBody,Fault,nativeId,turnOutcome}=require('../protocol/index.cjs');

function desktop(meta,entry,env){
  const owner=identity(meta);
  const visibility=exposure(meta.source);
  const child=spawn(process.execPath,[entry],{shell:false,windowsHide:true,stdio:['pipe','pipe','pipe'],
    env:{...env,...(process.versions.electron?{ELECTRON_RUN_AS_NODE:'1'}:{})}});
  let db,key,native,project,bound,opening,turn,ending=false,closed=false;
  const send=data=>{if(!closed&&process.stdout.writable)process.stdout.write(line(data));};
  const reject=(id,error)=>{if(id!=null)send({jsonrpc:'2.0',id,error:errorBody(error)});};
  function close(){
    if(closed)return;
    closed=true;
    try{db?.close();}catch{process.exitCode=1;}
    process.stdin.pause();
  }
  function stop(code=0){
    if(ending)return;
    ending=true;process.exitCode=code;
    process.stdin.pause();
    child.stdin.end();
    if(child.exitCode===null&&child.signalCode===null){
      setTimeout(()=>child.kill('SIGTERM'),1800).unref();
      setTimeout(()=>child.kill('SIGKILL'),4200).unref();
    }
  }
  function fail(){stop(1);}
  function fromClient(msg,raw){
    if(ending)return;
    try{
      const p=msg.params;
      check(msg.jsonrpc==='2.0');
      if(['session/new','session/load','session/resume'].includes(msg.method)){
        check(msg.id!=null&&!opening&&!key&&!turn,'occupied');
        project=workspace(p?.cwd);
        verifyBinding(meta,owner,project);
        bound=scope(owner,project,visibility.private);
        db??=new Journal();
        const resume=msg.method!=='session/new';
        if(resume){
          const target=nativeId(p.sessionId);
          key=db.claim(owner,project,target,visibility.private,{provisional:true});
          native=target;
        }
        opening={id:msg.id,resume,unpin:resume?null:db.pin(project)};
      }else if(msg.method==='session/prompt'){
        check(msg.id!=null&&key&&!opening&&p?.sessionId===native,'mismatch');
        check(!turn,'occupied');
        verifyBinding(meta,owner,project);
        const requestId=randomUUID();
        db.begin({requestId,bound,kind:'send',key,signature:digest([key,requestId])});
        turn={id:msg.id,requestId};
      }else if(msg.method?.startsWith('session/')&&p?.sessionId!==undefined){
        check(key&&p.sessionId===native,'mismatch');
        if(msg.method!=='session/cancel')verifyBinding(meta,owner,project);
      }else if(!msg.method&&turn){
        // A permission reply may arrive after the selected profile changed.
        try{verifyBinding(meta,owner,project);}
        catch{fail();return;}
      }
      if(!child.stdin.write(Buffer.concat([raw,Buffer.from('\n')]))){
        process.stdin.pause();
        child.stdin.once('drain',()=>{if(!ending)process.stdin.resume();});
      }
    }catch(e){reject(msg.id,e);}
  }
  function fromNative(msg,raw){
    try{
      check(msg.jsonrpc==='2.0');
      if(!msg.method&&opening&&msg.id===opening.id){
        if(msg.error){
          if(key)db.release(key);
          native=undefined;key=undefined;
        }else{
          check(msg.result&&typeof msg.result==='object'&&!Array.isArray(msg.result),'mismatch');
          verifyBinding(meta,owner,project);
          if(opening.resume){
            check(msg.result.sessionId===undefined||msg.result.sessionId===native,'mismatch');
            db.confirm(key);
          }else{
            native=nativeId(msg.result.sessionId);
            key=db.claim(owner,project,native,visibility.private,{fresh:true});
          }
        }
        opening.unpin?.();opening=undefined;
      }else if(!msg.method&&turn&&msg.id===turn.id){
        const status=msg.error?'unknown':turnOutcome(msg.result);
        db.finish(turn.requestId,status);
        turn=undefined;
        if(status==='unknown'&&!msg.error)throw new Fault('unknown');
        if(status==='unknown')stop(1);
      }else if(msg.method==='session/update'&&msg.params?.sessionId!==native){
        return;
      }else if(msg.method==='session/request_permission'){
        if(turn&&msg.params?.sessionId===native)verifyBinding(meta,owner,project);
        if(!turn||msg.params?.sessionId!==native){
          child.stdin.write(line({jsonrpc:'2.0',id:msg.id,result:{outcome:{outcome:'cancelled'}}}));
          return;
        }
      }
      if(!closed&&!process.stdout.write(Buffer.concat([raw,Buffer.from('\n')]))){
        child.stdout.pause();process.stdout.once('drain',()=>child.stdout.resume());
      }
    }catch(e){
      reject(msg.id,e);
      fail();
    }
  }
  const limit=16*1024*1024;
  frames(child.stdout,fromNative,fail,limit);
  frames(process.stdin,fromClient,fail,limit);
  // Vendor stderr can include a login response. Never surface it to a client.
  child.stderr.resume();
  child.stdin.on('error',fail);child.on('error',fail);
  child.once('close',code=>{
    const pending=turn??opening;
    if(!ending||code||pending)process.exitCode=code||1;
    // Electron's utility-process parent port keeps the worker alive even
    // after stdin is paused. Commit the lost turn first, then resolve the
    // pending desktop RPC and explicitly finish the worker after flushing.
    close();
    const final=pending?line({jsonrpc:'2.0',id:pending.id,
      error:errorBody(new Fault(turn?'unknown':'disconnected'))}):'';
    const exit=()=>process.exit(process.exitCode??0);
    if(process.stdout.writable&&!process.stdout.destroyed){
      process.stdout.write(final,exit);
      setTimeout(exit,1200).unref();
    }else exit();
  });
  process.stdin.once('end',()=>stop());
  process.stdout.on('error',fail);
  process.once('SIGINT',()=>stop());process.once('SIGTERM',()=>stop());
  process.once('exit',close);
}
module.exports={desktop};

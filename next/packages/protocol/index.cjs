'use strict';
const {createHash}=require('node:crypto');
const {TextDecoder}=require('node:util');

const VERSION=1;
const METHODS=Object.freeze(['discover','inspectAuth','listModels','capabilities',
  'createSession','resumeSession','listSessions','send','interrupt','approve','diagnostics']);
const MESSAGES=Object.freeze({
  invalid:'请求格式或参数无效。', unsupported:'原生引擎未提供这项能力。',
  unavailable:'本机原生程序或所需能力不可用。', login:'请在原生程序中完成登录后重新检测。',
  disabled:'该适配器未启用或正在停用。', occupied:'原生会话已被占用，请在原进程释放会话。',
  mismatch:'原生会话、项目或配置与原记录不符。', private:'私有环境禁止此操作。',
  denied:'此操作未获授权。', stale:'操作或审批已失效。', conflict:'操作编号已用于其他请求。',
  unknown:'执行结果未确认，请核对原生记录，切勿自动重试。', disconnected:'原生程序已断开。',
  timeout:'原生程序未在时限内答复。', overflow:'请求或响应超过本机运行限制。',
  state:'本机运行记录不可用，请核对当前用户、目录和完整备份。确认结果前请勿重发任务。', missing:'没有对应的本机会话或操作。',
  integrity:'原生插件校验失败。', internal:'本机操作未完成。',
});
class Fault extends Error {
  constructor(kind){
    if(!Object.hasOwn(MESSAGES,kind))kind='internal';
    super(MESSAGES[kind]);
    this.kind=kind;
  }
}
function check(test,kind='invalid'){if(!test)throw new Fault(kind);}
function fault(error){return error instanceof Fault?error:new Fault('internal');}
function errorBody(error){
  const {kind,message}=fault(error);
  // ACP reserves -32000 for a confirmed authentication requirement.
  const code=kind==='invalid'?-32602:kind==='unsupported'?-32601:kind==='login'?-32000:-32603;
  return {code,message,data:{kind}};
}
function object(value){return value!==null&&typeof value==='object'&&!Array.isArray(value);}
function only(value,names){
  check(object(value)&&Object.keys(value).every(key=>names.includes(key)));
  return value;
}
function id(value){
  check(typeof value==='string'&&/^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$/.test(value));
  return value;
}
function nativeId(value){
  check(typeof value==='string'&&/^[A-Za-z0-9][A-Za-z0-9_.-]{0,255}$/.test(value),'mismatch');
  return value;
}
function digest(value){return createHash('sha256').update(JSON.stringify(value)).digest('hex');}
function profileTag(source,root,platform=process.platform){
  return digest([source,platform==='win32'?root.toLowerCase():root]);
}
function sessionKey(device,source,tag,native){
  check(typeof device==='string'&&device.length>0&&/^[0-9a-f]{64}$/.test(tag),'mismatch');
  return 'crush1.'+digest([device,id(source),tag,nativeId(native)]);
}
function checkKey(key){check(typeof key==='string'&&/^crush1\.[a-f0-9]{64}$/.test(key));return key;}
function request(value){
  only(value,['jsonrpc','id','method','params']);
  check(value.jsonrpc==='2.0'&&(Number.isSafeInteger(value.id)||
    (typeof value.id==='string'&&value.id.length>0&&value.id.length<=128)));
  check(typeof value.method==='string'&&value.method.length>0&&value.method.length<=64);
  check(value.params===undefined||object(value.params));
  return value;
}

// Bound individual NDJSON frames in bytes, including chunks split inside UTF-8.
function frames(input,receive,broken,limit=1024*1024){
  const utf8=new TextDecoder('utf-8',{fatal:true});
  let chunks=[],size=0,closed=false;
  function stop(error){
    if(closed)return;
    closed=true;chunks=[];size=0;
    input.off('data',read);input.off('end',end);
    if(error)broken(fault(error));
  }
  function read(data){
    try{
      if(!Buffer.isBuffer(data))data=Buffer.from(data);
      let start=0;
      while(start<data.length&&!closed){
        const eol=data.indexOf(10,start);
        const part=data.subarray(start,eol===-1?data.length:eol);
        size+=part.length;
        check(size<=limit,'overflow');
        if(part.length)chunks.push(part);
        if(eol===-1)break;
        const raw=Buffer.concat(chunks,size);
        chunks=[];size=0;start=eol+1;
        if(!raw.length)continue;
        let obj;
        try{obj=JSON.parse(utf8.decode(raw));}catch{throw new Fault('invalid');}
        check(object(obj));
        receive(obj,raw);
      }
    }catch(error){stop(error);}
  }
  function end(){stop(size?new Fault('invalid'):null);}
  input.on('data',read);input.once('end',end);
  input.once('error',()=>stop(new Fault('disconnected')));
  return ()=>stop(null);
}
// A request to stop and a transport receipt are not terminal events.
function turnOutcome(result){
  if(result?.stopReason==='cancelled')return 'cancelled';
  return ['end_turn','max_tokens','max_turn_requests','refusal'].includes(result?.stopReason)?'done':'unknown';
}
function line(value){return JSON.stringify(value)+'\n';}
module.exports={VERSION,METHODS,Fault,check,fault,errorBody,object,only,id,nativeId,digest,profileTag,sessionKey,checkKey,request,frames,line,turnOutcome};

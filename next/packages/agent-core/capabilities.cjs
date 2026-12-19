'use strict';
const {object,check}=require('../protocol/index.cjs');
const safeName=value=>typeof value==='string'&&value.trim()===value&&value.length>0&&value.length<=180&&
  !/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/u.test(value);
const proof=new Set(['signed-in','session-confirmed','desktop-models']);
const known=new Set([...proof,'sign-in-required','not-installed','profile-unavailable','protocol-ready',
  'protocol-unconfirmed','login-unconfirmed','network-blocked','desktop-only','unavailable','unconfirmed']);
const supported=new Set(['thread/resume','session/resume','session/load']);

function capabilities(meta,report){
  check(object(report)&&report.id===meta.id,'integrity');
  const reason=known.has(report.reason)?report.reason:'unconfirmed';
  const auth=reason==='sign-in-required'?'required':proof.has(reason)&&report.available===true?'confirmed':'unconfirmed';
  const available=report.available===true&&auth!=='required'&&
    !['not-installed','profile-unavailable','network-blocked','protocol-unconfirmed','desktop-only'].includes(reason);
  const native=meta.transport==='app-server'||meta.transport==='acp'||meta.transport==='native-cli';
  const resume=available&&supported.has(report.resumeMethod)&&
    (meta.source==='zcode'?report.resumeMethod==='session/resume':
      meta.transport==='app-server'?report.resumeMethod==='thread/resume':
      meta.transport==='acp'&&report.resumeMethod!=='thread/resume')?report.resumeMethod:null;
  const models=[];
  for(const row of Array.isArray(report.models)?report.models.slice(0,500):[]){
    if(!safeName(row?.id)||models.some(m=>m.id===row.id))continue;
    const model={id:row.id,name:safeName(row.name)?row.name:row.id};
    if(safeName(row.group))model.group=row.group;
    models.push(model);
  }
  return {
    source:meta.source,transport:meta.transport,installed:reason!=='not-installed'&&reason!=='desktop-only',
    version:typeof report.version==='string'&&/^\d+\.\d+\.\d+[-.\w]*$/.test(report.version)?report.version:null,
    auth,reason,models,available,
    capabilities:{create:available&&native,resume:resume||(available&&meta.transport==='native-cli'&&auth==='confirmed'?'--resume':null),
      list:'local-bindings',send:available&&native,interrupt:available&&native,approval:available&&meta.source==='codex',
      workspaceWrite:available&&meta.source==='codex',modelSelection:available&&meta.source==='codex'&&models.length>0,
      skills:'unverified',hooks:'unverified',mcp:'unverified',subagents:'unverified'},
  };
}
function negotiated(method,init){
  const caps=init?.agentCapabilities;
  if((method==='thread/resume'||method==='session/resume')&&object(caps?.sessionCapabilities?.resume))return 'session/resume';
  if(method==='session/load'&&caps?.loadSession===true)return 'session/load';
  return null;
}
module.exports={capabilities,negotiated,safeName};

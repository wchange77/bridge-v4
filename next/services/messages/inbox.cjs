'use strict';
const {randomBytes}=require('node:crypto');
const {only,check}=require('../../packages/protocol/index.cjs');
const {channels,validHash,nonce}=require('./room.cjs');
const {Ledger}=require('./ledger.cjs');
const {roles,codeOf}=require('./gateway.cjs');
const labels={queued:'排队中',preparing:'准备中',running:'执行中',done:'已完成',unknown:'待执行端核对',
  cancelled:'已撤回',rejected:'未受理',expired:'已过期',unconfirmed:'待核对，请勿重复发送'};
const supported=Object.freeze(channels.filter(name=>!['mobile','desktop'].includes(name)));
function plain(text){
  const chars=Array.from(text);
  return chars.slice(0,700).join('').replaceAll('@','＠').replaceAll('<','＜')
    .replaceAll('>','＞').replace(/https?:\/\//gi,'链接 ').replaceAll(String.fromCharCode(96),'ˋ')+
    (chars.length>700?'\n内容较长，请在已配对设备阅读。':'');
}
function hint(error){
  switch(codeOf(error)){
    case 'occupied':return '请等待当前任务结束。';
    case 'unknown':return '上次结果不明，请先在执行端核对。';
    case 'stale':case 'conflict':return '确认已失效或消息编号冲突。请先查询原回执。';
    case 'private':return '仅允许公开项目内容。';
    case 'invalid':return '请核对命令和消息长度。';
    case 'denied':return '未获授权或回执不可用。';
    default:return '服务暂时不可用。请先查询原编号，避免重复提交。';
  }
}

class Inbox{
  #room;
  #gateway;
  #allowed;
  #waiting=new Map();
  #approved=new Map();
  #unpaired=new Map();
  #ledger;
  constructor(gateway,room,allowed){
    this.#gateway=gateway;this.#room=room;
    check(Array.isArray(allowed)&&allowed.length>0&&allowed.every(c=>supported.includes(c)));
    this.#allowed=new Set(allowed);
    this.#ledger=new Ledger();
  }
  #prune(){
    const now=Date.now();
    for(const [key,until] of this.#unpaired)if(now>=until)this.#unpaired.delete(key);
    for(const [code,row] of this.#waiting)if(now<row.created||now>=row.created+120000)this.#waiting.delete(code);
    for(const [actor,row] of this.#approved)if(now<row.lease.created||now>=row.lease.until)this.#approved.delete(actor);
  }
  list(){
    this.#prune();
    return [...this.#approved.values()].map(({id,lease,kind})=>({id,kind,via:lease.via,role:lease.role,until:lease.until}));
  }
  allow(code,role='view'){
    this.#prune();
    const proposal=this.#waiting.get(code);
    check(proposal&&roles.includes(role)&&!this.#approved.has(proposal.actor),'denied');
    this.#waiting.delete(code);
    const {actor,via,kind}=proposal;
    const id=nonce().slice(0,12);
    const lease=this.#gateway.grant({actor,via,role});
    this.#approved.set(actor,{id,kind,lease});
    return {id,kind,via,role};
  }
  async revoke(id){
    for(const [actor,row] of this.#approved){
      if(row.id!==id)continue;
      this.#approved.delete(actor);
      return this.#gateway.revoke(row.lease);
    }
    check(false,'missing');
  }
  #pair(via,kind,actor){
    if(this.#approved.has(actor))return '已配对。发送 /crush status 查看授权。';
    check(this.#waiting.size<32,'overflow');
    for(const [key,row] of this.#waiting)if(row.actor===actor)this.#waiting.delete(key);
    const code=randomBytes(8).toString('hex');
    this.#waiting.set(code,{actor,kind,via,created:Date.now()});
    return '请在发起设备的消息服务中核对本次私聊，并输入授权命令。配对码 2 分钟有效。\n'+code;
  }
  async receive(kind,input,current){
    check(kind==='im'||kind==='plugin','denied');
    only(input,['via','principal','event','text']);
    const {via,principal,event}=input;
    check(this.#allowed.has(via)&&validHash(principal)&&validHash(event)&&typeof input.text==='string'&&
      input.text.isWellFormed()&&Buffer.byteLength(input.text)<=8192,'denied');
    check(current(),'stale');
    this.#room.current();
    this.#prune();
    const text=input.text.trim();
    check(/^\/crush(?:\s|$)/.test(text));
    const actor=this.#room.tag('im',kind,via,principal);
    const slot=this.#room.tag('im-delivery',actor,event);
    if(this.#unpaired.has(slot))return {duplicate:true};
    if(!this.#approved.has(actor)){
      check(this.#unpaired.size<128,'overflow');
      this.#unpaired.set(slot,Date.now()+120000);
      if(text!=='/crush pair')return {reply:'请先在私聊中发送 /crush pair，并在发起设备核对授权。'};
    }
    // An IM redelivery is not evidence of a lost outbound reply.
    if(!this.#ledger.reserveReply(slot,this.#room.tag('im-body',text)))return {duplicate:true};
    if(text==='/crush pair')return {reply:this.#pair(via,kind,actor)};
    const row=this.#approved.get(actor);
    check(row,'denied');
    const live=()=>current()&&this.#approved.get(actor)===row;
    try{
      const reply=await this.#command(row,text,event,live);
      check(live(),'denied');
      this.#gateway.assert(row.lease);
      return {reply};
    }catch(error){
      check(live(),'denied');
      return {reply:hint(error)};
    }
  }
  async #command({lease},text,event,current){
    const call=p=>this.#gateway.call(lease,p,current);
    const get=text.match(/^\/crush (status|result|cancel) ([0-9a-f]{32})$/);
    if(get){
      const [,mode,id]=get;
      const record=await call({op:mode==='cancel'?'cancel':'get',id});
      const response=mode==='result'&&record.answer&&this.#ledger.sent(id,lease.actor,this.#gateway.epochFor(lease))
        ?'\n执行端回复\n'+plain(record.answer):'';
      return labels[record.status]+'\n'+id+response;
    }
    const ask=text.match(/^\/crush ask(\+)?\s+([\s\S]+)$/);
    if(ask){
      const draft=await call({op:'preview',text:ask[2],reply:!!ask[1],event});
      if(!draft.ticket)return labels[draft.status]+'\n'+draft.id;
      const {project,repo,to,source}=draft.state;
      const summary=Array.from(ask[2].replace(/\s+/gu,' ').trim());
      const excerpt=plain(summary.slice(0,120).join('')).replaceAll('/','／')+(summary.length>120?'…':'');
      return ['核对公开项目 '+project+' / '+repo,'执行端 '+to+' · '+source,
        '消息摘要「'+excerpt+'」',
        '使用执行端的模型额度。'+(draft.reply?'申请同步本轮回复。':'回复留在执行端。'),
        '如同意，请在 2 分钟内原样发送','/crush confirm '+draft.id+' '+draft.ticket].join('\n');
    }
    const confirm=text.match(/^\/crush confirm ([0-9a-f]{32}) ([0-9a-f]{32})$/);
    if(confirm){
      const record=await call({op:'confirm',id:confirm[1],ticket:confirm[2]});
      return labels[record.status]+'。请用原编号查询。\n/crush result '+record.id;
    }
    const state=await call({op:'state'});
    return [state.project+' / '+state.repo+' · '+state.to+' · '+state.source,
      (state.online?'执行端在线':'执行端离线')+' · '+({view:'查看状态',read:'阅读授权',send:'可确认发送'})[state.role],
      ...(state.hold?[labels[state.hold.status]+'\n/crush status '+state.hold.id]:[]),
      ...(state.role==='send'?['/crush ask 公开问题','/crush ask+ 公开问题（请求同步回复）']:[]),
      '/crush status 消息编号'].join('\n');
  }
  close(){this.#waiting.clear();this.#unpaired.clear();this.#approved.clear();this.#ledger.close();}
}
module.exports={Inbox,supported};

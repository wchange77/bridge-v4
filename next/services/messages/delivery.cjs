'use strict';
const {check,only,digest}=require('../../packages/protocol/index.cjs');
const {Ledger}=require('./ledger.cjs');

// Only an explicit, confirmed request in the desktop conversation may
// select this reply. The peer cannot supply a path, a command, or a ref.
const workspaceRequest='请接续原机公开项目。本轮只回复「已接续」，不要调用工具或猜测项目状态。已授权的执行端会单独核对 Git 并提供摘要。';
function overview(project,binding){
  if(!project)return '执行端没有开启项目摘要。请在公开项目接收端核对共享设置。';
  try{
    check(binding&&project.base.root===binding.root&&project.base.project===binding.project,'mismatch');
    const state=project.localOverview();
    const branch=state.branch===null?'分离 HEAD':state.branch;
    check(branch.length<=200&&!/[\\\s]/u.test(state.branch??''),'denied');
    const tracking=state.ahead===null?'':(' · 领先 '+state.ahead+' · 落后 '+state.behind);
    return ['原机 Git 摘要','分支 '+branch+tracking,'提交 '+state.head,
      '已改 '+state.changed+' · 未跟踪 '+state.untracked,
      '项目交接 '+(state.handoff?'有':'未检测到')+' · 决策记录 '+(state.decisions?'有':'未检测到')].join('\n');
  }catch{return '执行端无法核对公开项目，请在原机检查目录、权限和 Git 状态。';}
}

class Delivery{
  #room;
  #ledger;
  #share;
  #active;
  #project;
  constructor(room,share=false,project){
    check(!project||share===true&&room.route.source==='codex','denied');
    this.#project=project;
    this.#room=room;
    this.#ledger=new Ledger();
    this.#share=share===true;
    this.stream=room.stream;
    this.route=room.route;
    Object.freeze(this);
  }
  current(){this.#room.current();}
  accept(id,offer,input){
    this.current();
    only(input,['stream','epoch','previous','copy','proof']);
    check(input.stream===this.stream,'mismatch');
    const ctx={...input,id};
    const data=this.#room.openMessage(ctx);
    check(input.proof===digest(['crush-letter-v1',id,input.epoch,this.stream,input.previous,offer,data.text,input.copy]),
      'integrity');
    this.#ledger.claim(id,this.stream,input.epoch,input.previous);
    const workspace=data.via==='desktop'&&data.text===workspaceRequest&&this.route.source==='codex';
    this.#active={ctx,share:data.reply&&this.#share,workspace,data:'',size:0};
    return {previous:input.previous,text:data.text};
  }
  collect(event){
    const job=this.#active;
    if(!job?.share||job.workspace||event.type!=='message'||typeof event.text!=='string')return;
    job.size+=Buffer.byteLength(event.text);
    if(job.size>8192){job.share=false;job.data='';return;}
    job.data+=event.text;
  }
  complete(id,binding){
    const job=this.#active;
    if(!job?.share||job.ctx.id!==id)return;
    this.current();
    if(job.workspace){
      job.data=overview(this.#project,binding);
      this.current();
    }
    if(!job.data.trim())return;
    let answer;
    try{answer=this.#room.sealAnswer(job.ctx,job.data);}
    catch{return;}
    this.#ledger.save(id,this.stream,job.ctx.epoch,answer);
  }
  reset(){this.#active=undefined;}
  answer(id){
    this.current();
    return this.#share?this.#ledger.answer(id,this.stream):null;
  }
  close(){this.reset();this.#ledger.close();}
}
module.exports={Delivery,workspaceRequest};

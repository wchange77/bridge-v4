'use strict';
const {performance}=require('node:perf_hooks');
const {check,only,digest,Fault}=require('../../packages/protocol/index.cjs');
const {identity}=require('../../packages/session-core/identity.cjs');
const {Project,publicUser}=require('./project.cjs');
const {nonce,ownId,hash,goal,label,bridgeIssue}=require('./contract.cjs');
const {Book}=require('./store.cjs');
const verification=require('./verification.cjs');
const native=require('./native.cjs');
const remote=require('./remote.cjs');
const plan=require('./plan.cjs');
const commands=require('./commands.cjs');
const {Scheduler,hold}=require('./scheduler.cjs');

function revision(run){
  return {id:run.id,revision:run.revision,head:run.head,state:plan.phase(run),
    updated:run.updated,steps:run.tasks.length,previous:run.previous??null};
}
class Lead{
  #book;
  #scheduler;
  #options;
  #pending=new Map();
  #closed=false;
  #closing;
  #probes;
  constructor({root,project,repo,publicOnly,allow,tests,allowEdits=false,reviewDiff=false,catalog,driver,post,external,automatic,active=()=>true}){
    publicUser();
    check(publicOnly===true&&typeof allowEdits==='boolean'&&Array.isArray(allow)&&
      allow.every(source=>['codex','claude'].includes(source))&&new Set(allow).size===allow.length&&
      (allow.length||post)&&(!allowEdits||allow.includes('codex')),'denied');
    check(!allow.includes('claude')||reviewDiff===true,'denied');
    check(typeof active==='function'&&(post===undefined||typeof post==='function'));
    const owners=allow.map(source=>{
      const meta=catalog.find(m=>m.source===source);check(meta,'disabled');return identity(meta);
    });
    this.#options={projectName:label(project),repo:label(repo),project:new Project(root,owners),
      catalog,driver,allow:allow.slice(),tests:verification.configure(root,tests),allowEdits,post,external,automatic,active};
    this.#book=new Book(digest(['workflow-lead-v1',this.#options.project.base.project,project,repo]));
    try{this.#scheduler=new Scheduler(this.#book,this.#options);}
    catch(e){this.#book.close();throw e;}
  }
  #enabled(current){
    check(!this.#closed&&this.#options.active()===true&&typeof current==='function'&&current()===true,'denied');
    publicUser();
  }
  #describe(){
    const {projectName,repo,allowEdits,post}=this.#options;
    return {schema:'crush.workflow/1',project:projectName,repo,edits:allowEdits,vessel:!!post};
  }
  async #targets(){
    if(this.#probes)return this.#probes;
    const {projectName,repo,post,allow,external}=this.#options;
    this.#probes=(async()=>{
      let issue;
      const [local,peers,extra]=await Promise.all([
        Promise.all(allow.map(source=>native.discover(this.#options,source))),
        post?remote.peers(post,projectName,repo).catch(e=>{issue=bridgeIssue(e);return [];}):[],
        external?external.inspect().catch(e=>({id:'orca-review',source:'orca',device:'local',
          external:true,write:false,local:false,ready:false,issue:bridgeIssue(e)})):null,
      ]);
      return {targets:[...local,...peers,...(extra?[extra]:[])],issue};
    })().finally(()=>{this.#probes=undefined;});
    return this.#probes;
  }
  async #discover(input,current){
    only(input,['op','text','mode']);
    const {mode='single',text=''}=input;
    check(['single','independent','cross'].includes(mode));
    if(text!=='')goal(text);
    const {project}=this.#options;
    project.check();
    const {targets,issue}=await this.#targets();
    this.#enabled(current);
    return {...this.#describe(),...project.inspect(),targets:targets.map(plan.actor),
      recommended:plan.recommend(targets,text,mode),...(issue?{issue}:{})};
  }
  #status(id){
    const {project}=this.#options;
    project.check();
    const latest=this.#scheduler.validate(this.#book.latest());
    const run=id?this.#book.read(ownId(id)):latest;
    return {...this.#describe(),latest:commands.cursor(latest),run:run?plan.present(run):null,
      tree:run?project.protection(run):null,history:this.#book.history().map(revision),
      ...(this.#scheduler.issue?{issue:this.#scheduler.issue}:{})};
  }
  #prune(){
    for(const [key,item] of this.#pending)
      if(item.expires<=Date.now()||item.until<=performance.now())this.#pending.delete(key);
  }
  async #prepare(input,current){
    const latest=this.#book.latest();
    commands.validate(input,latest);
    const {action}=input;
    if(commands.needsHosts.has(action))this.#options.project.check();
    const {targets}=commands.needsHosts.has(action)?await this.#targets():{targets:[]};
    this.#enabled(current);
    commands.compare(this.#book.latest(),input.expected);
    const draft=commands.propose(input,latest,targets,this.#options.project);
    this.#prune();
    check(this.#pending.size<8,'overflow');
    const token=nonce(),expires=Date.now()+90000;
    const signature=digest(['workflow-confirm-v1',token,expires,action,input.expected,draft]);
    this.#pending.set(token,{draft,action,signature,expected:commands.cursor(latest),expires,until:performance.now()+90000});
    return {...this.#describe(),token,hash:signature,expires,action,
      ...(input.task?{task:input.task}:{}),plan:plan.present(draft)};
  }
  #confirm(input,current){
    only(input,['op','token','hash']);
    this.#prune();
    const item=this.#pending.get(ownId(input.token));
    check(item&&item.signature===hash(input.hash),'stale');
    this.#pending.delete(input.token);
    if(input.op==='cancel')return {cancelled:true};
    const latest=this.#book.latest();
    const {action,draft,expected}=item;
    commands.compare(latest,expected);
    commands.verify(action,draft,this.#options.project);
    this.#enabled(current);
    check(item.expires>Date.now()&&item.until>performance.now(),'stale');
    if(commands.creates.includes(action))
      this.#book.create(draft,input.token,item.signature,latest);
    else this.#book.change(latest.id,latest.revision,r=>Object.assign(r,draft));
    this.#pending.clear();
    if(action==='stop')this.#scheduler.tick(true);
    else this.#scheduler.wake();
    return this.#status();
  }
  async handle(input,current){
    this.#enabled(current);
    switch(input?.op){
      case 'discover':return this.#discover(input,current);
      case 'status':
        only(input,['op','id']);
        return this.#status(input.id===undefined?undefined:ownId(input.id));
      case 'prepare':return this.#prepare(input,current);
      case 'confirm':case 'cancel':return this.#confirm(input,current);
      case 'pause':case 'reconcile':{
        only(input,['op','expected']);
        const latest=this.#book.latest();
        check(latest,'missing');
        commands.compare(latest,input.expected);
        if(input.op==='pause'){
          check(!latest.paused&&!latest.stopped&&!latest.obsolete&&
            ['running','unknown','gate','commit','manual'].includes(plan.phase(latest)),'stale');
          this.#book.change(latest.id,latest.revision,r=>hold(r,'paused'));
          this.#pending.clear();
        }else{
          check(plan.live(latest)&&!latest.parked,'stale');
          this.#scheduler.tick(true);
        }
        return this.#status();
      }
      default:throw new Fault('unsupported');
    }
  }
  start(){check(!this.#closed,'disabled');this.#scheduler.wake();}
  tick(force=false){check(!this.#closed,'disabled');this.#scheduler.tick(force);}
  idle(){return this.#scheduler.idle();}
  close(){
    if(!this.#closing){
      this.#closed=true;
      this.#pending.clear();
      this.#closing=(async()=>{
        try{await this.#scheduler.close();await this.#probes;}
        finally{this.#book.close();}
      })();
    }
    return this.#closing;
  }
}
module.exports={Lead};

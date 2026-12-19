'use strict';
const {performance}=require('node:perf_hooks');
const {check,digest}=require('../../packages/protocol/index.cjs');
const {bridgeIssue}=require('./contract.cjs');
const plan=require('./plan.cjs');
const native=require('./native.cjs');
const remote=require('./remote.cjs');

function sameTarget(a,b){
  return a?.id===b.id&&a.ready&&a.offer===b.offer&&a.actor===b.actor&&digest(a.route??null)===digest(b.route??null);
}
function suspended(run){
  return run.paused||run.stopped||run.obsolete||plan.phase(run)!=='running';
}
function hold(run,kind){
  run.paused=true;
  plan.event(run,kind);
}
function delay(failures){
  return Math.min(30000,1500*2**Math.min(failures,5));
}

// The only place that starts a turn. There is no timer for a finished graph
// and a reconnect can only enter lookup(), never launch().
class Scheduler{
  #book;
  #options;
  #project;
  #jobs=new Map();
  #recheck=new Map();
  #watching;
  #timer;
  #closing=false;
  #auto;
  #issue;
  constructor(book,options){
    this.#book=book;
    this.#options=options;
    this.#project=options.project;
    this.#auto=options.automatic!==false;
    const run=book.latest();
    if(!run||run.parked)return;
    if(!run.paused&&!run.stopped&&(plan.phase(run)==='running'||plan.live(run)))
      book.change(run.id,run.revision,r=>hold(r,'restart'));
  }
  get issue(){return this.#issue;}
  #schedule(ms){
    if(!this.#auto||this.#closing)return;
    clearTimeout(this.#timer);
    this.#timer=setTimeout(()=>{
      try{this.tick();}
      catch(e){this.#issue=bridgeIssue(e);}
    },ms);
    this.#timer.unref();
  }
  wake(){this.#schedule(0);}
  #record(ref,next){
    const {run,id,dispatch}=ref;
    const row=this.#book.read(run);
    const task=plan.current(row,id,dispatch),a=plan.last(task);
    if(task.status===next.status&&a.issue===next.issue&&(!next.external||a.external)&&(!next.started||a.started)&&
      (!next.acknowledged||a.acknowledged))return;
    this.#book.change(run,undefined,r=>plan.record(r,id,dispatch,next));
  }
  #check(ref,step){
    const run=this.#book.read(ref.run);
    const task=plan.current(run,ref.id,ref.dispatch);
    if(step!=='complete'){
      check(!this.#closing&&this.#options.active()===true&&!suspended(run),'denied');
      this.#project.verify(run);
    }else if(task.role==='edit')this.#project.current(run);
    else this.#project.verify(run);
    if(step==='start')this.#record(ref,{status:'running',started:true});
  }
  #context(ref,run,task){
    const workspace=this.#project.current(run).project;
    if(task.role==='edit')check(run.tree&&workspace.project===run.tree.project,'denied');
    return {options:this.#options,book:this.#book,workspace,attempt:plan.last(task),
      spec:plan.specFor(run,task),text:run.text,guard:step=>this.#check(ref,step)};
  }
  async #launch(ref){
    const {post,projectName,repo}=this.#options;
    let sent=false;
    try{
      check(!this.#closing&&this.#options.active()===true,'disabled');
      let run=this.#book.read(ref.run);
      let task=plan.current(run,ref.id,ref.dispatch);
      if(task.role==='edit'&&!run.tree){
        this.#check(ref,'opening');
        const {project}=this.#project.create(run.id,run.head);
        run=this.#book.change(run.id,run.revision,r=>{
          r.tree={id:r.id,project:project.project};
          plan.event(r,'worktree',plan.first(r));
        });
        task=plan.current(run,ref.id,ref.dispatch);
      }
      const a=plan.last(task);
      if(a.target.external){
        const adapter=this.#options.external;
        check(adapter,'disabled');
        return await adapter.launch(a.target,a.id,plan.specFor(run,task),step=>{
          this.#check(ref,step);
          if(step==='start')sent=true;
        });
      }
      if(a.target.local)return await native.execute(this.#context(ref,run,task));
      // The worker that was approved must still be the one advertising the
      // capability. Do not silently reassign to a newly logged-in profile.
      const fresh=(await remote.peers(post,projectName,repo)).find(t=>t.id===a.target.id);
      check(sameTarget(fresh,a.target),'stale');
      this.#check(ref,'sending');
      this.#record(ref,{status:'sending'});
      sent=true;
      const receipt=await remote.submit(post,a.target,a.id,plan.specFor(run,task),run.text);
      if(receipt.status==='queued')return {status:'queued',acknowledged:true};
      return await remote.query(post,a.target,a.id,plan.specFor(run,task));
    }catch(error){
      const latest=plan.current(this.#book.read(ref.run),ref.id,ref.dispatch);
      return {status:sent||plan.last(latest).started?'unknown':'rejected',issue:bridgeIssue(error)};
    }
  }
  async #lookup(ref){
    check(!this.#closing&&this.#options.active()===true,'disabled');
    const run=this.#book.read(ref.run);
    const task=plan.current(run,ref.id,ref.dispatch),a=plan.last(task);
    if(a.status==='reserved')return {status:'rejected',issue:'stale'};
    if(a.target.external){
      check(this.#options.external,'disabled');
      return this.#options.external.lookup(a,plan.specFor(run,task));
    }
    if(a.target.local)return native.recover(this.#context(ref,run,task));
    const {post}=this.#options;
    check(post,'disabled');
    if((run.stopped||run.obsolete)&&!a.started){
      // The server atomically rejects cancellation after a worker has started.
      await remote.cancel(post,a.target,a.id).catch(()=>{});
    }
    return remote.query(post,a.target,a.id,plan.specFor(run,task));
  }
  #track(ref,launch){
    const {dispatch}=ref;
    if(this.#jobs.has(dispatch))return;
    const job=Promise.resolve().then(()=>launch?this.#launch(ref):this.#lookup(ref))
      .then(result=>{
        this.#record(ref,result);
        const repeat=plan.open.has(result.status);
        if(!repeat)this.#recheck.delete(dispatch);
        else if(result.status==='unknown')this.#backoff(ref,result.issue);
        else this.#recheck.set(dispatch,{at:performance.now()+delay(0),failures:0});
      }).catch(error=>{
        // Invalid proof, a missing response and a transport failure all
        // withhold approval. Original attempt identity remains queryable.
        const issue=bridgeIssue(error);
        try{
          this.#record(ref,{status:'unknown',issue});
          this.#backoff(ref,issue);
        }catch(e){this.#issue=bridgeIssue(e);}
      }).finally(()=>{
        this.#jobs.delete(dispatch);
        this.wake();
      });
    this.#jobs.set(dispatch,job);
  }
  #backoff(ref,issue){
    const failures=(this.#recheck.get(ref.dispatch)?.failures??0)+1;
    const retry=['timeout','connection','unavailable'].includes(issue)&&failures<=6;
    this.#recheck.set(ref.dispatch,{at:retry?performance.now()+delay(failures):Infinity,failures});
  }
  #invalidate(run){
    if(run.obsolete||run.parked||run.stopped)return run;
    const primary=plan.first(run);
    try{
      if(primary.role==='edit'&&run.tree&&['reserved','running','unknown','commit','changes','blocked'].includes(primary.status))
        this.#project.current(run);
      else this.#project.verify(run);
      return run;
    }catch{
      return this.#book.change(run.id,run.revision,r=>{
        r.obsolete=true;
        plan.event(r,'stale');
      });
    }
  }
  validate(run){
    return run?this.#invalidate(run):null;
  }
  tick(force=false){
    if(this.#closing)return;
    clearTimeout(this.#timer);
    let run=this.#book.latest();
    if(this.#watching!==run?.id||run?.parked){
      this.#recheck.clear();
      this.#watching=run?.id;
    }
    if(!run||run.parked)return;
    if(this.#options.active()!==true){
      this.#issue='disabled';
      if(!run.paused&&!run.stopped&&plan.phase(run)==='running')
        this.#book.change(run.id,run.revision,r=>hold(r,'suspended'));
      return;
    }
    this.#issue=undefined;
    const ready=plan.ready(run);
    if(ready.length)run=this.#invalidate(run);
    for(const task of plan.ready(run)){
      let a;
      run=this.#book.change(run.id,run.revision,r=>{a=plan.reserve(r,task.id);});
      this.#track({run:run.id,id:task.id,dispatch:a.id},true);
    }
    let wait=Infinity;
    for(const t of run.tasks){
      if(!plan.open.has(t.status))continue;
      const dispatch=plan.last(t).id;
      if(this.#jobs.has(dispatch))continue;
      const ms=(this.#recheck.get(dispatch)?.at??0)-performance.now();
      if(force||ms<=0)this.#track({run:run.id,id:t.id,dispatch},false);
      else wait=Math.min(wait,ms);
    }
    if(Number.isFinite(wait))this.#schedule(Math.ceil(wait));
  }
  async idle(){await Promise.all([...this.#jobs.values()]);}
  async close(){
    this.#closing=true;
    clearTimeout(this.#timer);
    const run=this.#book.latest();
    if(run&&!run.paused&&!run.stopped&&(plan.phase(run)==='running'||plan.live(run)))
      this.#book.change(run.id,run.revision,r=>hold(r,'suspended'));
    await this.idle();
    this.#recheck.clear();
  }
}
module.exports={Scheduler,delay,hold};

'use strict';
const {LedgerDatabase}=require('../../packages/session-core/ledger.cjs');
const {check,digest}=require('../../packages/protocol/index.cjs');
const {nonce,ownId,hash}=require('./contract.cjs');

const SCHEMA=[
  'CREATE TABLE flow_lead (scope TEXT PRIMARY KEY, pid INTEGER NOT NULL, owner TEXT NOT NULL)',
  'CREATE TABLE flow_run (id TEXT PRIMARY KEY, scope TEXT NOT NULL, request TEXT NOT NULL, signature TEXT NOT NULL, revision INTEGER NOT NULL, body TEXT NOT NULL, UNIQUE(scope,request))',
  'CREATE INDEX by_lead ON flow_run(scope)',
  'CREATE TABLE flow_session (session TEXT PRIMARY KEY, dispatch TEXT UNIQUE NOT NULL)',
  'CREATE TABLE flow_evidence (dispatch TEXT PRIMARY KEY, binding TEXT NOT NULL, evidence TEXT NOT NULL)',
];
function absent(pid){
  if(!Number.isSafeInteger(pid)||pid<1)return false;
  try{process.kill(pid,0);return false;}catch(e){return e.code==='ESRCH';}
}
function decode(row){
  if(!row)return null;
  const run=JSON.parse(row.body);
  check(run.id===row.id&&run.revision===row.revision&&run.schema===1,'state');
  return run;
}
function data(run){
  const s=JSON.stringify(run);
  check(Buffer.byteLength(s)<=192*1024,'overflow');
  return s;
}
// Every operation that changes ownership is fenced by the coordinator nonce.
// A timeout or a second window cannot take work from a live process.
class Book{
  #db;
  #scope;
  #owner=nonce();
  #lead;
  constructor(scope,lead=true){
    this.#scope=hash(scope);
    this.#db=new LedgerDatabase('workflows',SCHEMA);
    this.#lead=lead;
    if(lead){
      try{
        this.#atomic(()=>{
          const previous=this.#sql('SELECT pid FROM flow_lead WHERE scope=?').get(scope);
          check(!previous||absent(previous.pid),'occupied');
          this.#sql('INSERT OR REPLACE INTO flow_lead VALUES (?,?,?)').run(scope,process.pid,this.#owner);
        },false);
      }catch(e){this.#db.close();throw e;}
    }
  }
  #sql(query){return this.#db.prepare(query);}
  #atomic(fn,fence=true){
    return this.#db.transaction(()=>{
      if(fence)check(this.#lead&&this.#sql('SELECT owner FROM flow_lead WHERE scope=?').get(this.#scope)?.owner===this.#owner,'occupied');
      return fn();
    });
  }
  latest(){
    return this.#db.read(()=>{
      check(this.#lead,'denied');
      return decode(this.#sql('SELECT * FROM flow_run WHERE scope=? ORDER BY rowid DESC LIMIT 1').get(this.#scope));
    });
  }
  read(id){
    return this.#db.read(()=>{
      check(this.#lead,'denied');
      const run=decode(this.#sql('SELECT * FROM flow_run WHERE scope=? AND id=?').get(this.#scope,ownId(id)));
      check(run,'missing');
      return run;
    });
  }
  history(){
    return this.#db.read(()=>{
      check(this.#lead,'denied');
      return this.#sql('SELECT * FROM flow_run WHERE scope=? ORDER BY rowid DESC LIMIT 20').all(this.#scope).map(decode);
    });
  }
  create(run,request,signature,previous){
    return this.#atomic(()=>{
      const past=this.#sql('SELECT * FROM flow_run WHERE scope=? AND request=?').get(this.#scope,ownId(request));
      if(past){
        check(past.signature===signature,'conflict');
        return {run:decode(past),duplicate:true};
      }
      const latest=this.latest();
      check((latest?.id??null)===(previous?.id??null)&&latest?.revision===previous?.revision,'stale');
      check(run.schema===1&&run.revision===1,'state');
      if(run.supersedes&&latest&&!latest.stopped){
        latest.stopped=true;
        latest.revision++;
        latest.updated=Date.now();
        latest.events.push({kind:'superseded',at:latest.updated});
        check(this.#sql('UPDATE flow_run SET revision=?,body=? WHERE id=? AND scope=? AND revision=?')
          .run(latest.revision,data(latest),latest.id,this.#scope,previous.revision).changes===1,'stale');
      }
      this.#sql('INSERT INTO flow_run VALUES(?,?,?,?,?,?)')
        .run(ownId(run.id),this.#scope,request,hash(signature),run.revision,data(run));
      return {run,duplicate:false};
    });
  }
  change(id,revision,update){
    return this.#atomic(()=>{
      const run=this.read(id);
      check(run.id===this.latest()?.id&&(revision===undefined||revision===run.revision),'stale');
      const old=run.revision;
      update(run);
      run.updated=Date.now();
      run.revision=old+1;
      check(this.#sql('UPDATE flow_run SET revision=?,body=? WHERE id=? AND scope=? AND revision=?')
        .run(run.revision,data(run),id,this.#scope,old).changes===1,'stale');
      return run;
    });
  }
  bind(dispatch,key){
    const session=digest(['workflow-session-v1',key]);
    this.#atomic(()=>{
      check(this.#sql('INSERT OR IGNORE INTO flow_session VALUES(?,?)')
        .run(session,ownId(dispatch)).changes===1,'conflict');
    },false);
    return session;
  }
  save(dispatch,binding,evidence){
    const body=JSON.stringify(evidence);
    check(Buffer.byteLength(body)<=4096,'overflow');
    this.#atomic(()=>{
      check(this.#sql('SELECT session FROM flow_session WHERE dispatch=?').get(ownId(dispatch))?.session===evidence.proof.session,'mismatch');
      check(this.#sql('INSERT OR IGNORE INTO flow_evidence VALUES(?,?,?)').run(dispatch,hash(binding),body).changes===1,'conflict');
    },false);
  }
  evidence(dispatch,binding){
    return this.#db.read(()=>{
      const row=this.#sql('SELECT * FROM flow_evidence WHERE dispatch=? AND binding=?').get(ownId(dispatch),hash(binding));
      return row?JSON.parse(row.evidence):null;
    });
  }
  close(){
    if(!this.#db)return;
    try{if(this.#lead)this.#atomic(()=>this.#sql('DELETE FROM flow_lead WHERE scope=? AND owner=?').run(this.#scope,this.#owner),false);}
    finally{this.#db.close();this.#db=null;}
  }
}
module.exports={Book};

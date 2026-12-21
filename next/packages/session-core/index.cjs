'use strict';
const {randomUUID}=require('node:crypto');
const fs=require('node:fs');
const path=require('node:path');
const {LedgerDatabase,privateDirectory}=require('./ledger.cjs');
const {Fault,id,check,checkKey,digest,nativeId}=require('../protocol/index.cjs');
const {scope,workspace}=require('./identity.cjs');

const SCHEMA=[
  'CREATE TABLE sessions (key TEXT PRIMARY KEY,scope TEXT NOT NULL,source TEXT NOT NULL,'+
    'native TEXT NOT NULL,project TEXT NOT NULL,owner TEXT,pid INTEGER,state TEXT NOT NULL,updated INTEGER NOT NULL)',
  'CREATE TABLE reservations (key TEXT PRIMARY KEY)',
  'CREATE INDEX by_scope ON sessions(scope,updated)',
  'CREATE INDEX by_project ON sessions(project,owner)',
  'CREATE TABLE operations (ticket TEXT PRIMARY KEY,scope TEXT NOT NULL,kind TEXT NOT NULL,'+
    'signature TEXT NOT NULL,key TEXT,owner TEXT,pid INTEGER,status TEXT NOT NULL,updated INTEGER NOT NULL)',
  'CREATE INDEX by_session ON operations(key,status)',
  'CREATE TABLE worktree_guards (directory TEXT, token TEXT, owner TEXT NOT NULL, pid INTEGER NOT NULL, kind TEXT NOT NULL, PRIMARY KEY(directory,token))',
  'CREATE INDEX guard_token ON worktree_guards(token)',
];
function alive(pid){
  if(!Number.isSafeInteger(pid)||pid<=0)return true;
  try{process.kill(pid,0);return true;}catch(error){return error.code!=='ESRCH';}
}
function directoryKey(location){
  const stat=fs.statSync(location,{bigint:true});
  return digest(['dir-v1',String(stat.dev),String(stat.ino)]);
}
const HANDOFF_TTL=24*60*60*1000;
const DRAFT_LIMIT=32;
const ticketOf=value=>digest(['request',id(value)]);
function receipt(row,duplicate=false){
  return {status:row.status,kind:row.kind,...(row.key?{key:row.key}:{}),
    ...(row.status==='draft'?{expires:row.updated+HANDOFF_TTL}:{}),...(duplicate?{duplicate:true}:{})};
}

// Each live process owns a unique nonce. Never take over by elapsed time:
// suspend, long tools and a disconnected client are all normal conditions.
// updated is a per-record revision. Always advance it even in the same clock
// tick or after a clock reset, so a prior review cannot authorize a later one.
class Journal{
  #db;
  #owner=randomUUID();
  #closed=false;
  constructor(){this.#db=new LedgerDatabase('sessions',SCHEMA);}
  #sql(text){return this.#db.prepare(text);}
  #transaction(fn){
    check(!this.#closed,'state');
    return this.#db.transaction(fn);
  }
  #repairOwner(row){
    if(!row?.owner||row.owner===this.#owner||alive(row.pid))return false;
    this.#sql("DELETE FROM worktree_guards WHERE owner=? AND (kind='opening' OR token IN (SELECT key FROM sessions WHERE owner=? AND state IN ('checking','ready')))").run(row.owner,row.owner);
    this.#sql("DELETE FROM sessions WHERE owner=? AND state='checking'").run(row.owner);
    this.#sql("UPDATE operations SET status='unknown',owner=NULL,pid=NULL,updated=max(updated+1,?) WHERE owner=? AND status='pending'").run(Date.now(),row.owner);
    this.#sql("UPDATE sessions SET state=CASE WHEN state='running' THEN 'unknown' ELSE state END,owner=NULL,pid=NULL,updated=max(updated+1,?) WHERE owner=?").run(Date.now(),row.owner);
    return true;
  }
  #session(key){
    const query=this.#sql('SELECT * FROM sessions WHERE key=?');
    let row=query.get(checkKey(key));
    if(this.#repairOwner(row))row=query.get(key);
    return row;
  }
  #operation(ticket){
    const query=this.#sql('SELECT * FROM operations WHERE ticket=?');
    let row=query.get(ticket);
    if(this.#repairOwner(row))row=query.get(ticket);
    if(row?.status==='draft'){
      const now=Date.now();
      if(!Number.isSafeInteger(row.updated)||now<row.updated||now-row.updated>=HANDOFF_TTL){
        this.#sql("UPDATE operations SET status='expired' WHERE ticket=? AND status='draft'").run(ticket);
        row.status='expired';
      }
    }
    return row;
  }
  #view(row){
    return {key:row.key,source:row.source,state:row.state,updated:row.updated,
      occupied:!!row.owner,owned:row.owner===this.#owner,
      ...(this.#sql('SELECT 1 FROM reservations WHERE key=?').get(row.key)?{firstMessagePending:true}:{})};
  }
  list(bound,{limit=100,before}={}){
    check(Number.isSafeInteger(limit)&&limit>=1&&limit<=200);
    if(before!==undefined)checkKey(before);
    return this.#transaction(()=>{
      const rows=before===undefined?
        this.#sql("SELECT key FROM sessions WHERE scope=? AND state!='checking' ORDER BY key LIMIT ?").all(bound,limit):
        this.#sql("SELECT key FROM sessions WHERE scope=? AND state!='checking' AND key>? ORDER BY key LIMIT ?").all(bound,before,limit);
      return rows.map(({key})=>this.#view(this.#session(key)));
    });
  }
  resolve(key,bound){
    return this.#transaction(()=>{
      const row=this.#session(key);
      check(row&&row.scope===bound&&row.state!=='checking','missing');
      return {...this.#view(row),native:row.native};
    });
  }
  // The trusted desktop derives the key from its own session row. Only give
  // back a review decision and a revision, never native IDs or directory names.
  outcome(owner,key,isPrivate,updated,verifyProfile){
    const item=this.#transaction(()=>{
      if(updated===undefined)verifyProfile?.();
      const row=this.#session(key);
      if(!row||row.state!=='unknown')return null;
      const bound=scope(owner,{project:row.project},isPrivate);
      check(row.key===owner.key(row.native)&&row.scope===bound,'mismatch');
      return {bound,updated:row.updated,locked:!!row.owner};
    });
    if(updated!==undefined){
      check(item&&!item.locked&&Number.isSafeInteger(updated),'stale');
      this.review(key,item.bound,true,updated,verifyProfile);
      return {pending:false};
    }
    return item?{pending:true,updated:item.updated,locked:item.locked}:{pending:false};
  }
  #protect(project,token,kind){
    // Cover tasks launched below a worktree root and survive quarantine
    // renames. Bind physical directories without storing a path in the DB.
    check(workspace(project.root).project===project.project,'mismatch');
    let location=project.root;
    let count=0;
    while(location!==path.dirname(location)){
      check(++count<=256,'overflow');
      const directory=directoryKey(location);
      for(const entry of this.#sql("SELECT token,pid FROM worktree_guards WHERE directory=? AND kind='cleanup'").all(directory)){
        check(!alive(entry.pid),'occupied');
        this.#sql('DELETE FROM worktree_guards WHERE directory=? AND token=?').run(directory,entry.token);
      }
      this.#sql('INSERT OR REPLACE INTO worktree_guards VALUES (?,?,?,?,?)').run(directory,token,this.#owner,process.pid,kind);
      location=path.dirname(location);
    }
  }
  pin(project){
    const token=randomUUID();
    this.#transaction(()=>this.#protect(project,token,'opening'));
    return ()=>{
      if(!this.#closed)this.#transaction(()=>this.#sql("DELETE FROM worktree_guards WHERE token=? AND owner=? AND kind='opening'").run(token,this.#owner));
    };
  }
  claim(owner,project,native,isPrivate=false,{provisional=false,reserved=false,fresh=false}={}){
    check(!reserved||(['claude','zcode'].includes(owner.source)&&!provisional),'mismatch');
    const key=owner.key(nativeId(native)),bound=scope(owner,project,isPrivate);
    const result=this.#transaction(()=>{
      const existing=this.#session(key);
      const now=Date.now();
      if(existing){
        check(!reserved&&!fresh,'occupied');
        check(existing.scope===bound&&existing.project===project.project&&existing.native===native,'mismatch');
        if(existing.state==='unknown')return null;
        check(!existing.owner,'occupied');
        this.#sql("UPDATE sessions SET owner=?,pid=?,updated=max(updated+1,?) WHERE key=?").run(this.#owner,process.pid,now,key);
      }else{
        this.#sql("INSERT INTO sessions VALUES (?,?,?,?,?,?,?,?,?)").run(key,bound,owner.source,native,project.project,this.#owner,process.pid,provisional?'checking':'ready',now);
      }
      if(reserved)this.#sql('INSERT INTO reservations VALUES (?)').run(key);
      this.#protect(project,key,'session');
      return key;
    });
    check(result,'unknown');
    return key;
  }
  // Claude accepts a caller-reserved UUID. ZCode returns a deferred draft ID.
  // Neither can be materialized as a blank draft after the first dispatch.
  consumeReservation(key){
    this.#transaction(()=>{
      const row=this.#session(key);
      check(row?.owner===this.#owner&&row.state==='running'&&['claude','zcode'].includes(row.source),'stale');
      check(this.#sql('DELETE FROM reservations WHERE key=?').run(key).changes===1,'stale');
    });
  }
  confirm(key){
    return this.#transaction(()=>{
      const row=this.#session(key);
      check(row?.owner===this.#owner&&['checking','ready'].includes(row.state),'stale');
      this.#sql("UPDATE sessions SET state='ready',updated=max(updated+1,?) WHERE key=?").run(Date.now(),key);
    });
  }
  // The external request ID is device-wide. Changing the engine, project,
  // operation or content of a retry cannot create an independent action.
  find(requestId,bound,signature){
    return this.#transaction(()=>{
      const row=this.#operation(ticketOf(requestId));
      if(!row)return null;
      check(row.scope===bound&&(signature===undefined||row.signature===signature),'conflict');
      return receipt(row,signature!==undefined);
    });
  }
  // A draft reserves the existing device-wide ticket without acquiring a
  // session, storing the selection or starting a worker. The client keeps the text.
  saveDraft(item){
    const [result]=this.saveDrafts([item]);
    if(result instanceof Fault)throw result;
    return result;
  }
  // Share the durable commit for adjacent reservations. A rejected item must
  // not leave repairs or expiry changes behind. SQLite errors abort the group.
  saveDrafts(items,verify){
    check(Array.isArray(items)&&items.length>0&&items.length<=DRAFT_LIMIT,'overflow');
    return this.#transaction(()=>items.map((item,index)=>{
      const grouped=items.length>1;
      if(grouped)this.#sql('SAVEPOINT draft_item').run();
      let row;
      try{
        verify?.(index);
        row=this.#reserveDraft(item);
      }catch(error){
        if(!grouped||!(error instanceof Fault)||error.kind==='state')throw error;
        this.#sql('ROLLBACK TO draft_item').run();
        this.#sql('RELEASE draft_item').run();
        return error;
      }
      if(grouped)this.#sql('RELEASE draft_item').run();
      // Observing an expired reservation must persist its expiry even though
      // the caller receives a stale result.
      return row.status==='draft'?{status:'draft',expires:row.updated+HANDOFF_TTL}:new Fault('stale');
    }));
  }
  #reserveDraft({requestId,from,fromBound,key,bound,signature}){
    const ticket=ticketOf(requestId);
    check(/^[a-f0-9]{64}$/.test(signature));
    const sender=this.#session(checkKey(from)),receiver=this.#session(checkKey(key));
    check(sender?.scope===fromBound&&receiver?.scope===bound,'missing');
    check(sender.project===receiver.project&&sender.source!==receiver.source,'mismatch');
    for(const session of [sender,receiver]){
      check(session.state!=='unknown','unknown');
      check(session.state==='ready'&&(!session.owner||session.owner===this.#owner),'occupied');
    }
    const old=this.#operation(ticket);
    if(old){
      check(old.kind==='handoff'&&old.scope===bound&&old.key===key&&old.signature===signature,'conflict');
      return old;
    }
    const now=Date.now();
    this.#sql("UPDATE operations SET status='expired' WHERE key=? AND status='draft' AND (updated<=? OR updated>?)")
      .run(key,now-HANDOFF_TTL,now);
    check(this.#sql("SELECT count(*) AS n FROM operations WHERE key=? AND status='draft'").get(key).n<DRAFT_LIMIT,'overflow');
    this.#sql("INSERT INTO operations VALUES (?,?,'handoff',?,?,NULL,NULL,'draft',?)")
      .run(ticket,bound,signature,key,now);
    return {status:'draft',updated:now};
  }
  discardDraft(requestId,bound){
    return this.#transaction(()=>{
      const ticket=ticketOf(requestId),item=this.#operation(ticket);
      check(item?.scope===bound&&item.kind==='handoff'&&item.status==='draft','stale');
      this.#sql("UPDATE operations SET status='cancelled',updated=max(updated+1,?) WHERE ticket=?").run(Date.now(),ticket);
      return {status:'cancelled'};
    });
  }
  begin({requestId,bound,kind,key=null,signature,draft=false}){
    check(['create','resume','send','handoff'].includes(kind)&&/^[a-f0-9]{64}$/.test(signature));
    const ticket=ticketOf(requestId);
    return this.#transaction(()=>{
      const old=this.#operation(ticket);
      if(draft){
        check(kind==='handoff'&&old?.kind===kind&&old.scope===bound&&old.key===key&&
          old.signature===signature&&old.status==='draft','stale');
      }else if(old){
        check(old.scope===bound&&old.signature===signature&&old.kind===kind,'conflict');
        return receipt(old,true);
      }
      const now=Date.now();
      if(kind==='send'||kind==='handoff'){
        const session=this.#session(checkKey(key));
        check(session?.scope===bound&&session.owner===this.#owner,'occupied');
        check(session.state==='ready',session.state==='unknown'?'unknown':'occupied');
        this.#sql("UPDATE sessions SET state='running',updated=max(updated+1,?) WHERE key=?").run(now,key);
      }
      if(draft){
        // Claim the session and consume the draft in the same immediate transaction.
        check(this.#sql("UPDATE operations SET owner=?,pid=?,status='pending',updated=max(updated+1,?) WHERE ticket=? AND status='draft'")
          .run(this.#owner,process.pid,now,ticket).changes===1,'stale');
      }else this.#sql("INSERT INTO operations VALUES (?,?,?,?,?,?,?,'pending',?)").run(ticket,bound,kind,signature,key,this.#owner,process.pid,now);
      return {status:'pending',kind,...(key?{key}:{})};
    });
  }
  finish(requestId,status,key){
    check(['done','cancelled','unknown','rejected'].includes(status));
    const ticket=ticketOf(requestId);
    return this.#transaction(()=>{
      const row=this.#operation(ticket);
      check(row&&row.owner===this.#owner&&row.status==='pending','stale');
      const resultKey=key??row.key;
      const now=Date.now();
      if(row.key&&key)check(row.key===key,'mismatch');
      if(resultKey&&status==='done'){
        const session=this.#session(resultKey);
        check(session?.owner===this.#owner&&row.scope===session.scope,'mismatch');
      }
      if(row.kind==='send'||row.kind==='handoff'){
        const affected=this.#sql("UPDATE sessions SET state=?,updated=max(updated+1,?) WHERE key=? AND owner=? AND state='running'")
          .run(status==='unknown'?'unknown':'ready',now,row.key,this.#owner);
        check(affected.changes===1,'stale');
      }
      this.#sql("UPDATE operations SET status=?,key=?,owner=NULL,pid=NULL,updated=max(updated+1,?) WHERE ticket=?")
        .run(status,resultKey,now,ticket);
      return receipt({status,kind:row.kind,key:resultKey});
    });
  }
  review(key,bound,confirmed,updated,verifyProfile){
    check(confirmed===true,'denied');
    return this.#transaction(()=>{
      const row=this.#session(key);
      check(row?.scope===bound,'missing');
      check(!row.owner&&row.state==='unknown'&&Number.isSafeInteger(updated)&&row.updated===updated,'stale');
      verifyProfile?.();
      const now=Date.now();
      this.#sql("UPDATE operations SET status='reviewed',updated=max(updated+1,?) WHERE key=? AND scope=? AND status='unknown'").run(now,key,bound);
      this.#sql("UPDATE sessions SET state='ready',updated=max(updated+1,?) WHERE key=?").run(now,key);
      this.#sql("DELETE FROM worktree_guards WHERE token=? AND kind='session'").run(key);
      return {key,status:'reviewed'};
    });
  }
  projectBusy(project){
    return this.#transaction(()=>{
      const items=this.#sql("SELECT key FROM sessions WHERE project=? AND (owner IS NOT NULL OR state='unknown')").all(project.project);
      if(items.some(({key})=>{const row=this.#session(key);return !!row?.owner||row?.state==='unknown';}))return true;
      check(workspace(project.root).project===project.project,'mismatch');
      const guards=this.#sql('SELECT token,kind,pid FROM worktree_guards WHERE directory=?').all(directoryKey(project.root));
      return guards.some(({token,kind,pid})=>{
        if(kind!=='session')return alive(pid);
        const row=this.#session(token);
        return !!row?.owner||row?.state==='unknown';
      });
    });
  }
  #release(key){
    const now=Date.now();
    this.#sql("DELETE FROM worktree_guards WHERE token=? AND owner=? AND token IN (SELECT key FROM sessions WHERE owner=? AND state IN ('checking','ready'))").run(key,this.#owner,this.#owner);
    this.#sql("DELETE FROM sessions WHERE key=? AND owner=? AND state='checking'").run(key,this.#owner);
    this.#sql("UPDATE operations SET status='unknown',owner=NULL,pid=NULL,updated=max(updated+1,?) WHERE key=? AND owner=? AND status='pending'").run(now,key,this.#owner);
    this.#sql("UPDATE sessions SET owner=NULL,pid=NULL,state=CASE WHEN state='running' THEN 'unknown' ELSE state END,updated=max(updated+1,?) WHERE key=? AND owner=?").run(now,key,this.#owner);
  }
  release(key){return this.#transaction(()=>this.#release(checkKey(key)));}
  close(){
    if(this.#closed)return;
    try{
      this.#transaction(()=>{
        for(const row of this.#sql('SELECT key FROM sessions WHERE owner=?').all(this.#owner))this.#release(row.key);
        this.#sql("DELETE FROM worktree_guards WHERE owner=? AND kind='opening'").run(this.#owner);
        this.#sql("UPDATE operations SET status='unknown',owner=NULL,pid=NULL,updated=max(updated+1,?) WHERE owner=? AND status='pending'").run(Date.now(),this.#owner);
      });
    }finally{this.#db.close();this.#closed=true;}
  }
}
module.exports={Journal,privateDirectory,DRAFT_LIMIT};

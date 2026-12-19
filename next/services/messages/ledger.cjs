'use strict';
const {LedgerDatabase}=require('../../packages/session-core/ledger.cjs');
const {check}=require('../../packages/protocol/index.cjs');

const SCHEMA=[
  'CREATE TABLE submitted(id TEXT PRIMARY KEY,actor TEXT NOT NULL,epoch TEXT NOT NULL,signature TEXT NOT NULL)',
  'CREATE TABLE claimed(id TEXT PRIMARY KEY,stream TEXT NOT NULL,epoch TEXT NOT NULL,answer TEXT)',
  'CREATE TABLE responses(slot TEXT PRIMARY KEY,signature TEXT NOT NULL)',
];
// Keep channel addressing and message bodies out of the durable ledger.
// A reservation survives an interrupted HTTP exchange and is never recycled.
class Ledger{
  #db;
  constructor(){this.#db=new LedgerDatabase('messages',SCHEMA);}
  sent(id,actor,epoch,signature){
    return this.#db.read(()=>{
      const row=this.#db.prepare('SELECT * FROM submitted WHERE id=?').get(id);
      if(!row)return false;
      check(row.actor===actor&&row.epoch===epoch&&(!signature||signature===row.signature),'conflict');
      return true;
    });
  }
  reserve(id,actor,epoch,signature){
    return this.#db.transaction(()=>{
      const result=this.#db.prepare('INSERT OR IGNORE INTO submitted VALUES(?,?,?,?)').run(id,actor,epoch,signature);
      if(!result.changes)this.sent(id,actor,epoch,signature);
      return !!result.changes;
    });
  }
  reserveReply(slot,signature){
    return this.#db.transaction(()=>{
      return this.#db.prepare('INSERT OR IGNORE INTO responses VALUES(?,?)').run(slot,signature).changes===1;
    });
  }
  claim(id,stream,epoch,previous){
    return this.#db.transaction(()=>{
      if(previous){
        const row=this.#db.prepare('SELECT 1 AS ok FROM claimed WHERE id=? AND stream=? AND epoch=?').get(previous,stream,epoch);
        check(row?.ok===1,'mismatch');
      }
      check(this.#db.prepare('INSERT OR IGNORE INTO claimed VALUES(?,?,?,NULL)').run(id,stream,epoch).changes===1,'conflict');
    });
  }
  save(id,stream,epoch,answer){
    return this.#db.transaction(()=>{
      check(this.#db.prepare('UPDATE claimed SET answer=? WHERE id=? AND stream=? AND epoch=? AND answer IS NULL')
        .run(answer,id,stream,epoch).changes===1,'conflict');
    });
  }
  answer(id,stream){
    return this.#db.read(()=>{
      return this.#db.prepare('SELECT answer FROM claimed WHERE id=? AND stream=?').get(id,stream)?.answer??null;
    });
  }
  owns(id,actor,epoch){
    return this.#db.read(()=>{
      return !!this.#db.prepare('SELECT 1 FROM submitted WHERE id=? AND actor=? AND epoch=?').get(id,actor,epoch);
    });
  }
  close(){this.#db?.close();this.#db=null;}
}
module.exports={Ledger};

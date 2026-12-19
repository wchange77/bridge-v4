'use strict';
const fs=require('node:fs');
const path=require('node:path');
const os=require('node:os');
const {Fault,check}=require('../protocol/index.cjs');
const {directory}=require('./identity.cjs');

function validate(file,dir=false){
  const stat=fs.lstatSync(file,{bigint:true});
  check(!stat.isSymbolicLink()&&(dir?stat.isDirectory():stat.isFile()&&stat.nlink===1n),'state');
  if(process.getuid)check(stat.uid===BigInt(process.getuid())&&(stat.mode&0o077n)===0n,'state');
  return stat;
}
function privateDirectory(){
  const home=directory(os.homedir(),true).full;
  const root=path.join(home,'.crush-runtime');
  try{fs.mkdirSync(root,{mode:0o700});}catch(e){if(e.code!=='EEXIST')throw new Fault('state');}
  validate(root,true);
  return root;
}
function existing(file){
  try{return validate(file);}catch(e){if(e.code!=='ENOENT')throw e;}
}
function create(file){
  try{fs.closeSync(fs.openSync(file,'wx',0o600));return true;}
  catch(e){if(e.code!=='EEXIST')throw e;return false;}
}
function checkSchema(db,expected){
  check(db.prepare('PRAGMA user_version').get().user_version===1,'state');
  // v1 is shared with earlier packages. SQLite omits IF NOT EXISTS in
  // sqlite_schema. Keep the exact v1 definitions, including keys and indexes.
  const rows=db.prepare("SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'").all();
  const definitions=new Set(rows.map(r=>r.sql));
  check(rows.length===expected.length&&expected.every(s=>definitions.has(s)),'state');
}

// Keep a zero-byte witness per service so a missing main file cannot silently
// look like a first run. This cannot detect loss or rollback of the entire home.
class LedgerDatabase{
  #db;
  #file;
  #identity;
  #schema;
  #active=false;
  constructor(name,definitions){
    try{
      check(['sessions','messages','workflows'].includes(name),'state');
      const file=path.join(privateDirectory(),name+'-v1.sqlite');
      const marker=file+'.initialized';
      const extras=['-wal','-shm','-journal'].map(s=>existing(file+s));
      const known=existing(marker);
      let fresh=false;
      if(!existing(file)){
        check(!known&&!extras.some(Boolean),'state');
        fresh=create(file);
      }
      this.#file=file;
      this.#identity=validate(file);
      if(!fresh&&this.#identity.size===0n){
        // A peer may have won O_EXCL but not yet committed the first header.
        // Only that creator can initialize the file. Wait on its original inode
        // for at most the SQLite busy budget, then validate the complete schema.
        check(!known,'state');
        const delay=new Int32Array(new SharedArrayBuffer(4));
        const deadline=process.hrtime.bigint()+3000000000n;
        do{
          Atomics.wait(delay,0,0,20);
          if(this.#sameFile().size>0n)break;
          check(process.hrtime.bigint()<deadline,'state');
        }while(true);
      }
      const {DatabaseSync}=require('node:sqlite');
      const db=this.#db=new DatabaseSync(file,{allowExtension:false});
      db.exec('PRAGMA busy_timeout=3000; PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL; BEGIN IMMEDIATE');
      this.#sameFile();
      const version=db.prepare('PRAGMA user_version').get().user_version;
      if(fresh){
        check(version===0&&!db.prepare('SELECT 1 FROM sqlite_schema LIMIT 1').get(),'state');
        db.exec(definitions.join(';')+';PRAGMA user_version=1');
      }else if(version===0&&name==='sessions'&&!known){
        // A desktop cleanup may precede the first turn. Only this exact
        // precursor can be upgraded. Preserve every existing cleanup lock.
        const guard=definitions.find(s=>s.startsWith('CREATE TABLE worktree_guards '));
        const old=db.prepare("SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'").all();
        check(guard&&old.length===1&&old[0].sql===guard,'state');
        check(!db.prepare("SELECT 1 FROM worktree_guards WHERE kind!='cleanup' OR owner IS NOT token LIMIT 1").get(),'state');
        db.exec(definitions.filter(s=>s!==guard).join(';')+';PRAGMA user_version=1');
      }
      checkSchema(db,definitions);
      this.#schema=db.prepare('PRAGMA schema_version').get().schema_version;
      db.exec('COMMIT');
      if(!known)create(marker);
      check(validate(marker).size===0n,'state');
    }catch{
      try{this.#db?.close();}catch{}
      throw new Fault('state');
    }
  }
  #sameFile(){
    validate(path.dirname(this.#file),true);
    const stat=validate(this.#file);
    check(stat.dev===this.#identity.dev&&stat.ino===this.#identity.ino,'state');
    return stat;
  }
  prepare(query){
    check(this.#active,'state');
    return this.#db.prepare(query);
  }
  read(fn){return this.#active?fn():this.#run('BEGIN',fn);}
  transaction(fn){return this.#run('BEGIN IMMEDIATE',fn);}
  #run(begin,fn){
    check(!this.#active,'state');
    let begun=false;
    try{
      this.#db.exec(begin);begun=true;
      this.#sameFile();
      check(this.#db.prepare('PRAGMA user_version').get().user_version===1&&
        this.#db.prepare('PRAGMA schema_version').get().schema_version===this.#schema,'state');
      this.#active=true;
      const result=fn();
      this.#db.exec('COMMIT');
      return result;
    }catch(e){
      if(begun)try{this.#db.exec('ROLLBACK');}catch{}
      throw e instanceof Fault?e:new Fault('state');
    }finally{this.#active=false;}
  }
  close(){this.#db.close();}
}
module.exports={LedgerDatabase,privateDirectory};

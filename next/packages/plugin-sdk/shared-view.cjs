'use strict';
const {check}=require('../protocol/index.cjs');

// One local owner, one permission-independent read, one resource (e.g. a
// paired room). Do not pass RPC parameters, actors or message bodies to load.
// authenticate() returns a surface from a live host grant, never caller input.
class SharedView {
  #surfaces;
  #authenticate;
  #load;
  #project;
  #pending=null;
  #generation=0;
  #closed=false;

  constructor(manifest,{id,capability,authenticate,load,project}){
    check(manifest?.protocol===1&&manifest.kind==='service'&&typeof id==='string'&&
      manifest.id===id&&Array.isArray(manifest.capabilities)&&manifest.capabilities.includes(capability)&&
      Array.isArray(manifest.surfaces)&&manifest.surfaces.every(x=>typeof x==='string')&&
      [authenticate,load,project].every(f=>typeof f==='function'),'integrity');
    this.#surfaces=new Set(manifest.surfaces);
    this.#authenticate=authenticate;
    this.#load=load;
    this.#project=project;
  }

  guard(grant,current){
    const generation=this.#generation;
    return ()=>{
      check(!this.#closed,'disabled');
      check(current()===true,'stale');
      check(this.#surfaces.has(this.#authenticate(grant)),'denied');
      check(generation===this.#generation,'stale');
    };
  }

  async read(grant,current){
    const verify=this.guard(grant,current);
    verify();
    if(!this.#pending){
      const request=Promise.resolve(this.#load()).finally(()=>{
        if(this.#pending===request)this.#pending=null;
      });
      this.#pending=request;
    }
    let snapshot;
    try{snapshot=await this.#pending;}
    finally{verify();}
    return this.#project(grant,structuredClone(snapshot));
  }

  // A new grant starts from a fresh read. Other active grants keep theirs.
  detach(){this.#pending=null;}
  // A concurrent write can make a late snapshot misleading, even on timeout.
  invalidate(){this.#generation++;this.detach();}
  close(){this.#closed=true;this.invalidate();}
}
module.exports={SharedView};

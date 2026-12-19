'use strict';
const {VERSION,METHODS,id,object,check,Fault}=require('../protocol/index.cjs');

const {Activity,describeAdapter}=require('./extensions.mjs');
// A catalog revision is admissible only if the host can also describe it.
// Both values are immutable and retire together when the revision is released.
const declarations=new WeakMap();

const KNOWN=new Set(['source','id','plugin','title','transport','profile','folder','argv','platforms',
  'launch','protocol','version','data','permissions','idle','extension','dependencies','tools','surfaces','hostProtocol']);
function manifest(raw){
  check(object(raw)&&Object.keys(raw).every(k=>KNOWN.has(k))&&raw.extension==='agent'&&raw.protocol===VERSION&&
    typeof raw.title==='string'&&raw.title.length>0&&raw.title.length<=100&&!/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/u.test(raw.title)&&
    typeof raw.version==='string'&&/^\d{1,8}(?:\.\d{1,8}){0,3}$/.test(raw.version)&&
    object(raw.hostProtocol)&&Object.keys(raw.hostProtocol).every(k=>['min','max'].includes(k))&&
    Number.isSafeInteger(raw.hostProtocol.min)&&Number.isSafeInteger(raw.hostProtocol.max)&&raw.hostProtocol.min>0&&
    Array.isArray(raw.surfaces)&&raw.surfaces.length===1&&raw.surfaces[0]==='local-runtime'&&
    Array.isArray(raw.argv)&&raw.argv.length<=4&&Array.from(raw.argv).every(arg=>typeof arg==='string'&&/^[-a-z0-9]{1,64}$/.test(arg))&&
    Array.isArray(raw.platforms)&&raw.platforms.every(p=>['linux','darwin','win32'].includes(p))&&
    raw.hostProtocol?.min<=VERSION&&raw.hostProtocol?.max>=VERSION&&
    raw.launch==='on-demand'&&raw.idle==='release-on-close'&&
    raw.data==='local-profile'&&Array.isArray(raw.platforms)&&raw.platforms.includes(process.platform)&&
    Array.isArray(raw.permissions)&&raw.permissions.every(p=>['program:discover','profile:own','process:local'].includes(p))&&
    Array.isArray(raw.tools)&&!raw.tools.length&&Array.isArray(raw.dependencies)&&!raw.dependencies.length&&
    ['app-server','acp','native-cli','optional-plugin','terminal'].includes(raw.transport),'integrity');
  id(raw.plugin);id(raw.source);id(raw.id);
  if(raw.transport==='app-server'||raw.transport==='acp'||raw.transport==='native-cli'){
    check(raw.permissions.includes('program:discover')&&raw.permissions.includes('process:local')&&raw.permissions.includes('profile:own')&&
      typeof raw.profile==='string'&&/^[A-Z_]{3,40}$/.test(raw.profile)&&typeof raw.folder==='string'&&
      /^[A-Z][A-Z0-9_]*_(HOME|CONFIG_DIR)$/.test(raw.profile)&&
      (raw.folder===''||/^\.[A-Za-z0-9_-]+(?:\/[A-Za-z0-9_-]+)*$/.test(raw.folder)),'integrity');
  }else{
    check(raw.profile===null&&raw.folder===null&&!raw.argv.length&&
      raw.permissions.every(p=>p==='program:discover'),'integrity');
  }
  const data=structuredClone(raw);
  for(const value of Object.values(data))if(value&&typeof value==='object')Object.freeze(value);
  try{declarations.set(data,describeAdapter(data));}catch{throw new Fault('integrity');}
  return Object.freeze(data);
}

// Only the trusted local launcher can register code or grant the initial
// allow-list. RPC cannot enable a source the local user did not authorize.
class Registry{
  #entries=new Map();
  #load;
  #activity=new Activity();
  constructor(catalog,allowed,load){
    this.#load=load;
    const selected=new Set(allowed);
    for(const raw of catalog){
      const meta=manifest(raw);
      check(!this.#entries.has(meta.source)&&![...this.#entries.values()].some(x=>x.meta.plugin===meta.plugin||x.meta.id===meta.id),'integrity');
      const enabled=selected.delete(meta.source);
      check(!enabled||meta.transport!=='optional-plugin','unsupported');
      this.#entries.set(meta.source,{meta,enabled,authorized:enabled,instance:null,pending:null});
    }
    check(!selected.size,'unsupported');
  }
  #entry(source){
    const entry=this.#entries.get(id(source));
    if(!entry)throw new Fault('missing');
    return entry;
  }
  get(source){return this.#entry(source).meta;}
  enabled(source){return this.#entries.get(source)?.enabled===true;}
  // Only a retained revision can finish its own approval. An update blocks
  // new work but does not revoke the old turn. Disable/remove do revoke it.
  permitsApproval(meta){
    const entry=this.#entries.get(meta.source);
    return entry?.meta===meta&&entry.authorized&&this.#activity.count(meta.source)>0&&
      (entry.enabled||(entry.pending?.action==='replace'&&entry.pending.enabled===true));
  }
  list(){
    return Array.from(this.#entries.values(),({meta,enabled,instance,pending})=>({
      source:meta.source,plugin:meta.plugin,title:meta.title,transport:meta.transport,
      enabled,loaded:!!instance,active:this.#activity.count(meta.source),pending:pending?.action??null,
    }));
  }
  describe(){
    return this.list().map(state=>({...state,extension:declarations.get(this.get(state.source))}));
  }
  enable(source){
    const entry=this.#entry(source);
    check(entry.authorized,'denied');
    check(!entry.pending,'occupied');
    entry.enabled=true;
    return {status:'enabled'};
  }
  retain(source){
    const entry=this.#entry(source);
    check(entry.enabled&&!entry.pending,'disabled');
    if(!entry.instance){
      const instance=this.#load(entry.meta);
      check(instance&&METHODS.every(method=>typeof instance[method]==='function'),'integrity');
      entry.instance=instance;
    }
    const release=this.#activity.retain(source);
    let released=false;
    return {adapter:entry.instance,release:()=>{
      if(released)return;
      released=true;release();
      if(!this.#activity.count(source))this.#drain(entry);
    }};
  }
  #drain(entry){
    const instance=entry.instance;
    entry.instance=null;
    const pending=entry.pending;
    entry.pending=null;
    if(pending?.action==='remove')this.#entries.delete(entry.meta.source);
    if(pending?.action==='replace'){
      entry.meta=pending.meta;
      entry.enabled=pending.enabled;
    }
    try{Promise.resolve(instance?.dispose?.()).catch(()=>{});}catch{} // Isolate a faulty extension during unload.
  }
  stop(source,action='disable'){
    check(['disable','remove'].includes(action));
    const entry=this.#entry(source);
    check(entry.authorized,'denied');
    entry.enabled=false;
    if(entry.pending?.action!=='remove')entry.pending={action};
    if(!this.#activity.count(entry.meta.source))this.#drain(entry);
    return {status:this.#activity.count(entry.meta.source)?'draining':action==='remove'?'removed':'disabled'};
  }
  replace(raw){
    const meta=manifest(raw),entry=this.#entry(meta.source);
    check(entry.authorized&&!entry.pending&&meta.plugin===entry.meta.plugin&&meta.id===entry.meta.id&&
      meta.profile===entry.meta.profile&&meta.folder===entry.meta.folder&&
      meta.transport===entry.meta.transport&&JSON.stringify(meta.argv)===JSON.stringify(entry.meta.argv)&&
      meta.permissions.every(p=>entry.meta.permissions.includes(p)),'denied');
    entry.pending={action:'replace',meta,enabled:entry.enabled};
    entry.enabled=false;
    if(!this.#activity.count(entry.meta.source))this.#drain(entry);
    return {status:this.#activity.count(entry.meta.source)?'draining':'replaced'};
  }
}
module.exports={manifest,Registry};

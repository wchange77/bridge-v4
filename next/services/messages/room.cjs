'use strict';
const {createCipheriv,createDecipheriv,createHmac,randomBytes,hkdfSync}=require('node:crypto');
const fs=require('node:fs');
const path=require('node:path');
const {privateDirectory}=require('../../packages/session-core/index.cjs');
const {check,only,digest,Fault}=require('../../packages/protocol/index.cjs');
const {runRoute}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');

const routeFields=['from','to','project','repo','source'];
const channels=Object.freeze(['desktop','mobile','wechat','wecom','feishu','lark','dingtalk','telegram','discord','slack','plugin','imessage']);
const validId=value=>typeof value==='string'&&/^[0-9a-f]{32}$/.test(value);
const validHash=value=>typeof value==='string'&&/^[0-9a-f]{64}$/.test(value);
const nonce=()=>randomBytes(16).toString('hex');
const schema='crush.room/1';

function publicText(text){
  check(typeof text==='string'&&text.trim()&&text.isWellFormed()&&Buffer.byteLength(text)<=8192);
  const normalized=text.normalize('NFKC');
  check(!/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/u.test(text));
  check(!/(?:bvl_[a-z0-9_-]{12,}|(?:sk-|gh[pousr]_|xox[baprs]-)[\w-]{10,}|bearer\s+\S{8,}|-----BEGIN [A-Z ]*PRIVATE KEY|(?:password|passwd|api[_-]?key|access[_-]?token|client[_-]?secret|authorization|cookie)\s*[:=]\s*\S+|\.crush-(?:private|runtime)|[\\/](?:private[-_]?(?:repos?|projects?)|\.ssh|\.aws|\.codex|\.claude|\.dsh|git-priv|台下|私有)(?:[\\/]|$)|(?:^|\s)(?:\/(?:home|Users)\/|[a-z]:[\\/]Users[\\/]))/iu.test(normalized),'private');
  return text;
}

function checkedFile(file){
  const st=fs.lstatSync(file,{bigint:true});
  check(st.isFile()&&!st.isSymbolicLink()&&st.nlink===1n&&st.size>0n&&st.size<=4096n,'state');
  if(process.getuid)check(st.uid===BigInt(process.getuid())&&(st.mode&0o077n)===0n,'state');
  const fd=fs.openSync(file,fs.constants.O_RDONLY|(fs.constants.O_NOFOLLOW||0));
  try{
    const current=fs.fstatSync(fd,{bigint:true});
    check(current.ino===st.ino&&current.dev===st.dev&&current.size===st.size,'state');
    const data=Buffer.alloc(Number(st.size)+1);
    check(fs.readSync(fd,data,0,data.length,0)===data.length-1,'state');
    return {bytes:data.subarray(0,-1),stamp:[st.dev,st.ino,st.mtimeNs,st.ctimeNs].join(':')};
  }finally{fs.closeSync(fd);}
}
function filename(name){
  check(typeof name==='string'&&/^[a-z][a-z0-9-]{0,30}$/.test(name));
  return path.join(privateDirectory(),'room-'+name+'.json');
}
function initRoom(name,route){
  const data={schema,route:runRoute(only(route,routeFields)),key:randomBytes(32).toString('base64url')};
  fs.writeFileSync(filename(name),JSON.stringify(data)+'\n',{flag:'wx',mode:0o600});
  return new Room(name);
}
function decode(value,min,max){
  check(typeof value==='string'&&value.length>=min&&value.length<=max&&/^[A-Za-z0-9_-]+$/.test(value),'integrity');
  const bytes=Buffer.from(value,'base64url');
  check(bytes.toString('base64url')===value,'integrity');
  return bytes;
}
function context({id,epoch,previous}){
  check(validId(id)&&validHash(epoch)&&(previous===null||validId(previous))&&previous!==id);
  return [epoch,id,previous];
}
function validateBody(data){
  only(data,['text','via','reply']);
  check(channels.includes(data.via)&&typeof data.reply==='boolean');
  publicText(data.text);
  return data;
}
class Room{
  #name;
  #stamp;
  #fingerprint;
  #mac;
  #enc;
  constructor(name){
    this.#name=name;
    const {bytes,stamp}=checkedFile(filename(name));
    const config=only(JSON.parse(new TextDecoder('utf8',{fatal:true}).decode(bytes)),['schema','route','key']);
    check(config.schema===schema);
    this.route=Object.freeze(runRoute(only(config.route,routeFields)));
    const master=decode(config.key,43,43);
    const salt=Buffer.from(JSON.stringify([schema,this.route]));
    this.#mac=hkdfSync('sha256',master,salt,'crush-room-binding',32);
    this.#enc=hkdfSync('sha256',master,salt,'crush-room-history',32);
    this.#fingerprint=digest(bytes.toString('base64'));
    this.#stamp=stamp;
    this.stream=this.tag('stream').slice(0,32);
    Object.freeze(this);
  }
  current(){
    try{
      const {bytes,stamp}=checkedFile(filename(this.#name));
      check(stamp===this.#stamp&&digest(bytes.toString('base64'))===this.#fingerprint,'denied');
    }catch{throw new Fault('denied');}
  }
  tag(...parts){
    return createHmac('sha256',this.#mac).update(JSON.stringify(parts)).digest('hex');
  }
  #aad(kind,ctx){
    return Buffer.from(JSON.stringify([schema,kind,this.stream,...context(ctx),kind==='answer'?digest(ctx.copy):null]));
  }
  #seal(kind,ctx,value){
    const iv=randomBytes(12);
    const c=createCipheriv('aes-256-gcm',this.#enc,iv);
    c.setAAD(this.#aad(kind,ctx));
    const encoded=Buffer.concat([iv,c.update(JSON.stringify(value),'utf8'),c.final(),c.getAuthTag()]).toString('base64url');
    check(encoded.length<=12288,'overflow');
    return encoded;
  }
  #open(kind,ctx,value){
    try{
      const raw=decode(value,40,12288);
      const d=createDecipheriv('aes-256-gcm',this.#enc,raw.subarray(0,12));
      d.setAuthTag(raw.subarray(-16));
      d.setAAD(this.#aad(kind,ctx));
      const data=Buffer.concat([d.update(raw.subarray(12,-16)),d.final()]);
      return JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(data));
    }catch{throw new Fault('integrity');}
  }
  sealMessage(ctx,input){return this.#seal('message',ctx,validateBody(input));}
  openMessage(ctx){return validateBody(this.#open('message',ctx,ctx.copy));}
  sealAnswer(ctx,text){return this.#seal('answer',ctx,publicText(text));}
  openAnswer(ctx,value){return publicText(this.#open('answer',ctx,value));}
}
module.exports={Room,initRoom,channels,validId,validHash,nonce,publicText};

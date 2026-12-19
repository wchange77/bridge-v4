'use strict';
const crypto=require('node:crypto');
const {check,only}=require('../../packages/protocol/index.cjs');

function nonce(){return crypto.randomBytes(16).toString('hex');}
const id=v=>typeof v==='string'&&/^[a-f0-9]{32}$/.test(v);
const key=v=>typeof v==='string'&&/^[a-f0-9]{64}$/.test(v);
const flag=v=>typeof v==='boolean';
const label=v=>typeof v==='string'&&/^[a-zA-Z0-9][a-zA-Z0-9._-]{1,79}$/.test(v)&&
  !v.includes('..')&&!/private|credential|secret|password|token|deepseek/i.test(v);
function route(value){
  only(value,['project','repo','from','to','source']);
  const {project,repo,from,to,source}=value;
  const device=v=>label(v)&&/^[a-z][a-z0-9_-]{1,31}$/.test(v);
  check(label(project)&&label(repo)&&device(from)&&device(to)&&from!==to&&['terminal','screen'].includes(source));
  return {project,repo,from,to,source};
}
function routes(list){
  only(list,['routes']);
  check(Array.isArray(list.routes)&&list.routes.length<=64);
  const seen=new Set();
  return list.routes.map(value=>{
    only(value,['route','grant','files','side','busy','offer']);
    const r=route(value.route),name=JSON.stringify(r);
    const {grant,files,side,busy,offer}=value;
    check(key(grant)&&flag(files)&&(!files||r.source==='screen')&&
      ['host','viewer'].includes(side)&&flag(busy)&&!seen.has(name));
    seen.add(name);
    if(offer!==null){
      only(offer,['host','link','target','files','direct']);
      check(side==='viewer'&&busy&&id(offer.link)&&id(offer.target)&&key(offer.host)&&
        flag(offer.direct)&&flag(offer.files)&&(!offer.files||files));
    }
    return {route:r,grant,files,side,busy,offer};
  });
}

function exchangeKeys(){
  const {publicKey,privateKey}=crypto.generateKeyPairSync('x25519');
  const hex=Buffer.from(publicKey.export({format:'jwk'}).x,'base64url').toString('hex');
  return {hex,derive(peer,context){
    check(key(peer)&&peer!==hex,'denied');
    const remote=crypto.createPublicKey({format:'jwk',key:{
      kty:'OKP',crv:'X25519',x:Buffer.from(peer,'hex').toString('base64url'),
    }});
    const shared=crypto.diffieHellman({privateKey,publicKey:remote});
    const hash=crypto.createHash('sha256').update(JSON.stringify(['crush.control/1',context])).digest();
    const derive=purpose=>Buffer.from(crypto.hkdfSync('sha256',shared,hash,purpose,32));
    try{
      const host=derive('host'),viewer=derive('viewer');
      const code=derive('compare').subarray(0,5).toString('hex').toUpperCase();
      const direct=derive('direct');
      return {code,host,viewer,direct,clear(){for(const k of [host,viewer,direct])k.fill(0);}};
    }finally{shared.fill(0);}
  }};
}

class Cipher{
  #send;
  #receive;
  #sent=0;
  #received=0;
  #live=true;
  #encoding;
  constructor(keys,host,direct=false){
    this.#encoding=direct?'base64url':'hex';
    this.#send=host?keys.host:keys.viewer;
    this.#receive=host?keys.viewer:keys.host;
  }
  #nonce(seq){
    const iv=Buffer.alloc(12);
    iv.writeUInt32BE(seq,8);
    return iv;
  }
  seal(data){
    check(this.#live&&this.#sent<0xffffffff,'stale');
    const seq=++this.#sent;
    const cipher=crypto.createCipheriv('aes-256-gcm',this.#send,this.#nonce(seq));
    const body=Buffer.concat([cipher.update(JSON.stringify(data),'utf8'),cipher.final(),cipher.getAuthTag()]);
    return {seq,body:body.toString(this.#encoding)};
  }
  open(packet,max){
    only(packet,['seq','body']);
    const {seq,body}=packet;
    check(this.#live&&seq===this.#received+1&&seq<=0xffffffff&&typeof body==='string'&&
      body.length<=max&&body.length>=(this.#encoding==='hex'?60:40),'denied');
    const data=Buffer.from(body,this.#encoding);
    check(data.toString(this.#encoding)===body,'denied');
    const decipher=crypto.createDecipheriv('aes-256-gcm',this.#receive,this.#nonce(seq));
    decipher.setAuthTag(data.subarray(-16));
    const plain=Buffer.concat([decipher.update(data.subarray(0,-16)),decipher.final()]);
    this.#received=seq;
    return JSON.parse(plain.toString('utf8'));
  }
  destroy(){this.#live=false;this.#send.fill(0);this.#receive.fill(0);}
}
module.exports={nonce,id,key,flag,route,routes,exchangeKeys,Cipher};

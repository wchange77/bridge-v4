'use strict';
const http=require('node:http');
const path=require('node:path');
const fs=require('node:fs');
const crypto=require('node:crypto');
const {check,only}=require('../../packages/protocol/index.cjs');
const {origin:privateOrigin}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {nonce,validId}=require('./room.cjs');
const {roles,codeOf}=require('./gateway.cjs');

const files=new Map([
  ['/',['index.html','text/html']],['/app.js',['app.js','text/javascript']],
  ['/app.css',['app.css','text/css']],['/icon.svg',['icon.svg','image/svg+xml']],
  ['/phone/',['index.html','text/html']],['/phone/app.webmanifest',['app.webmanifest','application/manifest+json']],
  ['/phone/sw.js',['sw.js','text/javascript']],['/phone/mark.png',['crush.png','image/png']],
]);
const requestTypes=new Set(['/pair','/open','/leave','/api']);
function endpoint(value,cloud){
  if(!value){check(!cloud,'transport');return null;}
  check(typeof value==='string'&&/^https:\/\/[^/?#@\\%\s]+$/.test(value)&&value.length<=250,'transport');
  const url=new URL(value);
  check(url.origin===value&&url.hostname!=='localhost'&&!url.hostname.endsWith('.'),'transport');
  if(!cloud&&!url.hostname.endsWith('.ts.net')&&!url.hostname.endsWith('.local')){
    try{privateOrigin(value);}catch{check(false,'transport');}
  }
  return url;
}
function secure(res){
  res.setHeader('Cache-Control','private, no-store');
  res.setHeader('Pragma','no-cache');
  res.setHeader('X-Frame-Options','DENY');
  res.setHeader('X-Content-Type-Options','nosniff');
  res.setHeader('Cross-Origin-Opener-Policy','same-origin');
  res.setHeader('Cross-Origin-Resource-Policy','same-origin');
  res.setHeader('Referrer-Policy','no-referrer');
  res.setHeader('Permissions-Policy','camera=(), microphone=(), geolocation=(), display-capture=()');
  res.setHeader('Content-Security-Policy',"default-src 'none'; script-src 'self'; style-src 'self'; manifest-src 'self'; worker-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; object-src 'none'");
}
function reply(res,status,data){
  if(res.destroyed||res.writableEnded)return;
  res.writeHead(status,{'Content-Type':'application/json; charset=utf-8'});
  res.end(JSON.stringify(data));
}
function hasOne(req,name,value){
  const values=req.headersDistinct[name];
  return values?.length===1&&values[0]===value;
}
async function body(req){
  const size=Number(req.headers['content-length']);
  check(Number.isSafeInteger(size)&&size>0&&size<=16384&&!req.headers['transfer-encoding']&&!req.headers['content-encoding'],'invalid');
  const all=[];let total=0;
  for await(const chunk of req){
    total+=chunk.length;
    check(total<=size);
    all.push(chunk);
  }
  check(total===size);
  return JSON.parse(new TextDecoder('utf8',{fatal:true}).decode(Buffer.concat(all)));
}
function denied(res){reply(res,403,{ok:false,error:'denied'});}
const duration=60*60*1000;
class Mobile{
  #gateway;
  #room;
  #origin;
  #server;
  #cookie;
  #secure;
  #codes=new Map();
  #sessions=new Map();
  #attempts=[];
  #closing=false;
  #timer;
  constructor(gateway,room,{external,cloud=false}={}){
    this.#gateway=gateway;
    this.#room=room;
    this.#origin=endpoint(external,cloud);
    this.#secure=!!this.#origin;
    this.#cookie=this.#secure?'__Host-crush':'crushLocal';
    this.mode=cloud?'cloud':'private';
    this.#server=http.createServer({maxHeaderSize:4096,headersTimeout:5000,requestTimeout:10000,
      keepAliveTimeout:3000,connectionsCheckingInterval:2000},(req,res)=>{
      secure(res);
      this.#handle(req,res).catch(e=>{
        const error=codeOf(e);
        if(['denied','stale','disabled','private','mismatch','integrity'].includes(error))
          reply(res,403,{ok:false,error});
        else reply(res,400,{ok:false,error});
      });
    });
    this.#server.maxConnections=32;
    this.#server.on('upgrade',(_,sock)=>sock.destroy());
    this.#server.on('connect',(_,sock)=>sock.destroy());
    this.#server.on('clientError',(_,sock)=>sock.destroy());
    this.#server.setTimeout(20000);
  }
  async listen(port=0){
    check(Number.isInteger(port)&&port>=0&&port<=65535);
    await new Promise((resolve,reject)=>{
      this.#server.once('error',reject);
      this.#server.listen(port,'127.0.0.1',()=>{this.#server.removeListener('error',reject);resolve();});
    });
    const local=this.#server.address().port;
    this.#origin??=new URL('http://127.0.0.1:'+local);
    this.#timer=setInterval(()=>this.#clean(),10000);
    this.#timer.unref();
    return {port:local,origin:this.#origin.origin,mode:this.mode};
  }
  #clean(){
    const now=Date.now();
    this.#attempts=this.#attempts.filter(t=>t>now-60000);
    for(const [pin,c] of this.#codes)if(now<c.created||now>=c.until)this.#codes.delete(pin);
    for(const [token,s] of this.#sessions)if(now<s.lease.created||now>=s.lease.until){
      this.#sessions.delete(token);
      void this.#gateway.revoke(s.lease);
    }
  }
  issue(role='view'){
    this.#clean();
    check(this.#server.listening&&!this.#closing&&roles.includes(role)&&this.#codes.size<8,'denied');
    this.#room.current();
    const code=crypto.randomBytes(8).toString('hex');
    const created=Date.now();
    this.#codes.set(code,{role,created,until:created+120000});
    return code;
  }
  list(){
    this.#clean();
    return [...this.#sessions.values()].map(({id,lease})=>({id,role:lease.role,until:lease.until}));
  }
  async revoke(id){
    for(const [token,s] of this.#sessions)if(s.id===id){
      this.#sessions.delete(token);
      return this.#gateway.revoke(s.lease);
    }
    check(false,'missing');
  }
  #name(tab){
    // Cookies are shared across ports. A separate per-tab proof stays in the web origin.
    const label=crypto.createHash('sha256').update(JSON.stringify([this.#origin.origin,tab])).digest('hex').slice(0,16);
    return this.#cookie+'-'+label;
  }
  #setCookie(res,tab,token){
    const age=token?Math.floor(duration/1000):0;
    res.setHeader('Set-Cookie',this.#name(tab)+'='+token+'; Path=/; HttpOnly; SameSite=Strict; Max-Age='+age+(this.#secure?'; Secure':''));
  }
  #lookup(req,tab){
    const value=req.headers.cookie;
    if(!value||!hasOne(req,'cookie',value))return;
    const prefix=this.#name(tab)+'=';
    const tokens=value.split(';').map(x=>x.trim()).filter(x=>x.startsWith(prefix));
    if(tokens.length!==1)return;
    const found=this.#sessions.get(tokens[0].slice(prefix.length));
    return found?.tab===tab?found:undefined;
  }
  async #handle(req,res){
    const {url}=req;
    if(this.#closing||req.socket.remoteAddress!=='127.0.0.1'||!this.#origin||!hasOne(req,'host',this.#origin.host)||
      req.headers.authorization||req.headers['transfer-encoding']||
      (req.headers['sec-fetch-site']&&!['same-origin','none'].includes(req.headers['sec-fetch-site'])))return denied(res);
    if(req.method==='GET'&&files.has(url)&&!req.headers['content-length']){
      const [name,type]=files.get(url);
      const binary=type==='image/png';
      const base=binary?path.resolve(__dirname,'../../assets'):path.join(__dirname,'web');
      const data=await fs.promises.readFile(path.join(base,name));
      if(url==='/phone/sw.js')res.setHeader('Service-Worker-Allowed','/phone/');
      res.writeHead(200,{'Content-Type':binary?type:type+'; charset=utf-8'});
      res.end(data);
      return;
    }
    if(req.method!=='POST'||!requestTypes.has(url)||!hasOne(req,'origin',this.#origin.origin)||
      !hasOne(req,'content-type','application/json')||!hasOne(req,'x-crush','1'))return denied(res);
    const tab=req.headers['x-crush-tab'];
    if(!validId(tab)||!hasOne(req,'x-crush-tab',tab))return denied(res);
    const input=await body(req);
    this.#clean();
    const session=this.#lookup(req,tab);
    if(url==='/pair'){
      only(input,['code']);
      check(!session&&this.#attempts.length<8&&this.#sessions.size<16,'denied');
      this.#attempts.push(Date.now());
      check(typeof input.code==='string'&&/^[0-9a-f]{16}$/.test(input.code),'denied');
      const request=this.#codes.get(input.code);
      if(!request)return denied(res);
      this.#codes.delete(input.code);
      const id=nonce().slice(0,12);
      const grant=this.#gateway.grant({via:'mobile',actor:this.#room.tag('browser',id),role:request.role,ttl:duration});
      try{
        await this.#gateway.call(grant,{op:'state'});
        check(!this.#closing&&!res.destroyed,'denied');
      }catch(e){await this.#gateway.revoke(grant);throw e;}
      const token=crypto.randomBytes(32).toString('hex'),csrf=nonce();
      this.#sessions.set(token,{lease:grant,csrf,id,tab});
      this.#setCookie(res,tab,token);
      return reply(res,200,{ok:true,data:{csrf,id,until:grant.until,mode:this.mode}});
    }
    if(!session)return denied(res);
    const {lease,csrf,id}=session;
    if(url==='/open'){
      only(input,[]);
      this.#gateway.assert(lease);
      return reply(res,200,{ok:true,data:{csrf,id,until:lease.until,mode:this.mode}});
    }
    if(!hasOne(req,'x-crush-session',csrf))return denied(res);
    if(url==='/leave'){
      only(input,[]);
      this.#setCookie(res,tab,'');
      const status=await this.revoke(id);
      return reply(res,200,{ok:true,data:{status}});
    }
    const current=()=>!this.#closing&&this.#lookup(req,tab)===session&&!res.destroyed;
    const data=await this.#gateway.call(lease,input,current);
    check(current(),'denied');
    reply(res,200,{ok:true,data});
  }
  async close(){
    if(this.#closing)return;
    this.#closing=true;
    clearInterval(this.#timer);
    this.#codes.clear();
    this.#sessions.clear();
    if(this.#server.listening)await new Promise(resolve=>{
      this.#server.close(resolve);
      this.#server.closeAllConnections();
    });
  }
}
module.exports={Mobile,endpoint};

'use strict';
const http=require('node:http');
const fs=require('node:fs');
const path=require('node:path');
const crypto=require('node:crypto');
const {check,only}=require('../../packages/protocol/index.cjs');
const {privateDirectory}=require('../../packages/session-core/index.cjs');
const {packet}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const nonce=()=>crypto.randomBytes(16).toString('hex');
const validId=id=>typeof id==='string'&&/^[a-f0-9]{32}$/.test(id);

class LocalPort{
  #server;
  #secret=crypto.randomBytes(32).toString('hex');
  #seen=new Map();
  #closed=false;
  #file;
  #description;
  #name;
  #handle;
  #code;
  constructor(name,handle,code){
    check(['messages','control','workflow'].includes(name));
    this.#name=name;
    this.#handle=handle;
    this.#code=code;
    this.#server=http.createServer({maxHeaderSize:2048,requestTimeout:5000,headersTimeout:4000,connectionsCheckingInterval:1000},
      (req,res)=>this.#receive(req,res).catch(()=>{
        if(!res.writableEnded&&!res.destroyed){res.writeHead(403,{'Cache-Control':'no-store'});res.end();}
      }));
    this.#server.on('clientError',(_,sock)=>sock.destroy());
    this.#server.on('upgrade',(_,sock)=>sock.destroy());
    this.#server.maxConnections=24;
    this.#server.setTimeout(20000);
  }
  #exclusive(root){
    for(const name of fs.readdirSync(root)){
      if(!name.startsWith(this.#name+'-'))continue;
      const match=/^(?:messages|control|workflow)-([1-9][0-9]{0,9})-([a-f0-9]{32})\.ipc$/.exec(name);
      if(!match||path.join(root,name)===this.#file)continue;
      try{process.kill(Number(match[1]),0);}catch(e){if(e.code==='ESRCH')continue;}
      check(false,'occupied');
    }
  }
  async listen(){
    check(!this.#closed&&!this.#server.listening&&!this.#file,'occupied');
    const root=privateDirectory();
    this.#exclusive(root);
    await new Promise((resolve,reject)=>{
      this.#server.once('error',reject);
      this.#server.listen(0,'127.0.0.1',()=>{this.#server.removeListener('error',reject);resolve();});
    });
    const id=nonce();
    const target=path.join(root,this.#name+'-'+process.pid+'-'+id+'.ipc');
    const description=JSON.stringify({version:1,id,pid:process.pid,port:this.#server.address().port,key:this.#secret});
    try{
      fs.writeFileSync(target,description,{mode:0o600,flag:'wx'});
      this.#file=target;
      this.#description=description;
      this.#exclusive(root);
    }catch(error){await this.close();throw error;}
  }
  get active(){return this.#live();}
  #live(){
    if(this.#closed||!this.#file)return false;
    try{
      const st=fs.lstatSync(this.#file);
      return st.isFile()&&st.nlink===1&&(!process.getuid||st.uid===process.getuid()&&(st.mode&0o077)===0)
        &&st.size===this.#description.length&&fs.readFileSync(this.#file,'utf8')===this.#description;
    }catch{return false;}
  }
  async #receive(req,res){
    const control=this.#name==='control',tag=this.#name==='messages'?'':this.#name+'/';
    const size=Number(req.headers['content-length']);
    check(this.#live()&&req.socket.remoteAddress==='127.0.0.1'&&req.method==='POST'&&req.url==='/local'&&
      req.headers.host==='127.0.0.1:'+this.#server.address().port&&req.headersDistinct.host?.length===1&&
      req.headersDistinct['content-length']?.length===1&&req.headersDistinct['content-type']?.length===1&&
      req.headers['content-type']==='application/octet-stream'&&!['origin','cookie','sec-fetch-site','transfer-encoding','content-encoding']
        .some(name=>Object.hasOwn(req.headers,name))&&
      Number.isInteger(size)&&size>=30&&size<=(control?524288:16384));
    const bytes=[];
    for await(const part of req)bytes.push(part);
    const data=packet(this.#secret,tag+'request',Buffer.concat(bytes),true);
    only(data,['id','kind','input','now']);
    const {now,id,kind,input}=data;
    const at=Date.now();
    for(const [key,until] of this.#seen)if(at>until)this.#seen.delete(key);
    check(Number.isSafeInteger(now)&&now<=at+1000&&at-now<(control?1200:15000)&&validId(id)&&
      !this.#seen.has(id)&&this.#seen.size<1024,'denied');
    this.#seen.set(id,now+(control?2500:16000));
    if(this.#name!=='messages')check(kind===this.#name,'denied');
    const current=()=>this.#live()&&!res.destroyed;
    let answer;
    try{
      const result=await this.#handle(kind,input,current,at);
      answer={ok:true,data:result};
    }catch(e){answer={ok:false,error:this.#code(e)};}
    check(current(),'denied');
    const out=packet(this.#secret,tag+'response/'+id,answer);
    check(out.length<=524288);
    res.writeHead(200,{'Content-Type':'application/octet-stream','Cache-Control':'no-store','Connection':'close'});
    res.end(out);
  }
  async close(){
    if(this.#closed)return;
    if(this.#live())fs.unlinkSync(this.#file);
    this.#closed=true;
    if(this.#server.listening)await new Promise(resolve=>{
      this.#server.close(resolve);
      this.#server.closeAllConnections();
    });
    this.#seen.clear();
  }
}

module.exports={LocalPort};

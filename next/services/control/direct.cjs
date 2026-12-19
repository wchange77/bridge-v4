'use strict';
const net=require('node:net');
const {createHmac,randomBytes,timingSafeEqual}=require('node:crypto');
const {check}=require('../../packages/protocol/index.cjs');
const {origin}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');

const LIMIT=460800;
function endpoint(value){
  check(typeof value==='string'&&/^(?:\[[0-9a-fA-F:]+\]|[0-9.]+):[1-9][0-9]{3,4}$/.test(value));
  const base=origin('https://'+value);
  const host=base.hostname.replace(/^\[|\]$/g,'');
  const port=Number(base.port);
  check(net.isIP(host)&&base.host===value&&port>=1024&&port<=65535);
  return {host,port};
}
function mac(key,side,challenge){
  return createHmac('sha256',key).update('crush.control.direct/1/'+side).update(challenge).digest();
}

// Only the two local launchers choose addresses. The vessel cannot suggest
// a listener, redirect a client or activate the direct path on its own.
class Direct{
  #key;
  #host;
  #server;
  #socket;
  #timer;
  #closed=false;
  #ready=false;
  #started=performance.now();
  #body=Buffer.alloc(0);
  #waiting=false;
  #next=null;
  constructor(address,key,host){
    const target=endpoint(address);
    this.#host=host;
    this.#key=key;
    if(host){
      this.#server=net.createServer(socket=>{
        if(this.#closed||this.#socket){socket.destroy();return;}
        this.#connect(socket);
      });
      this.#server.maxConnections=1;
      this.#server.on('error',()=>this.close());
      this.#server.once('listening',()=>{if(this.#closed&&this.#server.listening)this.#server.close();});
      this.#server.listen({...target,exclusive:true});
    }else{
      const dial=()=>{
        if(this.#closed)return;
        const socket=net.createConnection(target);
        this.#socket=socket;
        socket.setTimeout(1500,()=>socket.destroy());
        function refused(){}
        const failed=()=>{
          socket.destroy();
          if(this.#closed||socket!==this.#socket||this.#ready)return;
          this.#socket=null;
          if(performance.now()-this.#started>3400){this.close();return;}
          this.#timer=setTimeout(dial,100);
        };
        socket.on('error',refused);
        socket.once('close',failed);
        socket.once('connect',()=>{
          socket.removeListener('error',refused);
          socket.removeListener('close',failed);
          this.#connect(socket);
        });
      };
      dial();
    }
  }
  #connect(socket){
    if(this.#closed){socket.destroy();return;}
    this.#socket=socket;
    socket.setNoDelay(true);
    socket.setTimeout(3500,()=>this.close());
    socket.once('error',()=>this.close());
    socket.once('close',()=>this.close());
    const own=randomBytes(32);
    let expected;
    socket.write(own);
    socket.on('data',part=>{
      try{
        check(!this.#closed&&this.#body.length+part.length<=LIMIT+256);
        this.#body=Buffer.concat([this.#body,part]);
        if(!this.#ready){
          if(!expected){
            if(this.#body.length<32)return;
            const peer=this.#body.subarray(0,32);
            const challenge=Buffer.concat(this.#host?[own,peer]:[peer,own]);
            this.#body=this.#body.subarray(32);
            expected=mac(this.#key,this.#host?'viewer':'host',challenge);
            socket.write(mac(this.#key,this.#host?'host':'viewer',challenge));
          }
          if(this.#body.length<32)return;
          check(timingSafeEqual(expected,this.#body.subarray(0,32)),'denied');
          this.#ready=true;
          // Waiting for a local dialog can legitimately stop screen output.
          // Acknowledgements still have a deadline, as do vessel authorizations.
          socket.setTimeout(0);
          socket.setKeepAlive(true,1500);
          this.#server?.close();
          this.#body=this.#body.subarray(32);
        }
        while(this.#body.length>=4){
          const length=this.#body.readUInt32BE(0);
          check(length<=LIMIT);
          if(this.#body.length<length+4)return;
          if(length===0){
            check(this.#waiting);
            this.#waiting=false;
            socket.setTimeout(0);
          }else{
            check(!this.#next);
            const packet=JSON.parse(this.#body.subarray(4,4+length).toString('utf8'));
            check(packet&&typeof packet==='object');
            this.#next=packet;
          }
          this.#body=this.#body.subarray(4+length);
        }
      }catch{this.close();}
    });
  }
  get available(){return !this.#closed&&this.#ready&&!this.#waiting;}
  exchange(packet){
    check(!this.#closed&&(this.#ready||performance.now()-this.#started<3500),'disconnected');
    if(packet){
      check(this.available,'occupied');
      const data=Buffer.from(JSON.stringify(packet));
      check(data.length<=LIMIT,'overflow');
      const head=Buffer.alloc(4);
      head.writeUInt32BE(data.length);
      this.#waiting=true;
      this.#socket.setTimeout(3500);
      this.#socket.write(Buffer.concat([head,data]));
    }
    const incoming=this.#next;
    if(incoming){
      this.#next=null;
      this.#socket.write(Buffer.alloc(4));
    }
    return incoming;
  }
  close(){
    if(this.#closed)return;
    this.#closed=true;
    clearTimeout(this.#timer);
    if(this.#server?.listening)this.#server.close();
    this.#socket?.destroy();
    this.#body=Buffer.alloc(0);
    this.#next=null;
  }
}
module.exports={Direct,endpoint};

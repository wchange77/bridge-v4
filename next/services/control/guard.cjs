'use strict';
const {check,only}=require('../../packages/protocol/index.cjs');
const {nonce,id,flag}=require('./crypto.cjs');
const FRESH=1200;
const quality=['economy','balanced','detail'];
const unit=n=>Number.isFinite(n)&&n>=0&&n<=1;
const keyCode=/^(?:Key[A-Z]|Digit[0-9]|F(?:[1-9]|1[012])|Enter|Escape|Tab|Space|Backspace|Delete|Insert|Home|End|PageUp|PageDown|Arrow(?:Up|Down|Left|Right)|(?:Shift|Control|Alt|Meta)Left|Minus|Equal|Bracket(?:Left|Right)|Backslash|Semicolon|Quote|Backquote|Comma|Period|Slash)$/;
const clock=()=>({wall:Date.now(),mono:performance.now()});
function fresh(stamp,now){
  return !!stamp&&['mono','wall'].every(k=>now[k]>=stamp[k]&&now[k]-stamp[k]<FRESH);
}

function events(source,list){
  check(Array.isArray(list)&&list.length<=64&&Buffer.byteLength(JSON.stringify(list))<=8192);
  for(const e of list){
    if(source==='terminal'){
      only(e,['kind','text']);
      check(e.kind==='write'&&typeof e.text==='string'&&e.text.length>0&&e.text.length<=2048&&e.text.isWellFormed());
    }else{
      switch(e?.kind){
        case 'move':only(e,['kind','x','y']);check(unit(e.x)&&unit(e.y));break;
        case 'button':
          only(e,['kind','button','down','x','y']);
          check(unit(e.x)&&unit(e.y)&&[0,1,2].includes(e.button)&&flag(e.down));break;
        case 'key':
          only(e,['kind','code','down']);
          check(typeof e.code==='string'&&keyCode.test(e.code)&&flag(e.down));break;
        case 'scroll':
          only(e,['kind','dx','dy']);
          check([e.dx,e.dy].every(d=>Number.isFinite(d)&&Math.abs(d)<=2000));break;
        default:check(false);
      }
    }
  }
}

function sample(source,frame){
  if(source==='terminal'){
    only(frame,['kind','text','offset','cols','rows']);
    check(frame.kind==='terminal'&&typeof frame.text==='string'&&frame.text.isWellFormed()&&
      frame.text.length<=32768&&Number.isSafeInteger(frame.offset)&&frame.offset>=0&&
      Number.isInteger(frame.cols)&&frame.cols>=20&&frame.cols<=256&&
      Number.isInteger(frame.rows)&&frame.rows>=4&&frame.rows<=120);
  }else{
    only(frame,['kind','jpeg','width','height','display','quality']);
    const {jpeg,width,height,display}=frame;
    check(frame.kind==='screen'&&typeof jpeg==='string'&&jpeg.length<=286720&&jpeg.length%4===0&&
      /^\/9j\/[a-zA-Z0-9+/]*={0,2}$/.test(jpeg)&&
      [width,height].every(n=>Number.isInteger(n)&&n>0&&n<=4096)&&width*height<=4096*2160&&
      Number.isInteger(display)&&display>0&&display<=64&&quality.includes(frame.quality));
    const bytes=Buffer.from(jpeg,'base64');
    check(bytes.length>4&&bytes.readUInt16BE(bytes.length-2)===0xffd9&&bytes.toString('base64')===jpeg);
  }
}

class HostGate{
  #source;
  #now;
  #issued=new Map();
  #epoch=nonce();
  #serial=0;
  #active;
  #last=0;
  #release=false;
  constructor(source,now=clock){
    check(['terminal','screen'].includes(source));
    this.#source=source;
    this.#now=now;
  }
  pause(){
    if(this.#active)this.#release=true;
    this.#active=null;
    this.#epoch=nonce();
    this.#issued.clear();
  }
  get armed(){
    if(this.#active&&!fresh(this.#active,this.#now()))this.pause();
    return !!this.#active;
  }
  get until(){return this.armed?this.#active.wall+FRESH:0;}
  get release(){
    const release=this.#release;
    this.#release=false;
    return release;
  }
  publish(frame,captured){
    sample(this.#source,frame);
    const now=this.#now();
    const age=now.wall-captured;
    check(Number.isSafeInteger(captured)&&age>=0&&age<FRESH,'stale');
    const armed=this.armed;
    for(const [token,entry] of this.#issued)if(!fresh(entry,now))this.#issued.delete(token);
    while(this.#issued.size>=64)this.#issued.delete(this.#issued.keys().next().value);
    const proof=nonce();
    this.#issued.set(proof,{wall:captured,mono:now.mono-age,serial:++this.#serial});
    return {epoch:this.#epoch,proof,armed,frame};
  }
  receive(message){
    only(message,['epoch','proof','action','events']);
    const {epoch,proof,action,events:list}=message;
    check(id(epoch)&&id(proof)&&['arm','hold','release'].includes(action));
    events(this.#source,list);
    check(action==='hold'||!list.length);
    const armed=this.armed;
    if(epoch!==this.#epoch)return [];
    const entry=this.#issued.get(proof);
    if(action==='release'||!entry||entry.serial<this.#last||!fresh(entry,this.#now())){
      this.pause();return [];
    }
    if(!armed&&action!=='arm')return [];
    this.#last=entry.serial;
    this.#active=entry;
    return list;
  }
}

class ViewerGate{
  #source;
  #now;
  #displayed;
  #sent;
  #epoch;
  #retiredScreen;
  #frames=new Map();
  #armed=false;
  #arming=false;
  #release;
  #active;
  constructor(source,now=clock){
    check(['terminal','screen'].includes(source));
    this.#source=source;
    this.#now=now;
  }
  #clear(){
    this.#armed=this.#arming=false;
    this.#frames.clear();
    this.#displayed=this.#sent=this.#active=null;
  }
  pause(){
    if(this.#displayed){
      this.#release={epoch:this.#epoch,proof:this.#displayed,action:'release',events:[]};
      // An in-flight screen from this epoch cannot authorize another arm.
      // Before the first presentation no release is sent, so keep that epoch usable.
      if(this.#source==='screen')this.#retiredScreen=this.#epoch;
    }
    this.#clear();
  }
  get armed(){
    if(this.#displayed&&!fresh(this.#frames.get(this.#displayed),this.#now()))this.pause();
    return this.#armed;
  }
  get until(){return this.armed?this.#active.wall+FRESH:0;}
  get arming(){return this.#arming;}
  receive(message){
    only(message,['epoch','proof','armed','frame']);
    const {epoch,proof,armed,frame}=message;
    check(id(epoch)&&id(proof)&&flag(armed)&&!this.#frames.has(proof));
    sample(this.#source,frame);
    const now=this.#now();
    if(epoch===this.#epoch&&this.#displayed&&!fresh(this.#frames.get(this.#displayed),now))this.pause();
    if(epoch===this.#retiredScreen)return null;
    if(epoch!==this.#epoch){
      this.#clear();
      this.#epoch=epoch;
      this.#release=null;
    }
    if(this.#armed&&!armed)this.#clear();
    if(armed&&this.#arming&&this.#sent){
      this.#armed=true;this.#arming=false;
    }
    for(const [token,entry] of this.#frames)if(!fresh(entry,now))this.#frames.delete(token);
    check(this.#frames.size<64,'overflow');
    this.#frames.set(proof,now);
    return {proof,frame};
  }
  feedback({shown,action='hold',events:list=[]}={}){
    check(['arm','hold','release'].includes(action));
    events(this.#source,list);
    if(action==='release')this.pause();
    if(this.#release){
      const message=this.#release;this.#release=null;
      return message;
    }
    if(!shown||action==='release')return null;
    check(id(shown));
    if(this.#displayed&&!fresh(this.#frames.get(this.#displayed),this.#now())){
      this.pause();
      return this.feedback();
    }
    const stamp=this.#frames.get(shown);
    // A late paint can refer to a frame retired by a pause or a new epoch.
    // Once fully disarmed, drop that acknowledgement and its input without
    // retiring the newer, still unpresented frames behind it.
    if(!stamp&&!this.#displayed&&!this.#armed&&!this.#arming)return null;
    if(!fresh(stamp,this.#now())){
      this.pause();
      return this.feedback();
    }
    if(this.#active&&stamp.mono<this.#active.mono){this.pause();return this.feedback();}
    this.#active=stamp;
    this.#displayed=shown;
    if(action==='arm'){
      check(!this.#armed&&!this.#arming&&!list.length,'denied');
      this.#arming=true;
      this.#sent=shown;
    }else if(!this.armed&&!this.#arming){
      check(!list.length,'denied');
      return null;
    }
    check(!list.length||this.armed,'denied');
    return {epoch:this.#epoch,proof:shown,action,events:list};
  }
}
module.exports={HostGate,ViewerGate,FRESH,events,sample,quality,clock,fresh};

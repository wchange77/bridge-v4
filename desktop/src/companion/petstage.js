import { assets } from 'virtual:bridge-companion';
import { animalTypes } from './clothes.ts';
import { layers } from './layers.js';

function petTextures(pack){
 const info=pack.model,critters=new Map()
 return function load(k){
  if(!critters.has(k))critters.set(k,(async()=>{
   const data=info.map[k],parts={},joints={}
   for(const joint of info.physics)if(joint.name.startsWith(k+'/'))joints[joint.name.split('/')[1]]=joint
   await Promise.all(info.layers.filter(l=>l.path===k).map(async l=>{
    const img=await pack.texture(l)
    parts[l.name.split('/')[1]]={img,x:l.x,y:l.y}
   }))
   return {key:k,parts,joints,data,floor:({goldie:1219,shiba:1205,collie:1218,samoyed:1218})[k]||1196,phase:Object.keys(animalTypes).indexOf(k)*.62}
  })())
  return critters.get(k)
 }
}
function restingPet(key){return {key,pose:{},look:{x:0,y:0},mode:'active',over:false,last:-100,dt:.03}}
function drawCompanion(g,art,state,t){
 const {key,pose,mode,over,last,dt,look}=state
 const dog=animalTypes[key].kind==='dog',flop=key==='goldie'
 const since=t-last,wet=since>=0&&since<1.65
 const rest=mode==='rest'&&!wet
 const resting=rest?1:0
 const amplitude=wet?Math.sin(Math.min(1,since/1.3)*Math.PI):0
 const spring=(joint,target,tag=joint)=>{
  const s=pose[tag]??={x:target,v:0}
  const data=art.joints[joint]
  for(let i=0;i<4;i++){
   s.v+=((target-s.x)*data.stiffness-s.v*data.damping)*dt/4
   s.x+=s.v*dt/4
  }
  return s.x
 }
 const breath=Math.sin(t*(dog?2.25:1.98)+art.phase)
 const turn=spring('head',look.x,'turn')
 const nod=spring('head',look.y,'nod')
 const sleepy=spring('head',resting,'doze')
 const leap=spring('paws',amplitude*(dog?57:33)*(.42+.58*Math.pow(Math.sin(since*7),2)),'leap')
 const tilt=spring('head',.016*breath+turn*(key==='collie'?.22:.13)+amplitude*(dog?.18:-.21)+sleepy*.115)
 const wag=spring('tail',Math.sin(t*(key==='samoyed'?3.68:key==='shiba'?6.6:dog?5.75:1.9))*(dog?.155:.085)*(1-.8*sleepy)+amplitude*Math.sin(t*10)*.19)
 const flick=spring('ears',Math.pow(Math.max(0,Math.cos(t*1.76+art.phase)),21)*.075+amplitude*.088)
 const charm=spring('charm',-tilt*.6+Math.sin(t*2.78)*.075+amplitude*Math.sin(t*8)*.35)
 const close=(t+art.phase)%(dog?4.28:3.93)
 const face=rest?'sleep':'awake'
 const L=(id,x=0,y=0)=>{
  const u=art.parts[id]
  if(u)g.drawImage(u.img,u.x+x,u.y+y)
 }
 function pivot(x,y,angle,fn,dx=0,dy=0,sx=1,sy=1){
  g.save();g.translate(x+dx,y+dy);g.rotate(angle);g.scale(sx,sy);g.translate(-x,-y);fn();g.restore()
 }
 const scale=g.canvas.width/1000
 g.setTransform(1,0,0,1,0,0);g.clearRect(0,0,g.canvas.width,g.canvas.height)
 g.scale(scale,scale)
 g.imageSmoothingQuality='high'
 // A ground shadow is separate from the paw contact shadows.
 const base=424
 const shadow=g.createRadialGradient(0,0,0,0,0,1)
 shadow.addColorStop(0,'#1c110ac2');shadow.addColorStop(.62,'#15101484');shadow.addColorStop(1,'#13101500')
 g.save();g.translate(base+18,956);g.scale(311+leap*.38,36+leap*.14)
 g.fillStyle=shadow;g.fillRect(-1,-1,2,2);g.restore()
 const [tx,ty]=art.data.tail
 // The tip trails the root around a second articulated joint.
 g.save()
 g.translate(555,868-leap*.16-18*sleepy);g.rotate(wag+.024+sleepy*.69)
 g.scale(.655-.07*sleepy,.67-.07*sleepy);g.translate(-(tx-627),-(ty-627))
 L('tailBase')
 pivot(451,263,-.62*wag-.032*Math.cos(t*2.35),()=>L('tailEnd'))
 g.restore()
 const dy=breath*5+15*sleepy-leap*.26
 g.save();g.translate(base,946-leap*.7)
 g.scale(.923+sleepy*.055,.896-dy*.00155-sleepy*.27);g.translate(-333,-(art.floor-627))
 L('body')
 const raise=spring('paws',amplitude*Math.sin(Math.min(1,since/.93)*Math.PI)*24)
 for(const [i,[x,y]]of art.data.paw.entries()){
  const amount=i?raise:0
  pivot(x,y-627,amount*.004,()=>L('paw'+i),0,-amount)
 }
 const [bx,by]=art.data.charm
 pivot(bx,by-658,charm,()=>L('charm'))
 g.restore()
 g.save()
 g.translate(base+turn*24,552+dy+nod*11-leap*.47+sleepy*207)
 g.rotate(tilt);g.scale(.998-.01*Math.abs(turn),.958+.008*breath-.013*sleepy)
 g.translate(-322,-523+art.data.lift)
 for(const [i,[x,y]]of art.data.ears.entries()){
  const sign=i===0?-1:1
  const a=flop?sign*(-.004*leap+.018*breath):sign*((i?.67:1)*flick+.022*nod+.04*sleepy)*(key==='collie'?.62:1)
  pivot(x,y,a,()=>L(face+(i?'R':'L')))
 }
 L(face)
 if(face==='awake'){
  for(const [i,[x,y,r]]of art.data.eyes.entries()){
   pivot(x,y,0,()=>L('iris'+i),turn*.106*r,nod*.082*r)
   g.beginPath();g.arc(x-r*.18+turn*r*.08,y-r*.48+nod*.07*r,r*(over?.114:.072),0,Math.PI*2)
   g.fillStyle='#fffdf2e5';g.fill()
   // Flex each painted lid independently. Keep both the jaw and tongue in motion.
   const ease=(v,mid,half)=>Math.min(1,Math.max(0,(1-Math.abs(v-mid)/half)*2))
   const wink=key==='collie'&&i===0?ease(since,.75,.21):key==='samoyed'?ease(since,.58,.18):0
   const closed=Math.max(ease(close,.19+i*.012,.126),wink)
   if(closed){
    const {img,x:lx,y:ly}=art.parts['lid'+i],gap=(1-closed)*img.height*.5
    g.save();g.beginPath()
    g.rect(lx,ly,img.width,img.height*.5-gap+.6)
    g.rect(lx,ly+img.height*.5+gap-.6,img.width,img.height*.5-gap+.6)
    g.clip();L('lid'+i);g.restore()
   }
  }
  const [x,y]=art.data.mouth
  pivot(x,y-19,tilt*.2,()=>L('tongue'),0,0,1,1+(dog?.09:.045)*Math.sin(t*(dog?9:3.1)))
 }
 g.restore()
}

// 只解码选中的小伙伴，打开选择页时才准备另外五张缩略图。
let pack;
async function animal(key) {
  pack ??= assets['animals.k2d']().then(data=>petTextures(layers(data)));
  return (await pack)(key);
}

export async function petThumb(canvas,key) {
  try {
    const art=await animal(key);
    drawCompanion(canvas.getContext('2d'),art,restingPet(key),1);
  } catch { canvas.hidden=true; }
}

export function petStage(button,enabled) {
  const canvas=document.createElement('canvas');
  canvas.setAttribute('aria-hidden','true');
  canvas.width=canvas.height=340;
  button.append(canvas);
  button.hidden=true;
  const g=canvas.getContext('2d');
  let data,state,frame=0,last=0,clock=1,visible=false;
  function stop() { cancelAnimationFrame(frame); frame=0; }
  function awake() {
    return !!data && !button.hidden && !document.hidden && visible && enabled();
  }
  function wake() { if (!frame && awake()) frame=requestAnimationFrame(draw); }
  function draw(now) {
    frame=0;
    if (!awake()) return;
    if (now-last>=32) {
      state.dt=Math.min((now-last)/1000,.05);
      clock+=state.dt;
      last=now;
      drawCompanion(g,data,state,clock);
    }
    wake();
  }
  function greet() { if (awake()) {state.last=clock;wake();} }
  button.onclick=greet;
  button.addEventListener('pointerenter',()=>{ if (state) state.over=true; });
  button.addEventListener('pointerleave',()=>{ if (state) state.over=false; });
  document.addEventListener('pointermove',e=>{
    if (!awake() || e.pointerType==='touch') return;
    state.look.x=e.clientX/innerWidth*2-1;
    state.look.y=e.clientY/innerHeight*2-1;
  },{passive:true});
  document.addEventListener('visibilitychange',()=>document.hidden?stop():wake());
  new IntersectionObserver(([e])=>{
    visible=e.isIntersecting;
    if (visible) wake(); else stop();
  }).observe(button);

  function seat(place,choice) {
    if (!place || choice.petMode==='off') {
      stop(); button.hidden=true; state=data=null;
      return;
    }
    if (button.parentNode!==place) place.append(button);
    const key=choice.pet;
    const mode=choice.petMode;
    const on=enabled();
    if (state?.key===key && state.mode===mode && button.disabled===!on) return;
    stop();
    button.hidden=true; data=null;
    const current=restingPet(key);
    current.mode=mode;
    state=current;
    button.disabled=!on;
    button.title=animalTypes[key].name;
    button.setAttribute('aria-label',(on?'打招呼 · ':'')+button.title);
    animal(key).then(art=>{
      if (state!==current) return;
      drawCompanion(g,art,current,clock);
      data=art;
      button.hidden=false;
      wake();
    }).catch(()=>{ if (state===current) {state=data=null;button.hidden=true;} });
  }
  return {seat,greet};
}

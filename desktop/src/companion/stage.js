import { assets, player as loadPlayer } from 'virtual:bridge-companion';
import {team} from './clothes.ts';
import {viewFrame, applyCamera, adorn, stillImage} from './painting.js';

import { layers } from './layers.js';
import { mountTrims, glazing } from './ornaments.js';

const sketches = new Map();
const tag = new WeakMap();
export function paintPortrait(el, c) {
  const w = el.clientWidth, h = el.clientHeight;
  if (!w || !h) return;
  const scene = c.clothes[c.id].scene;
  const token = JSON.stringify([c.id, c.seat, c.crop, c.clothes[c.id], w, h]);
  if (tag.get(el) === token) return;
  tag.set(el, token);
  const still = el.querySelector('.vb-poster') ?? document.createElement('canvas');
  still.hidden = true;
  still.className = 'vb-poster';
  still.setAttribute('aria-hidden','true');
  if (!still.parentNode) el.prepend(still);
  const ratio = Math.min(2, 1440 / Math.max(w, h));
  still.width = Math.round(w*ratio);
  still.height = Math.round(h*ratio);
  if (assets[scene+'.webp']) assets[scene+'.webp']().then(url=>{
    if (tag.get(el) === token) el.style.backgroundImage = 'url("' + url + '")';
  }).catch(()=>{});
  if (!sketches.has(c.id)) {
    const source = assets[c.id+'-still.webp'];
    if (!source) return;
    sketches.set(c.id, source().then(async url=>{
      const img = new Image();
      img.src = url;
      await img.decode();
      return img;
    }));
  }
  sketches.get(c.id).then(img=>{
    if (tag.get(el) === token && stillImage(still, c, el.dataset.role, ratio, img)) still.hidden = false;
  }).catch(()=>{});
}

export function createStage(pick, report) {
  let player=null, canvas=null, host=null, id=null, session=0, busy=false, allowed=false;
  const windowArt=glazing();
  let trims=null,lastAim=-10000;
  let frame, signature='', sw=0, sh=0, raf=0, last=0, tickTime=0, stamp=0, action='rest';
  let px=0, py=0, lookX=0, lookY=0, nextBlink=2.6, blinkStart=-5, sway=0, velocity=0;
  const gazeClip=n=>Math.max(-1,Math.min(1,n));
  const stage=document.createElement('span'), wear=document.createElement('canvas');
  stage.className='vb-motion';
  stage.setAttribute('aria-hidden','true');
  stage.append(wear);
  const watch = new IntersectionObserver(entries => {
    for (const entry of entries) if (entry.target === host) {
      allowed=entry.isIntersecting;
      if (allowed) play(); else stop();
    }
  });
  const resize = new ResizeObserver(()=>{
    if (!host) return;
    sw=0;
    paintPortrait(host,pick());
    play();
  });

  function free(instance, node) {
    try { instance?.dispose(); } catch {}
    if (node?.dataset.backend === 'webgl2') {
      try { node.getContext('webgl2')?.getExtension('WEBGL_lose_context')?.loseContext(); } catch {}
    }
  }
  function release() {
    stop();
    trims?.dispose(); trims=null;
    free(player,canvas);
    canvas?.remove();
    player=canvas=null;
    sw=0;
  }
  function reportMode(value) {
    stage.dataset.backend=value;
    report(value);
  }
  function seat(place, enabled) {
    const c=pick();
    if (host!==place) {
      stop(); watch.disconnect(); resize.disconnect();
      host=place;
      if (host) { host.append(stage); watch.observe(host); resize.observe(host); }
      else stage.remove();
      allowed=!!host;
    }
    if (host) paintPortrait(host,c);
    const next = enabled && host ? c.id : '';
    windowArt.attach(next ? host : null);
    if (id!==next) {
      session++;
      release();
      id=next;
      signature='';
      action='rest'; sway=velocity=0;
      reportMode(next?'loading':'still');
    }
    if (id && !player && stage.dataset.backend==='loading') void init();
    play();
  }
  function stop() {
    cancelAnimationFrame(raf); raf=0;
    host?.classList.remove('vb-live');
  }
  function play() {
    if (!raf && player && host && allowed && !document.hidden) raf=requestAnimationFrame(draw);
  }
  function cue(code) {
    if (!player) return;
    action=code; stamp=performance.now();
    if (code==='blink') blinkStart=tickTime;
    if (code==='accept'||code==='hello') player.triggerBounce(.09);
    play();
  }
 function setCamera(w,h){
  const c=pick(),role=host.dataset.role,field=[c.id,role,c.seat,c.crop].join()
  if(sw===w&&sh===h&&field===signature)return
  signature=field;sw=w;sh=h;frame=viewFrame(w,h,c,role)
  player._layoutDirty=true
  stage.classList.toggle('vb-mirror',frame.flip)
  const view=player.k2d.VIEW0
  player.view.zoom=view.half*2*1.14*frame.s/h
  player.view.x=(view.cx-frame.x)*frame.s
  player.view.y=player.baseOffsetY+(view.cy-frame.y)*frame.s
  player.maxDpr=role==='art'?Math.min(1.5,1440/Math.max(w,h)):role==='avatar'?2.5:1.6
  const dpr=Math.min(devicePixelRatio||1,player.maxDpr)
  wear.width=Math.round(w*dpr);wear.height=Math.round(h*dpr)
 }
 function actuate(dt,now){
  const c=pick(),person=team[c.id],reading=c.attention==='read'
  tickTime+=dt*person.tempo
  const t=tickTime
  if(t>=nextBlink){blinkStart=t;nextBlink=t+3.1+1.65*(Math.sin(1.63*t)+1)*.5}
  const u=(t-blinkStart)/.205
  const lid=u>=0&&u<=1?Math.pow(Math.abs(2*u-1),1.12):1
  const span=Math.max(0,(now-stamp)/1000),envelope=Math.min(1,span*5)*Math.exp(-1.72*span)
  const phase=Math.sin(Math.min(span,1)*Math.PI*2)*envelope
  const breath=Math.sin(t*1.55)
  const alert=action==='alert'?envelope:0,look=action==='look'?envelope:0
  const nod=['nod','accept','hello'].includes(action)?phase:0
  const joy=action==='accept'||action==='hello'?envelope:0
  const say=action==='speak'||action==='accept'||action==='hello'
  const speaking=say&&span<1.15?Math.pow(Math.sin(10*span),2)*Math.sin(span*Math.PI/1.15):0
  const aimX=(c.seat==='right'?-1:1)*px
  lookX+=((reading?.35:aimX)-lookX)*(1-Math.exp(-dt*5));lookY+=((reading?-.9:py)-lookY)*(1-Math.exp(-dt*5))
  const poseInput={
   ParamAngleX:person.depth*(lookX*1.85+Math.sin(t*.74)*.65+look*1.3)+person.angle,
   ParamAngleY:person.depth*(lookY*1.16+breath*.48-nod*3.7-alert*.6)-(reading?2.55:.35),
   ParamAngleZ:Math.sin(t*.71)*.49-lookX*.4+look*.8+(reading?.90:0),
   ParamBodyAngleX:lookX*1.55+Math.sin(t*.54)*.88,
   ParamBodyAngleY:breath*.95-nod*.6,ParamBodyAngleZ:Math.sin(t*.81)*.66,
   ParamBodyLean:Math.sin(t*.64)*.055+alert*.13,
   ParamEyeBallX:lookX*.18+look*.105-.045,ParamEyeBallY:lookY*.145-.035*breath-(reading?.165:.04),
   ParamEyeLOpen:lid,ParamEyeROpen:lid,ParamEyeLSmile:joy*.8,ParamEyeRSmile:joy*.8,
   ParamBrowLY:alert*.33+look*.31+breath*.04,ParamBrowRY:alert*.31+look*.24+breath*.04,
   ParamBrowLAngle:-alert*.45,ParamBrowRAngle:-alert*.45,
   ParamMouthOpenY:speaking*.49,ParamMouthForm:joy*.5-alert*.18,ParamA:speaking*.54,ParamCheek:joy*.28
  }
  for(const [k,v] of Object.entries(poseInput))player.setParameter(k,v)
  windowArt.draw(c,sw,sh,t,lookX,lookY)
  player.update(dt);player.draw()
  const g=wear.getContext('2d'),w=wear.width,h=wear.height
  g.setTransform(1,0,0,1,0,0);g.clearRect(0,0,w,h)
  const swing=poseInput.ParamAngleZ*.23+poseInput.ParamAngleX*.082+phase*.35
  velocity+=(swing-sway)*dt*54-velocity*dt*8
  sway=gazeClip(sway+velocity*dt)
  const camera={...frame,flip:false}
  applyCamera(g,sw,sh,camera,w/sw)
  trims?.draw(g,player,t,dt,sway,lookX)
  adorn(g,c,player,t,sway)
 }
  function draw(now) {
    raf=0;
    if (!host?.isConnected || document.hidden || !allowed || !player) return stop();
    const w=host.clientWidth,h=host.clientHeight;
    if (!w||!h) return stop();
    const diff=now-last;
    const engaged=now-stamp<1550||now-lastAim<520||tickTime-blinkStart<.24||nextBlink-tickTime<.04;
    const period=engaged && stage.dataset.backend==='webgpu' && w>=82 ? 15.5 : engaged||w>=175 ? 31 : 62;
    if (diff<period) { play(); return; }
    try {
      setCamera(w,h);
      actuate(Math.max(.004,Math.min(diff/1000,.05)),now);
      host.classList.add('vb-live');
      last=now;
    } catch {
      const fallback=canvas?.dataset.backend==='webgpu';
      release();
      if (fallback) void init(true); else reportMode('fallback');
      return;
    }
    play();
  }
  async function init(forceGl=false) {
    if (busy || !id || !loadPlayer) return;
    busy=true;
    const ticket=session;
    try {
      const [module,data]=await Promise.all([loadPlayer(),assets[id+'.k2d']()]);
      if (ticket!==session) return;
      const pack=layers(data), {bytes}=pack;
      const choices=['webgl2'];
      if (!forceGl && navigator.gpu) {
        try { if (await navigator.gpu.requestAdapter({powerPreference:'low-power'})) choices.unshift('webgpu'); } catch {}
      }
      for (const mode of choices) {
        if (ticket!==session) return;
        const node=document.createElement('canvas');
        node.dataset.backend=mode;
        let instance;
        try {
          instance=await module.K2DStagePlayer.fromBytes(node,bytes,{maxDpr:1.5,baseOffsetY:0,query:new URLSearchParams()});
          if (ticket!==session) { free(instance,node); return; }
          instance.setActingEnabled(false);
          instance.setAdvanced(true);
          instance.setHairMaterial('silky_smooth');
          instance.k2d.tune.sway=.58;
          player=instance; canvas=node;
          trims=mountTrims(pack);
          stage.prepend(canvas);
          reportMode(mode); play();
          return;
        } catch { free(instance,node); }
      }
      if (ticket===session) reportMode('fallback');
    } catch { if (ticket===session) reportMode('fallback'); }
    finally {
      busy=false;
      if (ticket!==session && id) void init();
    }
  }
  document.addEventListener('pointermove',event=>{
    if (!player || !allowed || event.pointerType==='touch') return;
    lastAim=performance.now();
    px=gazeClip(event.clientX/Math.max(1,innerWidth)*2-1);
    py=gazeClip(1-event.clientY/Math.max(1,innerHeight)*2);
  },{passive:true});
  document.addEventListener('pointerleave',()=>{px=py=0;});
  document.addEventListener('visibilitychange',()=>document.hidden?stop():play());
  return { seat, cue };
}

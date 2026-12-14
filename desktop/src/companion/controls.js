import { assets } from 'virtual:bridge-companion';
// 只给伴航控件加一层不接收输入的画布。文字、焦点和点击区域都保留在原生控件上。
export async function attachFeedback(root, dialog, isOn) {
 const raw = Uint8Array.from(atob(await assets['controls.k2d']()),x=>x.charCodeAt(0))
 const payloadBase = 8 + new DataView(raw.buffer).getUint32(4,true)
 const model = JSON.parse(new TextDecoder().decode(raw.subarray(8,payloadBase)))
 const active=new Map(), masks=new Map(), colored=new Map()
 let frame=0, prior=0, hover=null, focus=null, down=null
 const darkMode=()=>root.dataset.theme!=='light'
 const enabled=()=>isOn()&&!document.hidden&&(!root.hidden||dialog.open)
 const controls=[
  ['action','.vb-primary'], ['icon','.vb-icon,.vb-wave,.vb-close'], ['task','.vb-line'],
  ['nav','.vb-top button'], ['field','.vb-search,textarea,input,select'], ['file','.home-inspection summary'],
  ['line','.home-diff-row'], ['tab','[role=tab],.vb-people button,.vb-decision button,.vb-filters button'],
  ['node','.vb-tools button:last-child'], ['stage','.vb-facts button,summary'], ['chip','.vb-person button'],
 ]
 const keyFor=el=>controls.find(([,selector])=>el.matches(selector))?.[0]||'quiet'
 const visibleClip=el=>el.closest('#home-drawer,.vb-options,.home-question-dialog')
 const layerHost=el=>el.closest('dialog[open]')||document.body
 function widget(el) {
  const target=el?.closest?.('button,summary,.vb-search,textarea,input,select')
  if (!target || !target.closest('.vb,.vb-dress,.home-question-dialog,#home-drawer .home-inspection')) return null
  return target.closest('.vb-search')||target
 }
 await Promise.all(model.layers.map(async layer=>{
  const start=payloadBase+layer.off
  masks.set(layer.name,await createImageBitmap(new Blob([raw.subarray(start,start+layer.len)],{type:layer.mime})))
 }))
 function folio(mark,h=0,p=0,float=0) {
  if(!mark)return
  const g=mark.getContext('2d'),dark=darkMode()
  const ink=dark?'#d3d5d0':'#414846',paper=dark?'#292c2a':'#fffdf8'
  const state=mark.dataset.mark,active=mark.closest('[aria-current=true]')!==null
  const alert=dark?'#ff9985':'#be4634'
  const tag=state==='done'?dark?'#83cbab':'#317451':state==='alert'?alert:state==='pending'?dark?'#f1b971':'#9c652d':ink
  const surface=active?dark?'#f1eee4':'#232827':dark?'#87908f':'#758084'
  g.setTransform(90/128,0,0,90/128,0,0)
  g.clearRect(0,0,128,128)
  g.translate(64,110+p*4);g.rotate((h*-.024+p*.016)*1.5)
  const layer=(key,color,alpha=1)=>{g.globalAlpha=alpha;g.drawImage(tint(key,color),-64,-110)}
  layer('coverBack',ink,.97)
  g.save();g.translate(h*3,-5-18*h+8*p-4*float);g.rotate(h*.059);layer('page',paper);g.restore()
  g.transform(1,0,-.055*h,1-.26*h+.14*p,0,0)
  layer('coverFront',surface);layer('check',paper,state==='done'?1:0)
  if(state!=='done'){
   g.translate(52+3*h,-3*h-p*3)
   layer('clasp',active&&state!=='normal'?tag:paper)
  }
  if(state==='alert'||state==='pending'){
   g.save();g.translate(-55,2);g.scale(.84,.95);layer('clasp',tag);g.restore()
  }
 }
 function tint(name,rgb){
  const key=name+rgb
  if(!colored.has(key)){
   const c=document.createElement('canvas'),ctx=c.getContext('2d')
   c.width=c.height=128
   ctx.drawImage(masks.get(name),0,0)
   ctx.globalCompositeOperation='source-in';ctx.fillStyle=rgb;ctx.fillRect(0,0,128,128)
   colored.set(key,c)
  }
  return colored.get(key)
 }
 function state(el){
  if(!el?.isConnected||!enabled()||el.matches(':disabled,[aria-disabled=true]'))return null
  let s=active.get(el)
  if(!s){
   const canvas=document.createElement('canvas')
   canvas.className='vb-skin';canvas.setAttribute('aria-hidden','true')
   const type=keyFor(el)
   const host=layerHost(el)
   canvas.dataset.skin=type
   host.append(canvas)
   s={el,host,type,rig:model.rigs[type],c:canvas,g:canvas.getContext('2d'),p:0,pv:0,h:0,hv:0,x:.5,y:.5,u:.5,v:.5,hit:-5000,start:performance.now(),clip:visibleClip(el)}
   active.set(el,s)
  }
  if(!frame)frame=requestAnimationFrame(tick)
  return s
 }
 function release(s){
  if(s.type==='task'&&s.el.isConnected)folio(s.el.querySelector('.vb-envelope'))
  s.c.remove();s.el.style.removeProperty('--motion-x');s.el.style.removeProperty('--motion-y');s.el.style.removeProperty('--motion-scale')
  active.delete(s.el)
 }
 function stop(){
  cancelAnimationFrame(frame);frame=0
  for(const s of active.values())release(s)
  down=hover=focus=null
 }
 function setStyle(s,bounds){
  const {c,el}=s,w=bounds.width,h=bounds.height
  const dpr=Math.min(2,devicePixelRatio||1,1152/Math.max(w,h))
  const a=Math.max(1,Math.round(w*dpr)),b=Math.max(1,Math.round(h*dpr))
  if(c.width!==a||c.height!==b){c.width=a;c.height=b}
  const shadow=s.clip?.getBoundingClientRect()
  const sx=bounds.x,sy=bounds.y
  const host=s.host
  if(!c.isConnected)host.append(c)
  const [t,r,u,l]=shadow?[Math.max(0,shadow.top-sy),Math.max(0,bounds.right-shadow.right),Math.max(0,bounds.bottom-shadow.bottom),Math.max(0,shadow.left-sx)]:[0,0,0,0]
  const radius=getComputedStyle(el).borderRadius||'0'
  c.style.cssText=`left:${sx}px;top:${sy}px;width:${w}px;height:${h}px;border-radius:${radius};clip-path:inset(${t}px ${r}px ${u}px ${l}px)`
  s.g.setTransform(a/w,0,0,b/h,0,0)
 }
 function paint(s,now){
  const {el,g,rig,type}=s,r=el.getBoundingClientRect(),w=r.width,h=r.height
  if(!w||!h||r.right<0||r.bottom<0||r.left>innerWidth||r.top>innerHeight||!el.isConnected||layerHost(el)!==s.host)return release(s)
  setStyle(s,r)
  const dark=darkMode(),key=type==='action'?!dark:dark
  const ink=key?'#e5e8eb':'#25313b',paper=key?'#fffdfa':'#fffefa'
  const accent=type==='action'?paper:dark?'#ff987f':'#b53622'
  const strength=type==='dialog'||type==='card'?.55:1
  const age=Math.max(0,now-s.hit)/475,hit=Math.max(0,1-age),press=Math.min(1.15,Math.max(0,s.p))
  const on=Math.min(1,Math.max(s.h,hit*.85)),force=(.55*on+.48*press)*strength
  const px=s.u*w,py=s.v*h,dist=Math.min(w,h),dx=(s.u-.5)*rig.depth,dy=(s.v-.5)*rig.depth
  const glint=type==='split'?s.v:Math.min(1,(now-s.start)/550)
  g.clearRect(0,0,w,h)
  function plate(name,color,alpha,x=0,y=0,a=w,b=h){
   if(alpha<=.002||a<=0||b<=0)return
   g.globalAlpha=Math.min(1,alpha);g.drawImage(tint(name,color),x,y,a,b)
  }
  if(type==='task')folio(el.querySelector('.vb-envelope'),on,press,hit)
  for(const name of rig.layers){
   switch(name){
    case 'bearing':
     if(type==='split'){
      g.save();g.translate(w/2,Math.min(h-19,Math.max(19,py)));g.rotate(Math.PI/2)
      plate(name,accent,force*.96,-20,-18,40,36);g.restore()
     }else plate(name,accent,force*.68,Math.min(w-36,20+dx*9),h-24,32,26)
     break
    case 'base':plate(name,'#121821',(.18+.18*press)*force,dx,press*.9);break
    case 'edge':plate(name,paper,(key?.39:.88)*force,dx,.5*dy-press*.4);break
    case 'ridge':{
     const a=Math.min(w*.8,115)
     plate(name,ink,force*.25,(w-a)*s.u,Math.max(0,h-10)+dy,a,16);break
    }
    case 'weave':{
     const tile=g.createPattern(tint(name,ink),'repeat')
     g.globalAlpha=force*.14;g.fillStyle=tile;g.fillRect(0,0,w,h);break
    }
    case 'pin':{
     if(type==='task'&&el.querySelector('.vb-envelope'))break
     const size=type==='line'?7:type==='node'?10:8
     plate(name,accent,force*(type==='nav'?.72:1),type==='task'?1.5:w-size-2,Math.max(2,(h-size)/2+dy*3),size,size);break
    }
    case 'seat':plate(name,'#090e18',force*(.12+.31*press),px-dist*.66,py-dist*.66,dist*1.32,dist*1.32);break
    case 'seam':plate(name,ink,force*.72,type==='split'?w/2-9:Math.min(34,w/6),0,18,h);break
    case 'pool':{
     const span=Math.min(w*1.3,Math.max(80,h*4.2))
     plate(name,type==='split'?accent:ink,force*(type==='split'?.30:key?.117:.084),px-span/2,py-h,span,h*2);break
    }
    case 'ribbon':plate(name,paper,(.11*on+.23*hit)*Math.sin(glint*Math.PI),(w+h*1.7)*glint-h*1.7,0,h*1.7,h);break
    case 'facet':plate(name,paper,force*.34,w-dist*.43+dx,0,dist*.43,dist*.43);break
    case 'ring':{
     const d=dist*(.4+Math.min(age,1)*1.46)
     plate(name,ink,hit*.24,px-d*.5,py-d*.5,d,d);break
    }
    case 'trace':{
     const a=Math.min(w,96),center=(w-a)*s.u
     plate(name,accent,force*(.56+.32*hit),center,h-7+press*.6,a,10);break
    }
   }
  }
  if(type!=='task'&&el.querySelector('svg')){
   el.style.setProperty('--motion-x',(dx*on*1.6).toFixed(2)+'px')
   el.style.setProperty('--motion-y',(dy*on+rig.depth*(press-.34*on)).toFixed(2)+'px')
   el.style.setProperty('--motion-scale',(1+rig.depth*(.036*on-.09*press)).toFixed(3))
  }
 }
 function tick(now){
  frame=0;if(!enabled())return stop()
  const dt=Math.max(.001,Math.min(.032,(now-prior)/1000));prior=now
  let more=false
  for(const s of active.values()){
   const {el,rig}=s,over=el===hover||el===focus,pressed=el===down,elapsed=now-s.hit
   if(!el.isConnected||el.matches(':disabled')||!el.getClientRects().length){release(s);continue}
   const {stiffness:k,damping:d}=rig
   for(let i=0;i<4;i++){
    const step=dt*.25
    s.hv+=(k*(+over-s.h)-d*s.hv)*step;s.h+=s.hv*step
    s.pv+=(k*1.7*(+pressed-s.p)-d*s.pv)*step;s.p+=s.pv*step
    const lerp=Math.min(1,step*22)
    s.u+=(s.x-s.u)*lerp;s.v+=(s.y-s.v)*lerp
   }
   if(!over&&!pressed&&s.h<.006&&s.p<.006&&elapsed>490){release(s);continue}
   paint(s,now)
   if(elapsed<490||now-s.start<570||Math.abs(s.p-+pressed)+Math.abs(s.h-+over)+Math.abs(s.u-s.x)+Math.abs(s.v-s.y)>.004)more=true
  }
  if(more&&active.size)frame=requestAnimationFrame(tick)
 }
 function locate(s,e){
  const r=s.el.getBoundingClientRect()
  if(r.width&&r.height){
   s.x=Math.max(0,Math.min(1,(e.clientX-r.x)/r.width))
   s.y=Math.max(0,Math.min(1,(e.clientY-r.y)/r.height))
  }
 }
 function hit(el){
  const s=state(el)
  if(!s)return
  s.hit=performance.now();s.pv=Math.max(5,s.pv);s.start=s.hit
 }
 function wake(){if(enabled()&&active.size&&!frame)frame=requestAnimationFrame(tick)}
 document.addEventListener('pointerover',e=>{
  const el=widget(e.target)
  if(!el||e.pointerType==='touch'||hover===el)return
  hover=el
  const s=state(el);if(s)locate(s,e)
 },true)
 document.addEventListener('pointermove',e=>{
  const el=down||hover
  const s=active.get(el);if(s){locate(s,e);wake()}
 },{passive:true})
 document.addEventListener('pointerout',e=>{
  if(hover&&widget(e.relatedTarget)!==hover){hover=null;wake()}
 },true)
 document.addEventListener('pointerdown',e=>{
  const el=widget(e.target);if(!el)return
  down=el
  const s=state(el)
  if(s){locate(s,e);s.hit=performance.now();s.start=s.hit}
 },true)
 for(const type of ['pointerup','pointercancel','lostpointercapture'])document.addEventListener(type,()=>{down=null;wake()},true)
 document.addEventListener('focusin',e=>{
  const el=widget(e.target)
  if(!el||!(e.target.matches(':focus-visible')||el.matches('input,textarea,select')))return
  focus=el;state(el)
 },true)
 document.addEventListener('focusout',()=>{focus=null;wake()},true)
 document.addEventListener('click',e=>{hit(widget(e.target))},true)
 addEventListener('scroll',wake,true)
 addEventListener('resize',wake)
 addEventListener('blur',stop)
 document.addEventListener('visibilitychange',stop)
 function sync() {
   if(!enabled())stop()
   for(const item of root.querySelectorAll('.vb-line')){
     let mark=item.querySelector('.vb-envelope')
     if(!mark){
       mark=document.createElement('canvas')
       mark.className='vb-envelope'
       mark.setAttribute('aria-hidden','true')
       mark.width=mark.height=90
       item.querySelector('.vb-line-title').before(mark)
     }
     mark.dataset.mark=item.dataset.state
     folio(mark)
   }
 }
 const observer=new MutationObserver(sync)
 observer.observe(root.querySelector('.vb-list'),{childList:true})
 observer.observe(root,{attributes:true,attributeFilter:['hidden','data-theme']})
 sync()
 return sync
}

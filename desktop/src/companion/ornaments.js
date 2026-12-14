// Sample existing artwork, keeping the painted backing behind every moving reflection.
export function mountTrims({model:rig,texture}) {
 let retired=false
 const slots=[]
 for(const spec of rig.ornaments||[]){
  texture(rig.layers[spec.layerIndex]).then(img=>{
   if(retired){img.close();return}
   const spare=document.createElement('canvas')
   const scale=Math.min(1,320/Math.max(img.width,img.height))
   spare.width=Math.round(img.width*scale);spare.height=Math.round(img.height*scale)
   slots.push({spec,img,spare,dab:spare.getContext('2d'),angle:0,velocity:0})
  }).catch(()=>{})
 }
 function draw(g,player,t,dt,lean,turn){
  const anchor=player.k2d.locateProp
  for(const part of slots){
   const {spec,img,dab,spare}=part
   const [x,y]=spec.pivot,[x0,y0,w,h]=spec.bbox
   const [ax,ay]=anchor(x,y,spec.attachment)
   const [bx,by]=anchor(x+50,y,spec.attachment)
   const [cx,cy]=anchor(x,y+50,spec.attachment)
   const loose=spec.mode==='pendant'||spec.mode==='bow'||spec.mode==='ear'
   const target=loose?(.021*lean+.005*Math.sin(1.7*t+spec.layerIndex)):0
   part.velocity+=(target-part.angle)*dt*59-part.velocity*dt*11
   part.angle+=part.velocity*dt
   const period=4.2+spec.layerIndex%5*.44
   const phase=((t/period+spec.layerIndex*.178+turn*.071)%1+1)%1
   const strength=Math.max(0,Math.sin(phase*3.141592))**12
   if(strength<.004&&!loose)continue
   g.save();g.transform((bx-ax)/50,(by-ay)/50,(cx-ax)/50,(cy-ay)/50,ax,ay)
   g.rotate(part.angle)
   if(loose&&spec.mode!=='ear'){
    g.globalAlpha=.15;g.drawImage(img,x0-x,y0-y,w,h)
   }
   if(strength>.004){
    const width=spare.width,height=spare.height
    dab.clearRect(0,0,width,height)
    dab.globalCompositeOperation='source-over'
    dab.drawImage(img,0,0,width,height)
    dab.globalCompositeOperation='source-in'
    const mid=width*(.5+(phase-.50)*4.6),d=Math.max(8,width*.52)
    const band=dab.createLinearGradient(mid-d,0,mid+d,.26*height)
    band.addColorStop(0,'#ffedb900');band.addColorStop(.38,'#fff1b839');band.addColorStop(.5,spec.mode==='crystal'?'#d9fcffff':'#fff2c5e6');band.addColorStop(.64,'#fff4cc38');band.addColorStop(1,'#ffe1b400')
    dab.fillStyle=band;dab.fillRect(0,0,width,height)
    g.globalCompositeOperation='screen'
    g.globalAlpha=strength*(spec.mode==='ear'?.17:.52)
    g.drawImage(spare,x0-x,y0-y,w,h)
   }
   g.restore()
  }
 }
 function dispose(){retired=true;for(const p of slots)p.img.close();slots.length=0}
 return {draw,dispose}
}
// One extra scene plane, sharing the model clock and lifetime.
export function glazing(){
 const surface=document.createElement('div'),pane=document.createElement('canvas')
 surface.className='vb-glass';surface.setAttribute('aria-hidden','true');surface.append(pane)
 const ctx=pane.getContext('2d')
 let seen=-1,owner=null
 function attach(host){
  if(owner===host)return
  owner=host;seen=-1
  if(host?.dataset.role==='art'||host?.dataset.role==='crewStage')host.prepend(surface)
  else surface.remove()
 }
 function draw(c,w,h,t,dx,dy){
  if(!surface.isConnected||t-seen<.064)return
  seen=t
  const W=Math.min(670,Math.round(w*1.12)),H=Math.round(W*h/w)
  if(pane.width!==W||pane.height!==H){pane.width=W;pane.height=H}
  surface.style.translate=(-dx*4.8).toFixed(2)+'px '+(dy*2.5).toFixed(2)+'px'
  ctx.clearRect(0,0,W,H)
  const scene=c.clothes[c.id].scene
  if(scene==='rain'){
   ctx.lineCap='round'
   for(let i=1;i<75;i++){
    const v=t*(.08+(i*17%23)*.011)+i*.7381,f=v%1
    const x=W*((i*.6182)%1)*.88+W*.11+Math.sin(v*12+i)*.55
    const y=(f*.81-.04)*H,r=.5+(i%7)*.108
    ctx.strokeStyle='rgba(191,221,246,'+(.25*Math.sin(f*Math.PI))+')'
    ctx.lineWidth=Math.max(.4,r*.69)
    ctx.beginPath();ctx.moveTo(x-1,y-r*(5+i%16));ctx.lineTo(x,y);ctx.stroke()
    ctx.fillStyle='rgba(228,243,251,'+(.36*Math.sin(f*Math.PI))+')'
    ctx.beginPath();ctx.ellipse(x,y,r,r*1.3,-.09,0,2*Math.PI);ctx.fill()
   }
  }else if(scene==='room'||scene==='dusk'){
   const x=W*(scene==='dusk'?((t*.06)%1)*3-1:.38+.08*Math.sin(t*.26))
   const shine=ctx.createLinearGradient(x-W*.45,0,x+W*.48,H*.22)
   shine.addColorStop(0,'#f5e1be00');shine.addColorStop(.4,'#ffe9c10c');shine.addColorStop(.42,'#ffe9c122');shine.addColorStop(.68,'#ffe9c106');shine.addColorStop(1,'#ffe9c100')
   ctx.fillStyle=shine;ctx.fillRect(0,0,W,H)
  }else{
   for(let i=0;i<3;i++){
    const x=W*((t*.042+i*.058)%1),y=H*(.10+i*.03+.019*Math.sin(i+t))
    const drop=-1.8+1.5*Math.sin(t*2.6+i*1.81)
    ctx.strokeStyle='#41272687';ctx.lineWidth=1.1;ctx.beginPath()
    ctx.moveTo(x-5,y+drop);ctx.quadraticCurveTo(x-2,y-1.4,x,y);ctx.quadraticCurveTo(x+1,y-1.4,x+5,y+drop-.8);ctx.stroke()
   }
  }
 }
 return {attach,draw}
}

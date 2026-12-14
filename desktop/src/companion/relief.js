// K2D drives the material and these independent planes. Never transform the hit target.
export const controlRelief=(()=>{
 const limit=(x,lo,hi)=>Math.max(lo,Math.min(hi,x))
 const px=x=>x.toFixed(3)+'px'
 const angle=x=>x.toFixed(3)+'deg'
 function draw(s,w,h,on,press,hit){
  const {el,type,rig}=s
  if(!el.animate)return
  const fixed=type==='dialog'||type==='card'||type==='field'
  const x=s.u*2-1,y=s.v*2-1
  const strength=fixed ? .18 : type==='line' ? .6 : 1
  // The nearest raised corner reverses under the finger, with a shorter travel on wide faces.
  const d=rig.depth*strength
  const torque=d*(.69*on-1.33*press+.26*hit)
  const offset=limit(d*(1.5*press-.76*on),-1.1,1.55)
  const glint=limit(.73*on+.4*press+.24*hit,0,1)
  const shade={
   '--rf-roll':angle(y*torque*limit(190/h,.24,5.6)),
   '--rf-turn':angle(-x*torque*limit(184/w,.18,5.6)),
   '--rf-lift':px(offset),
   '--rf-contact':(glint*(fixed?.44:1)).toFixed(3),
   '--rf-spot-x':(100*s.u).toFixed(1)+'%',
   '--rf-spot-y':(100*s.v).toFixed(1)+'%',
   '--motion-x':px(x*d*.92*on),
   '--motion-y':px(offset*.85+y*d*.55*on),
   '--motion-scale':(1+d*(.029*on-.068*press)).toFixed(3)
  }
  s.c.style.transform='perspective(680px) translateY('+shade['--rf-lift']+') rotateX('+shade['--rf-roll']+') rotateY('+shade['--rf-turn']+')'
  s.c.style.backgroundImage='radial-gradient(56px 42px at '+shade['--rf-spot-x']+' '+shade['--rf-spot-y']+',rgb(255 238 202 / '+(.13*Number(shade['--rf-contact']))+'),transparent)'
  // A paused effect leaves the attributes of keyed rows intact during list reconciliation.
  if(!s.relief){
   s.relief=el.animate([shade,shade],{duration:1,fill:'both'})
   s.relief.pause()
  }else s.relief.effect.setKeyframes([shade,shade])
 }
 // Upper and lower rim highlights are clipped to the same cropped overlay as the K2D plates.
 function rim(s,w,h,x,y,on,press,dark){
  const {type,g}=s
  if(type==='line'||type==='split'||w<3||h<3)return
  const strong=type==='action'||type==='node'
  const height=limit(h*.13,3,9)
  const reach=limit(Math.min(w*.86,h*2.1),18,148)
  const level=limit(on*.5+press*.28,0,1)*(strong ? 1 : .62)
  const top=y<h*.56
  g.save()
  g.globalAlpha=level
  const light=g.createLinearGradient(x-reach,0,x+reach,0)
  const bright=top||dark?'255,253,240':'103,85,61'
  light.addColorStop(0,'rgba('+bright+',0)')
  light.addColorStop(.5,'rgba('+bright+','+(dark ? .9 : .69)+')')
  light.addColorStop(1,'rgba('+bright+',0)')
  g.fillStyle=light
  g.fillRect(x-reach,top ? .45 : h-1.55,reach*2,1.08)
  if(press>.04){
   g.globalAlpha=press*.2
   const shadow=g.createLinearGradient(0,0,0,height)
   shadow.addColorStop(0,'#161916')
   shadow.addColorStop(1,'#16191600')
   g.fillStyle=shadow
   g.fillRect(0,0,w,height)
  }
  g.restore()
 }
 return {draw,rim}
})()

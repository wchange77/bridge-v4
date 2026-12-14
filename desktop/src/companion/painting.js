import {team} from './clothes.ts';
const outfit = choice => choice.clothes[choice.id];

// Accessory anchors follow the model. Draw in 100-unit interocular / auricle coordinates.
function drawOptics(ctx, anchors, config = {}, clock = {}) {
  const {near, far, bridge, earTop, earMid, lobe} = anchors
  const point = p => p && Number.isFinite(p[0]) && Number.isFinite(p[1])
  const clamp = (v,a,b) => Math.max(a, Math.min(b,v))
  const sway = clamp(clock.sway || 0,-1,1)
  const phase = (clock.time || 0) * 1.75
  const distance = (a,b) => Math.hypot(a[0]-b[0],a[1]-b[1])
  const earSize = point(earTop) && point(lobe) ? distance(earTop,lobe) : 0
  const eyeSize = point(near) && point(far) ? distance(near,far) : 0
  const glasses = (config.frames==='gold' || config.frames==='ink') && eyeSize > 1
  const earring = earSize > 1 && (config.ear==='pearl' || config.ear==='drop')
  const comms = earSize > 1 && point(earMid) && config.ear==='comms'
  if (!glasses && !earring && !comms) return

  function ramp(g,stops) {
    for (const [at,col] of stops) g.addColorStop(at,col)
    return g
  }
  const linear = (x,y,u,v,stops) => ramp(ctx.createLinearGradient(x,y,u,v),stops)
  const brass = (x,y,u,v) => linear(x,y,u,v,[
    [0,'#774325'],[.18,'#ffd897'],[.28,'#fff3ca'],[.47,'#ba7b41'],
    [.73,'#825334'],[.86,'#f2c882'],[1,'#9c6638']
  ])
  function paint(d,fill,stroke,width) {
    const p = typeof d==='string' ? new Path2D(d) : d
    if (fill) { ctx.fillStyle=fill; ctx.fill(p) }
    if (stroke) { ctx.strokeStyle=stroke; ctx.lineWidth=width; ctx.stroke(p) }
    return p
  }
  function oval(x,y,rx,ry,fill,stroke,width,angle=0) {
    const p = new Path2D()
    p.ellipse(x,y,rx,ry,angle,0,2*Math.PI)
    return paint(p,fill,stroke,width)
  }
  function wire(path,w) {
    paint(path,null,'#493329',w+.86)
    paint(path,null,brass(-4,-3,7,24),w)
  }

  function lens(cx,cy,rx,ry,ink,farSide) {
    ctx.save()
    ctx.translate(cx,cy)
    ctx.scale(rx/50,ry/39)
    const shape = new Path2D(ink
      ? 'M-49-22 Q-48-33-37-35 C-14-39 19-39 40-33 Q50-30 48-17 L45 12 Q42 31 29 34 C13 39-16 38-31 32 Q-43 27-46 10 Z'
      : 'M-50-6 C-50-29-31-39-4-39 C24-39 49-30 49-8 C49 21 29 39 1 39 C-27 39-50 23-50-6Z')
    const rim = ink ? 3.45 : 2.02
    ctx.save()
    ctx.translate(-.9,3.4)
    paint(shape,null,'rgba(95,44,31,.185)',rim+1.1)
    ctx.restore()
    // Keep the line of sight clear, with the reflected window at the upper outside edge.
    ctx.save()
    ctx.clip(shape)
    paint(shape,linear(-10,-41,3,40,[
      [0,'rgba(52,59,69,.12)'],[.42,'rgba(196,224,234,.018)'],[1,'rgba(255,245,214,.106)']
    ]))
    ctx.translate(sway*2,0)
    const light=linear(0,-39,0,30,[[0,'#f9feff42'],[.47,'#eff9ff14'],[1,'#f4fbff04']])
    if (farSide) ctx.scale(-1,1)
    paint('M-40-38 L-23-38-48 23-62 23Z M-20-38 L-16-38-42 23-46 23Z',light)
    paint('M6 35 Q31 32 40 11',null,'#ffffed61',.84)
    ctx.restore()
    const frame = ink
      ? linear(0,-39,0,38,[[0,'#24222a'],[.46,'#302a2a'],[1,'#584139']])
      : brass(-43,-16,44,22)
    paint(shape,null,ink?'#131618':'#50372c',rim+.9)
    paint(shape,null,frame,rim)
    if(ink){
      paint('M-49-18 Q-51-33-37-36 C-17-40 21-40 40-34 Q49-32 48-20',null,'#1c2027',4.8)
      paint('M-47-27 Q-44-34-31-35 L-14-36 M21-36 Q33-35 40-32',null,'#c4ced388',1.18)
      paint('M-41 24 Q-36 32-19 34',null,'#edbc8a77',.94)
    }else{
      paint('M-45-22 Q-38-36-12-38 M17-37 Q27-35 32-32 M-1 39 Q14 39 26 33',null,'#fff7df',.92)
      paint('M40 20 Q47 11 48-2',null,'#714835',.8)
    }
    ctx.restore()
  }

  function spectacles(ink){
    const dx=far[0]-near[0],dy=far[1]-near[1],unit=eyeSize/100
    function local(p){
      const x=p[0]-near[0],y=p[1]-near[1],den=eyeSize*unit
      return [(dx*x+dy*y)/den,(dx*y-dy*x)/den]
    }
    ctx.save()
    ctx.transform(dx/100,dy/100,-dy/100,dx/100,...near)
    const nose=point(bridge)?local(bridge):[63,1]
    const bx=clamp(nose[0],58,67), by=clamp(nose[1],-4,5)
    const nr=clamp(bx-13,45,52), fr=clamp(94-bx,30,36)
    const nh=ink?36:40, fh=nh*.913
    const hingeX=3-nr*.98, hingeY=ink?-12:-6
    const stem=point(earTop)?local(earTop):[-152,-27]
    const arm=new Path2D()
    arm.moveTo(stem[0]-3.5,stem[1]+4)
    arm.quadraticCurveTo(stem[0]-3,stem[1]-.9,stem[0]+3,stem[1])
    arm.lineTo(hingeX,hingeY)
    const metal=brass(stem[0],stem[1],hingeX,hingeY)
    ctx.save()
    ctx.translate(0,2.4)
    paint(arm,null,'#4d28253a',ink?5.6:3)
    ctx.restore()
    paint(arm,null,'#302327',ink?4.96:2.8)
    paint(arm,null,ink?'#37333a':metal,ink?3.44:1.84)
    ctx.save()
    ctx.translate(0,ink?-1.38:-.52)
    paint(arm,null,ink?'#d8d6d363':'#ffe9bbbc',.63)
    ctx.restore()

    lens(103,7,fr,fh,ink,true)
    lens(3,8,nr,nh,ink,false)
    const nl=3+nr*(ink?.93:.96), fl=103-fr*.985
    const conn=new Path2D()
    conn.moveTo(nl,by)
    conn.bezierCurveTo(bx-3,by-8,bx+4,by-8,fl,by+.1)
    if(ink){
      paint(conn,null,'#191c21',5.3)
      ctx.save()
      ctx.translate(0,-1.55)
      paint(conn,null,'#d6c7ba89',.97)
      ctx.restore()
    }else{
      oval(nl+2,by+9,1.85,4.95,'#ffe4c57d','#976448b3',.78,.25)
      oval(fl-1.5,by+8,1.34,4.55,'#ffe4c560','#84513988',.7,-.18)
      paint(conn,null,'#583727',3.28)
      paint(conn,null,brass(nl,by,fl,by),2.12)
    }
    // Temple hinge and two rivets cut into the brow bar.
    ctx.translate(hingeX,hingeY)
    paint('M-10-1.6 L1-2.7 2 1.9-10 1.5 Z',ink?'#25232a':metal,'#473131',.66)
    oval(-2.5,-.35,.91,.91,'#ffe7ae')
    oval(-5.8,-.22,.67,.67,'#d0ad77')
    ctx.restore()
  }

  function jewel(drop){
    ctx.save()
    ctx.translate(...lobe)
    ctx.scale(earSize/100,earSize/100)
    oval(.35,2,5.35,4.65,'#7135184c')
    const setting=brass(-3,-5,4,6)
    oval(0,0,4.5,4.25,setting,'#563526',.98)
    oval(-1.1,-1.56,1.37,.65,'#fff3cd',null,0,-.61)
    const swing=.144*sway+.019*Math.sin(phase)
    ctx.rotate(swing)
    if(drop){
      wire('M-2.5 3 C-5 14 5 14 2 3',1.45)
      wire('M0 10 L0 23',1.33)
      oval(0,18,2.1,2,setting,'#704d31',.76)
      ctx.translate(0,22)
      ctx.rotate(.61*swing)
      const stone = new Path2D('M0 0 C-2.4 3.5-10 13-10 19 C-10 32 9 32 9 19 C9 13 2 3 0 0Z')
      paint(stone,linear(-6,4,5,28,[[0,'#315e6b'],[.44,'#163f47'],[.8,'#52948e'],[1,'#b7ceb1']]),'#523a2d',2.5)
      paint(stone,null,brass(-9,7,8,24),1.52)
      paint('M0 3 L-8 17-3 24 1 11Z','#90e7d381')
      paint('M0 3 L1 11 7 17 6 13Z M1 11 L-3 24 6 22Z','#0e293e9e')
      paint('M-7 16 L-2 8 M-5 13 L-6 17',null,'#fffcddda',1.42)
      oval(3.5,23.7,1.5,.76,'#dafde9',null,0,-.56)
    }else{
      wire('M-2 3 Q-3 10 1 11 Q3 10 2 4',1.4)
      oval(0,10,4.8,2.64,setting,'#7e513b',.84)
      const nacre=ramp(ctx.createRadialGradient(-3,14,1,0,19,10),[
        [0,'#fffdf1'],[.31,'#fff5e2'],[.63,'#e0d6cd'],[.84,'#a5999b'],[1,'#ccc9c7']
      ])
      oval(0,19,9.2,9.5,nacre,'#5e4b44',1.16)
      oval(-3,14.7,3.1,1.34,'#fff',null,0,-.54)
      paint('M-6 24 Q-3 28 3 26',null,'#c7e1e3dc',1.02)
    }
    ctx.restore()
  }

  function receiver(){
    const tilt=Math.atan2(earTop[0]-lobe[0],lobe[1]-earTop[1])
    ctx.save()
    ctx.translate(...earMid)
    ctx.rotate(tilt);ctx.scale(earSize/100,earSize/100)
    const hook=new Path2D('M-13-6 C-34-16-34-54-12-57 C-6-58 0-56 4-52')
    paint(hook,null,'#1c2028',6.5)
    paint(hook,null,'#5e6469',3.65)
    paint('M-26-43 Q-20-59-7-56',null,'#c2ced5',1.1)
    ctx.rotate(-.22)
    oval(-1,4,24,25,'#492a2373')
    const shell=linear(-15,-18,12,29,[[0,'#818789'],[.28,'#414850'],[.75,'#202931'],[1,'#0f181f']])
    paint('M-21-17 Q-16-26-1-26 C18-26 23-12 19 4 L14 27 Q13 32 4 32 L-6 31 Q-9 31-11 26 L-21 6 Q-26-7-21-17Z',shell,'#121923',1.85)
    paint('M-21-13 Q-19-26 0-25 Q10-25 15-19',null,'#dddfd5b5',1.45)
    oval(-2,-4,16.6,16.8,'#22272c','#939899',.85)
    oval(-2,-4,13.1,13.1,linear(-6,-17,6,9,[[0,'#535a60'],[.65,'#343841'],[1,'#1e252f']]),'#0d1017',1.32)
    paint('M-11-10 Q-5-18 4-14',null,'#b4b8b999',1.1)
    paint('M-8 1 L-4-10 3-10-1 1Z','#dc623e','#622e24',.85)
    paint('M-6-3 L-4-9 1-9',null,'#ffd4a5',.75)
    for(let i=-1;i<=1;i++)oval(i*4,19,1.06,1.12,'#0e161d','#80848d',.46)
    paint('M-3 25 L4 25',null,'#dfb981',1.64)
    ctx.restore()
  }

  ctx.save()
  ctx.lineCap='round'
  ctx.lineJoin='round'
  if(earring)jewel(config.ear==='drop')
  if(comms)receiver()
  if(glasses)spectacles(config.frames==='ink')
  ctx.restore()
}

function viewFrame(w,h,c,role){
 const {near,far}=team[c.id].anchors
 const eyeX=(near[0]+far[0])/2, eyeY=(near[1]+far[1])/2
 const mini=role==='miniActor',thumb=role==='thumb'||role==='avatar'||role==='motionPortrait'
 if(thumb){
  const span=role==='motionPortrait'?1010:role==='thumb'?1140:925
  return {s:Math.max(w/span,h/(span*1.03)),x:eyeX-130,y:eyeY-22,flip:false}
 }
 if(role==='crewStage'&&w/h>1.05){
  const close=c.crop==='near',s=h/(close?1440:1660)
  return {s,x:eyeX-w/s*.125,y:close?735:800,flip:c.seat==='right'}
 }
 const close=c.crop==='near'
 const wide=w/h>1.05
 let s
 if(mini)s=Math.max(w/1510,h/1030)
 else if(wide)s=Math.max(h/970,Math.min(w/1410,h/750))*(close?1.15:1)
 else s=Math.max(w/1340,h/2050)*(close?1.18:1)
 const hUnits=h/s,wUnits=w/s
 const lowerLimit=336+wUnits*.5
 const rightLimit=1712-wUnits*.5
 const x=wide||mini?eyeX-(mini?100:128):Math.min(rightLimit,Math.max(lowerLimit,eyeX-wUnits*.154))
 const y=mini?eyeY+34:wide?eyeY+hUnits*.068:Math.min(close?Infinity:hUnits*.463,2018-hUnits/2,eyeY+hUnits*.142)
 return {x,y,s,flip:c.seat==='right'}
}
function applyCamera(g,w,h,cam,ratio){
 const sx=cam.flip?-cam.s:cam.s
 g.setTransform(sx*ratio,0,0,cam.s*ratio,ratio*(w/2-sx*cam.x),ratio*(h/2-cam.s*cam.y))
}
function pinArt(g,id,at,angle){
 if(id==='none')return
 g.save()
 g.translate(...at);g.rotate(angle)
 g.lineCap='round';g.lineJoin='round'
 g.shadowColor='#10141d99';g.shadowBlur=3;g.shadowOffsetY=2
 const metal=g.createLinearGradient(-35,-32,34,30)
 ;[['0','#ffe8ad'],['.27','#ba8842'],['.47','#fff6c1'],['.71','#ad7341'],['1','#f0ca7d']].forEach(([x,t])=>metal.addColorStop(+x,t))
 const part=(path,fill,stroke,width)=>{
  const a=new Path2D(path)
  if(fill){g.fillStyle=fill;g.fill(a)}
  if(stroke){g.lineWidth=width;g.strokeStyle=stroke;g.stroke(a)}
 }
 if(id==='sail'){
  part('M-40 17 Q-15 21 39 11 L31 25 Q3 35-31 32Z','#23364b',metal,4.8)
  part('M-24 8 L-3 -42 0 12Z','#fcf7e3',metal,3)
  part('M7 -35 Q34 -8 34 4 L8 10Z','#c95642',metal,4)
  part('M-3 -40L-3 16',null,metal,3.5)
 }else if(id==='leaf'){
  part('M-23 40 Q-13 9 26 -37 M-13 21 L-30 -6 M7 -12 L4 -36 M-9 19L23 6',null,metal,4.5)
  part('M-15 16Q-40 7-34-13Q-13-7-15 16M7-8Q-12-27 6-42Q17-21 7-8M-7 18Q10-3 34 5Q27 26-7 18M12-19Q10-36 37-43Q36-20 12-19','#245c55',metal,3)
 }else{
  part('M0 -39Q5-5 36-1Q6 4 0 38Q-5 7-35-1Q-4-5 0-39Z',metal,'#805834',2)
  part('M-38 20C-23 31 45-5 39-18C32-31-43 4-38 20Z',null,metal,3)
  part('M0-10 9 0 0 10 -9 0Z','#4d6386',metal,1.5)
 }
 g.restore()
}
function adorn(g,c,player=null,time=0,sway=0){
 const a=team[c.id].anchors,clothes=outfit(c)
 const map=(key,kind)=>player?player.k2d.locateProp(...a[key],kind):a[key]
 const projected={}
 for(const pt of ['near','far','bridge','earTop','earMid','lobe'])projected[pt]=map(pt,pt==='earTop'||pt==='earMid'||pt==='lobe'?'ear':'face')
 pinArt(g,clothes.pin,map('pin','cloth'),(c.id==='nan'?-.14:.08)+.016*sway)
 if(clothes.ear!=='none'||clothes.frames!=='none')drawOptics(g,projected,clothes,{time,sway})
 return projected
}
function stillImage(canvas,c,role,ratio,im){
 if(!im.complete||!im.naturalWidth)return false
 const g=canvas.getContext('2d'),w=canvas.width/ratio,h=canvas.height/ratio
 g.setTransform(1,0,0,1,0,0);g.clearRect(0,0,canvas.width,canvas.height)
 g.imageSmoothingQuality='high'
 applyCamera(g,w,h,viewFrame(w,h,c,role),ratio)
 const size=2048*im.naturalWidth/im.naturalHeight
 g.drawImage(im,(2048-size)*.5,0,size,2048)
 adorn(g,c)
 return true
}

export {viewFrame, applyCamera, adorn, stillImage};

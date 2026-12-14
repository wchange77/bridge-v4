// Model coordinates match the five 128 × 128 K2D masks. The canvas size stays with the caller.
export function drawFolio3D(mark,h,p,float,tint,dark) {
 const g=mark?.getContext('2d')
 if(!g||!mark.width||!mark.height)return
 const span=Math.min(mark.width,mark.height),scale=span/128,detail=span>=160
 const over=Math.max(0,Math.min(1,h||0)),down=Math.max(0,Math.min(1.1,p||0)),pulse=Math.max(0,Math.min(1,float||0))
 const state=mark.dataset.mark||'normal',selected=!!mark.closest('[aria-current=true]')
 const finish={
  alert:['#e98766','#c54d35','#832e25'],pending:['#e2b675','#af753e','#764221'],
  done:['#77b19a','#3d806c','#214e48'],offline:['#a1a5ad','#737985','#48525c'],
  normal:dark?['#a1b6cf','#627f9f','#354860']:['#7189a4','#485f7c','#283950']
 }
 const [light,face,shade]=finish[state]||finish.normal
 const metal=selected?'#ffd89f':'#dbaa6e'
 const frame=dark?'#223242':'#2a3544',paper='#fff8e5'
 g.save()
 g.setTransform(1,0,0,1,0,0)
 g.clearRect(0,0,mark.width,mark.height)
 g.translate(mark.width/2,mark.height/2)
 g.scale(scale,scale)
 g.globalAlpha=1
 g.globalCompositeOperation='source-over'
 g.lineJoin=g.lineCap='round'
 const gradient=(x,y,u,v,pairs)=>{
  const ramp=g.createLinearGradient(x,y,u,v)
  for(const [offset,value] of pairs)ramp.addColorStop(offset,value)
  return ramp
 }
 const paint=(path,fill,stroke,width=1)=>{
  if(fill){g.fillStyle=fill;g.fill(path)}
  if(stroke){g.strokeStyle=stroke;g.lineWidth=width;g.stroke(path)}
 }
 {
  g.save()
  g.translate(-2,47+down*2)
  g.scale(1,.147)
  const penumbra=g.createRadialGradient(0,0,4,0,0,58)
  penumbra.addColorStop(0,dark?'#030c1799':'#1c252d57')
  penumbra.addColorStop(.73,dark?'#030c1754':'#1c252d2f')
  penumbra.addColorStop(1,'#12182300')
  g.fillStyle=penumbra
  g.fillRect(-58,-58,116,116)
  g.restore()
 }
 g.translate(-2.7,1.3+down*2.2-over*1.6)
 g.rotate(-.053-over*.027+down*.02)
 g.scale(.9,.9)

 // The hinge runs parallel to the image plane. Each projected y interval is a trapezoid.
 function panel(angle,z,rise=0,slide=0){
  const sin=Math.sin(angle),cos=Math.cos(angle)
  return (x,y)=>{
   const reach=110-y+rise,depth=z+reach*sin,m=520/(520-depth)
   return [((x-64+slide)*.982+depth*.121)*m,(44-reach*cos)*m]
  }
 }
 function path(q,points,close=true){
  const shape=new Path2D()
  for(const [i,[x,y,u,v]] of points.entries()){
   if(!i)shape.moveTo(...q(x,y))
   else if(u===undefined)shape.lineTo(...q(x,y))
   else shape.quadraticCurveTo(...q(x,y),...q(u,v))
  }
  if(close)shape.closePath()
  return shape
 }
 function line(q,points,color,width){
  paint(path(q,points,false),null,color,width)
 }
 function stud(q,x,y,r,fill,stroke,width){
  const d=new Path2D()
  const rx=(q(x+r,y)[0]-q(x-r,y)[0])*.5
  const ry=(q(x,y+r)[1]-q(x,y-r)[1])*.5
  d.ellipse(...q(x,y),rx,ry,0,0,Math.PI*2)
  paint(d,fill,stroke,width)
 }
 // Project horizontal texture strips between the four corners. The half-pixel bleed
 // covers filtering gaps without introducing a visible diagonal seam through the stock.
 function surface(key,q,rgb,alpha,y0,y1,dx=0,dy=0){
  const image=tint(key,rgb)
  const rows=detail?10:4
  g.save()
  g.globalAlpha=alpha
  for(let i=0;i<rows;i++){
   const from=y0+(y1-y0)*i/rows,to=y0+(y1-y0)*(i+1)/rows
   const [x1,a]=q(dx,from+dy),[x2,b]=q(dx+128,to+dy)
   const [x3]=q(dx,to+dy),[x4]=q(dx+128,from+dy)
   const bleed=i===rows-1?0:Math.min(.68/scale,(b-a)*.2)
   g.drawImage(image,0,from,128,to-from+(to-from)*bleed/(b-a),
    (x1+x3)/2,a,(x2+x4-x1-x3)/2,b-a+bleed)
  }
  g.restore()
 }

 const rear=panel(-.09-over*.04,-9),open=.29+.58*over-.18*down+.055*pulse
 const front=panel(open,6),backEdge=panel(open,1,-3)
 {
  const rearPath=[[17,26],[17,17,26,17],[50,17],[62,28],[102,28],[111,28,111,38],[111,99],[111,109,101,109],[27,109],[17,109,17,99]]
  const base=path(rear,rearPath)
  paint(base,gradient(-23,-47,0,41,[[0,selected?metal:light],[.31,shade],[1,frame]]),frame,2)
  g.save();g.clip(base)
  surface('coverBack',rear,frame,.46,14,112)
  g.restore()
  line(rear,rearPath.slice(0,6),selected?'#fff4d2':'#ffefd591',1.5)
  line(rear,[[25,23],[45,23]],selected?metal:paper,3.2)
  if(detail)line(rear,[[22,30],[22,91]],'#0004',1.3)
 }
 {
  const lift=5+19*over+3*pulse-8*down
  const stock=[[27,40],[27,34,33,34],[95,34],[101,34,101,40],[101,94],[101,99,96,99],[32,99],[27,99,27,94]]
  for(let n=0;n<3;n++){
   const q=panel(.035+(2-n)*-.043,n*3-7,lift*(.32+n*.34)+2-n,(n-1)*(4+over*1.8))
   const sheet=path(q,stock)
   paint(sheet,n===2?'#8c7c61':n===1?'#ded5bf':'#bcb5a9','#5c4938b3',1.2)
   if(n!==2)continue
   g.save();g.clip(sheet)
   surface('page',q,paper,1,31,102)
   g.restore()
   line(q,stock.slice(0,4),'#fffdf7',1.9)
   if(detail){
    line(q,[[82,55],[94,55]],'#af553e',2.6)
    line(q,[[79,66],[94,66]],'#bbaf97',1.9)
   }
  }
 }
 {
  const cover=[[8,63],[7,53,18,53],[63,53],[77,44],[110,44],[122,44,120,55],[113,102],[112,111,103,111],[25,111],[16,111,15,102]]
  paint(path(backEdge,cover),shade,frame,2)
  const cap=path(front,cover)
  paint(cap,gradient(-13,-20,7,45,[[0,light],[.54,face],[1,shade]]),frame,1.7)
  g.save();g.clip(cap)
  surface('coverFront',front,light,.15,40,115)
  if(detail){
   g.globalAlpha=.13
   g.fillStyle=g.createPattern(tint('weave',paper),'repeat')
   g.fillRect(-64,-32,138,85)
   g.globalAlpha=1
  }
  const beam=-42+over*46+(1-pulse)*29
  paint(cap,gradient(beam-21,0,beam+20,10,[[0,'#fff8da00'],[.54,'#fff4d91e'],[1,'#fff8da00']]))
  if(detail){
   g.setLineDash([2,2.5])
   line(front,[[14,61],[64,61],[79,51],[113,51]],'#fff6da70',.88)
   line(front,[[19,101],[108,101]],'#0d19284d',1)
   g.setLineDash([])
  }
  g.restore()
  line(front,cover.slice(0,6),gradient(-57,0,63,0,[[0,'#fff2d47e'],[.48,paper],[1,'#faefdd6e']]),1.76)
  line(front,[[24,108],[104,108]],'#ffebd25e',1.38)
  if(selected)line(front,[[81,48],[109,48]],'#ffe1a5',3)
 }
 {
  // The webbing and catch move with the front, with a little separate play in the catch.
  const web=[[23,54],[43,54],[48,109],[28,109]]
  paint(path(front,web),'#152433a3','#18233385',1)
  line(front,[[26,55],[31,107]],'#edcea568',1.14)
  line(front,[[40,55],[45,107]],'#edcea553',1)
  const catchPlate=panel(open+.04*pulse,9+over*1.5)
  surface('clasp',catchPlate,frame,.89,64,94,4,1)
  surface('clasp',catchPlate,metal,1,64,94,4,-1.5)
  line(catchPlate,[[27,65.5],[48,65.5]],'#fff1c9',2.15)
  line(catchPlate,[[19,88],[38,88]],'#905e34',1.5)
  stud(catchPlate,29,76,2.65,'#805731','#f9ca8e',.8)
  if(state!=='done'){
   if(state==='alert'){
    line(front,[[82,64],[82,81]],paper,6.7)
    stud(front,82,93,3.75,paper)
   }else if(state==='pending'){
    stud(front,82,79,15,'#ffe9ba19',paper,4.4)
    line(front,[[82,69],[82,79],[90,83]],paper,4.1)
   }else if(state==='offline'){
    line(front,[[65,78],[77,78]],paper,5.8)
    line(front,[[88,78],[100,78]],paper,5.8)
    line(front,[[88,63],[75,94]],paper,4.5)
   }else{
    line(front,[[66,74],[97,74]],paper,4.8)
    line(front,[[66,84],[84,84]],'#d3e4ed',3.5)
   }
  }
 }
 if(state==='done'){
  surface('check',front,frame,.45,57,98,16,5)
  surface('check',front,paper,1,57,98,16,2)
 }
 g.restore()
}

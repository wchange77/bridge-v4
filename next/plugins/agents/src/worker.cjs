'use strict';
const {createInterface}=require('node:readline');
const {detect}=require('./engine.cjs');
let check;
createInterface({input:process.stdin, terminal:false}).on('line',async line=>{
  let id=null;
  function send(data) {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id,...data})+'\n');}
  try {
    const req=JSON.parse(line);
    if (req?.jsonrpc!=='2.0'|| !(Number.isSafeInteger(req.id)||typeof req.id==='string'))
      return send({error:{code:-32600,message:'Invalid request'}});
    id=req.id;
    if (req.method!=='engine/detect')return send({error:{code:-32601,message:'Unknown method'}});
    if (req.params!=null && (Array.isArray(req.params)||typeof req.params!=='object'||Object.keys(req.params).length))
      return send({error:{code:-32602,message:'No parameters allowed'}});
    check ??= detect().finally(()=>{check=null});
    send({result:(await check).report});
  }catch{send({error:{code:-32603,message:'Probe failed'}})}
});

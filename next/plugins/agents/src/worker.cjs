'use strict';
const {createInterface}=require('node:readline');
const {detect,engine}=require('./engine.cjs');
const checks=new Map();
function probeOptions(params) {
  if (params==null) return {};
  if (typeof params!=='object'||Array.isArray(params)) return;
  const keys=Object.keys(params);
  if (!keys.length)return {};
  if (!['agy','dsh'].includes(engine.id)||keys.length!==1||keys[0]!=='probeNetwork') return;
  const network=params.probeNetwork;
  if (network===false)return {blocked:true};
  if (!network || typeof network!=='object'||Array.isArray(network)) return;
  for (const [k,v] of Object.entries(network)) {
    if (!/^(HTTP_PROXY|HTTPS_PROXY|ALL_PROXY|NO_PROXY|http_proxy|https_proxy|all_proxy|no_proxy)$/.test(k)
        || typeof v!=='string'||v.length>8192||/[\x00-\x1f\x7f]/.test(v)) return;
    if (k.toLowerCase()==='no_proxy') {
      if(!/^[-A-Za-z0-9._*:[\],/ ]*$/.test(v))return;
    } else {
      let url;
      try {url=new URL(v);} catch {return;}
      if (!['http:','https:','socks:','socks5:','socks5h:','socks4:','socks4a:'].includes(url.protocol) ||
          !url.hostname||url.username||url.password||url.search||url.hash||(url.pathname&&url.pathname!=='/')||v.includes('@'))return;
    }
  }
  return {network};
}
createInterface({input:process.stdin, terminal:false}).on('line',async line=>{
  let id=null;
  function send(data) {process.stdout.write(JSON.stringify({jsonrpc:'2.0',id,...data})+'\n');}
  try {
    const req=JSON.parse(line);
    if (req?.jsonrpc!=='2.0'|| !(Number.isSafeInteger(req.id)||typeof req.id==='string'))
      return send({error:{code:-32600,message:'Invalid request'}});
    id=req.id;
    if (req.method!=='engine/detect')return send({error:{code:-32601,message:'Unknown method'}});
    const opts=probeOptions(req.params);
    if (!opts) return send({error:{code:-32602,message:'Invalid probe parameters'}});
    const key=JSON.stringify(opts);
    let check=checks.get(key);
    if (!check) {
      check=detect(opts).finally(()=>{checks.delete(key);});
      checks.set(key,check);
    }
    send({result:(await check).report});
  }catch{send({error:{code:-32603,message:'Probe failed'}})}
});

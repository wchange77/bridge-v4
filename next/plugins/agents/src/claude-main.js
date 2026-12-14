const channel = new BroadcastChannel('bridge-claude-v1');
const running = new Set();
channel.onmessage = async ({data})=>{
  const ticket=data?.ticket;
  if(data?.kind!=='detect'||typeof ticket!=='string'||!/^[a-f0-9-]{36}$/.test(ticket)||running.has(ticket))return;
  running.add(ticket);
  try{
    const response=await cindy.node.request({method:'claude/detect',params:{},timeoutMs:7000});
    channel.postMessage({kind:'result',ticket,rows:response.ok?response.result:null});
  }catch{channel.postMessage({kind:'result',ticket,rows:null})}
  finally{running.delete(ticket)}
};

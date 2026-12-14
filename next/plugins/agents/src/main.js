let refresh;
async function publishState() {
  const response=await cindy.node.request({method:'engine/detect',params:{},timeoutMs:14000});
  if (!response.ok || !response.result) throw new Error('引擎检测未完成');
  const result=await fetch('/harnesses',{method:'PUT',body:JSON.stringify({harnesses:[response.result]})});
  if (!result.ok) throw new Error('宿主不支持更新引擎状态');
}
function refreshState(){
  refresh ??= publishState().catch(()=>console.warn('未更新本机引擎状态')).finally(()=>{refresh=null});
}
cindy.onHostMessage(msg=>{if(msg.type==='harnesses-refresh-requested')refreshState()});
refreshState();

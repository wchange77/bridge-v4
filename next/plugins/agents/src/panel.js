const channel=new BroadcastChannel('bridge-claude-v1');
const list=document.querySelector('#entries');
const statusText=document.querySelector('#status');
const button=document.querySelector('#inspect');
let active=null, retry, timeout;
function finish(rows){
  active=null;
  clearTimeout(timeout);
  clearInterval(retry);
  button.disabled=false;
  list.replaceChildren();
  if(!Array.isArray(rows)){statusText.textContent='暂时无法核实入口，请稍后重试。';return}
  statusText.textContent='入口检测不代表已登录。可选中命令，在原环境核对后使用。';
  for(const item of rows){
    const card=document.createElement('section');
    const row=document.createElement('div');
    const name=document.createElement('strong');
    const badge=document.createElement('small');
    const note=document.createElement('p');
    name.textContent=item.title;
    badge.textContent=item.detected?'检测到入口':'未检测到';
    badge.dataset.detected=String(Boolean(item.detected));
    note.textContent=item.detail;
    row.append(name,badge);
    card.append(row,note);
    if(item.detected&&item.command){
      const command=document.createElement('code');
      command.textContent=item.command;
      card.append(command);
    }
    list.append(card);
  }
}
channel.onmessage=({data})=>{
  if(active&&data?.kind==='result'&&data.ticket===active)finish(data.rows);
};
button.addEventListener('click',async()=>{
  if(active)return;
  const ticket=crypto.randomUUID();
  active=ticket;
  button.disabled=true;
  statusText.textContent='正在检查…';
  list.replaceChildren();
  timeout=setTimeout(()=>finish(null),11000);
  try{
    const res=await fetch('cindy-ghost://'+location.host+'/wake');
    if(active!==ticket)return;
    if(!res.ok){finish(null);return}
    const send=()=>channel.postMessage({kind:'detect',ticket});
    send();retry=setInterval(send,800);
  }catch{if(active===ticket)finish(null)}
});

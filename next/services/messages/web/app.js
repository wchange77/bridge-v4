'use strict';
(()=>{
  const $=id=>document.getElementById(id);
  function homeEntry(){
    if(!isSecureContext||!('serviceWorker' in navigator))return;
    if(location.pathname==='/'){$('homeLink').hidden=false;return;}
    if(location.pathname!=='/phone/'||location.search||location.hash)return;
    for(const [rel,href] of [['manifest','/phone/app.webmanifest'],['apple-touch-icon','/phone/mark.png']]){
      document.head.append(Object.assign(document.createElement('link'),{rel,href}));
    }
    const button=$('install'),hint=$('homeHint');
    const describe=text=>{hint.textContent=text;hint.hidden=!text;};
    const guide='在浏览器菜单或分享菜单中选择“添加到主屏幕”。';
    let prompt=null;
    window.addEventListener('beforeinstallprompt',event=>{
      event.preventDefault();
      prompt=event;button.hidden=false;describe('');
    });
    button.onclick=async()=>{
      const request=prompt;
      if(!request)return;
      prompt=null;button.hidden=true;
      try{
        await request.prompt();
        if((await request.userChoice).outcome!=='accepted')describe(guide);
      }catch{describe(guide);}
    };
    window.addEventListener('appinstalled',()=>{prompt=null;button.hidden=true;describe('');});
    describe(guide);
    navigator.serviceWorker.register('/phone/sw.js',{scope:'/phone/',updateViaCache:'none'})
      .catch(()=>describe('此浏览器无法启用离线提示，仍可在线使用。'));
  }
  homeEntry();
  const names={queued:'排队中',preparing:'准备中',running:'执行中',done:'已完成',rejected:'未受理',
    unknown:'待本机核对',unconfirmed:'待查询',cancelled:'已撤回',expired:'已过期'};
  const roles={view:'仅查看状态',read:'可阅读对话',send:'可确认发送'};
  const via={desktop:'桌面',mobile:'手机',wechat:'微信',wecom:'企业微信',feishu:'飞书',lark:'Lark',
    dingtalk:'钉钉',telegram:'Telegram',discord:'Discord',slack:'Slack',plugin:'消息插件',imessage:'iMessage'};
  const errors={stale:'会话已变化，请刷新后再核对。',private:'内容涉及私有信息，未发送。',integrity:'无法核实消息，请在原设备检查。',
    denied:'当前访问未获授权，请重新配对。',invalid:'请核对输入内容。',unknown:'上次执行结果未明，请在执行端核对。',
    occupied:'请等待当前任务结束。',conflict:'此编号已有记录，请先查询。',unavailable:'执行端暂不可用，请稍后刷新。'};
  const time=n=>new Date(n).toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit',hour12:false});
  const newId=()=>Array.from(crypto.getRandomValues(new Uint8Array(16)),b=>b.toString(16).padStart(2,'0')).join('');
  let session=null,view=null,cursor=0,more=false,working=false,syncing=false,confirmation=null,online=false,revision=0;
  const rows=new Map();
  const tabKey='crush.tab';
  let tab='';
  function forget(){
    tab='';
    try{sessionStorage.removeItem(tabKey);}catch{}
  }
  const unresolved=()=>{
    try{return sessionStorage.getItem('crush.wait.'+session.id);}catch{return null;}
  };
  function pending(id){
    try{
      const key='crush.wait.'+session.id;
      if(id)sessionStorage.setItem(key,id);
      else sessionStorage.removeItem(key);
    }catch{}
    $('pendingId').textContent=id||'';
    $('pending').hidden=!id;$('checked').hidden=true;
  }
  function note(text=''){
    $('notice').hidden=!text;
    $('notice').textContent=text;
  }
  function clear(){
    revision++;
    view=null;cursor=0;online=false;more=false;confirmation=null;rows.clear();
    $('messages').replaceChildren();
    $('prompt').close();
    for(const name of ['reviewText','reference','destination','project','context','session','access','pendingId','updated','risk'])
      $(name).textContent='';
    $('text').value='';$('reply').checked=false;
    $('code').value='';
    $('room').hidden=true;$('leave').hidden=true;$('reconnect').hidden=true;
    $('pending').hidden=true;$('checked').hidden=true;
  }
  function suspend(message){
    if(confirmation?.ticket)dismiss();
    clear();
    if(session){
      $('connect').hidden=true;
      $('reconnect').hidden=false;
      $('leave').hidden=false;
      note(message);
    }
  }
  function lock(message='',expired=true){
    if(expired)forget();
    clear();session=null;
    $('connect').hidden=false;
    $('code').value='';
    note(message);
  }
  async function post(url,payload){
    const headers={'Content-Type':'application/json','X-Crush':'1','X-Crush-Tab':tab};
    if(session)headers['X-Crush-Session']=session.csrf;
    const resp=await fetch(url,{method:'POST',headers,body:JSON.stringify(payload),cache:'no-store',
      credentials:'same-origin',redirect:'error',signal:AbortSignal.timeout(15000)});
    const result=await resp.json();
    if(!resp.ok||!result.ok)throw Error(result.error||'connection');
    return result.data;
  }
  const call=payload=>post('/api',payload);
  function showError(e){
    if(['denied','disabled','integrity','mismatch'].includes(e.message))lock(errors[e.message]||errors.denied);
    else note(errors[e.message]||'连接已中断。未确认的消息不会自动重发。');
  }
  function controls(){
    const waiting=!$('pending').hidden;
    const locked=working||syncing||!!confirmation;
    $('refresh').disabled=locked;
    $('text').disabled=$('reply').disabled=working||waiting||!!confirmation;
    $('lookup').disabled=locked;
    $('checked').disabled=locked;
    $('reconnect').disabled=locked;
    $('leave').disabled=working;
    $('more').disabled=locked;
    $('count').textContent=$('text').value.length+' / 1200';
    const reason=!online?'连接中断，请先刷新。':!view?.online?'执行端离线，暂不能发送。':
      view.hold?.status==='unknown'?errors.unknown:view.hold?errors.occupied:
      waiting?'请先查询原回执。':more?'请先载入剩余记录。':'';
    $('blocked').textContent=reason;
    $('review').disabled=locked||!!reason||!$('text').value.trim()||view?.role!=='send';
  }
  const el=(tag,cls,text)=>{
    const node=document.createElement(tag);
    if(cls)node.className=cls;
    if(text!==undefined)node.textContent=text;
    return node;
  };
  function render(){
    if(!view||!session)return;
    $('room').hidden=false;$('connect').hidden=true;$('leave').hidden=false;$('reconnect').hidden=true;
    $('mode').textContent=session.mode==='cloud'?'云端扩展':'私有协作';
    $('project').textContent=view.project;
    $('context').textContent=[view.repo,view.to,view.source==='codex'?'Codex · 只读':'Claude · 无工具'].join('  /  ');
    $('signal').className='badge'+(online&&view.online?' good':' caution');
    $('signal').textContent=!online?'连接中断':view.online?'执行端在线':'执行端离线';
    $('access').textContent=roles[view.role];
    $('session').textContent='设备 '+session.id+' · 授权至 '+time(session.until);
    $('compose').hidden=view.role!=='send';
    $('readOnly').hidden=view.role==='send';
    $('readOnly').textContent=view.role==='view'?'当前仅可查看状态，不显示消息正文。':'当前仅可阅读，不能发送消息。';
    $('empty').hidden=rows.size>0;$('more').hidden=!more;
    const list=document.createDocumentFragment();
    for(const item of [...rows.values()].sort((a,b)=>a.created-b.created||a.cursor-b.cursor)){
      const article=el('article','pane msg'),meta=el('div','meta');
      const label=[via[item.via],time(item.created)].filter(Boolean).join(' · ');
      const badge=item.status==='done'?'good':['unknown','expired','rejected'].includes(item.status)?'caution':'';
      meta.append(el('small','',label),el('span','badge '+badge,names[item.status]));
      article.append(meta);
      if(item.text)article.append(el('p','',item.text));
      if(item.answer){
        const answer=el('div','answer');
        answer.append(el('b','','执行端回复'),document.createTextNode(item.answer));
        article.append(answer);
      }
      if(item.status==='unknown')article.append(el('p','',errors.unknown));
      const details=el('details');
      details.append(el('summary','','编号 '+item.id.slice(0,8)),el('code','',item.id));
      article.append(details);
      if(item.cancel&&view.role==='send'&&['queued','preparing'].includes(item.status)){
        const cancel=el('button','link','撤回本轮');
        cancel.addEventListener('click',()=>{
          if(working||syncing||confirmation||!online)return;
          confirmation={kind:'cancel',id:item.id};
          review('撤回这条消息？',item.text,'已交给执行端的任务无法撤回。',item.id,'确认撤回');
        });
        article.append(cancel);
      }
      list.append(article);
    }
    $('messages').replaceChildren(list);
    controls();
  }
  async function sync(auto=false){
    if(!session||working||syncing||confirmation||document.hidden)return;
    const stamp=revision;
    syncing=true;controls();
    try{
      const page=await call({op:'sync',after:cursor,...(view?{version:view.version}:{})});
      if(stamp!==revision||!session||document.hidden)return;
      if(view&&view.version!==page.state.version){lock(errors.stale);return;}
      const changed=!online||!view||page.items.length||JSON.stringify(view)!==JSON.stringify(page.state)||more!==page.more;
      if(!view)pending(unresolved());
      view=page.state;cursor=page.after;more=page.more;online=true;
      if(view.hold)$('checked').hidden=true;
      for(const item of page.items)rows.set(item.id,item);
      while(rows.size>100)rows.delete(rows.keys().next().value);
      if(rows.has($('pendingId').textContent)){
        pending(null);$('text').value='';$('reply').checked=false;
      }
      if(changed)render();
      $('updated').textContent='已更新 '+new Date().toLocaleTimeString('zh-CN',{hour12:false});
      if(!auto||changed)note();
    }catch(e){
      if(stamp!==revision)return;
      online=false;
      if(e.message==='stale'){lock(errors.stale);return;}
      if(['denied','disabled','integrity','mismatch'].includes(e.message))showError(e);
      else suspend('连接中断，请重新核对。未确认的消息不会自动重发。');
    }finally{syncing=false;controls();}
  }
  async function enter(info){
    clear();session=info;
    $('connect').hidden=true;$('leave').hidden=false;$('room').hidden=false;
    $('compose').hidden=true;
    pending(unresolved());
    await sync();
  }
  function review(title,text,risk,reference,button){
    $('promptTitle').textContent=title;
    $('destination').textContent=[view.project,view.repo,view.to,view.source].join(' / ');
    $('reviewText').textContent=text;
    $('risk').textContent=risk;
    $('reference').textContent=reference;
    $('confirm').textContent=button;
    $('prompt').showModal();$('dismiss').focus();
    controls();
  }
  $('pairForm').addEventListener('submit',async event=>{
    event.preventDefault();
    if($('pair').disabled)return;
    const code=$('code').value.toLowerCase().replace(/\s+/g,'');
    if(!/^[0-9a-f]{16}$/.test(code)){note('请输入 16 位配对码。');return;}
    $('pair').disabled=true;$('code').value='';
    try{
      tab=newId();
      const info=await post('/pair',{code});
      try{sessionStorage.setItem(tabKey,tab);}catch{}
      await enter(info);
    }
    catch{lock('配对失败，请检查地址和配对码。连续尝试较多时，请稍后重试。');}
    finally{$('pair').disabled=false;}
  });
  $('text').addEventListener('input',controls);
  $('refresh').onclick=()=>sync();
  $('reconnect').onclick=()=>sync();
  $('more').onclick=()=>sync();
  $('compose').addEventListener('submit',async event=>{
    event.preventDefault();
    if($('review').disabled)return;
    const stamp=revision;
    const text=$('text').value,reply=$('reply').checked;
    working=true;controls();note();
    try{
      const draft=await call({op:'preview',text,reply,event:newId(),version:view.version,previous:view.previous});
      if(stamp!==revision||document.hidden)return;
      if(!draft.ticket||draft.state.version!==view.version){pending(draft.id);return;}
      confirmation={...draft,kind:'send',text};
      review('确认发送',text,'使用执行端的原生账号，可能消耗模型额度。任务说明经舰艇转发。'+
        (reply?'允许同步本轮回复。':'回复保留在执行端。'),draft.id,'确认发送');
    }catch(e){if(stamp===revision)showError(e);}
    finally{working=false;controls();}
  });
  function dismiss(){
    const prior=confirmation;
    confirmation=null;$('prompt').close();controls();
    if(prior?.ticket)void call({op:'discard',ticket:prior.ticket}).catch(()=>{});
  }
  $('dismiss').onclick=dismiss;
  $('prompt').oncancel=event=>{event.preventDefault();dismiss();};
  $('confirm').onclick=async()=>{
    const d=confirmation;
    if(!d||working||document.hidden)return;
    const stamp=revision;
    confirmation=null;working=true;
    $('prompt').close();
    if(d.kind==='checked'){
      pending(null);$('text').value='';$('reply').checked=false;
      working=false;controls();note('已解除本机提醒，原任务不会重发。');return;
    }
    if(d.kind==='send')pending(d.id);
    controls();
    let known=false;
    try{
      const result=await call(d.kind==='send'?{op:'confirm',id:d.id,ticket:d.ticket}:{op:'cancel',id:d.id});
      if(stamp!==revision)return;
      if(result.status==='unconfirmed')note('暂未收到确认，请查询原回执。');
      else{
        known=true;pending(null);
        if(d.kind==='send'&&$('text').value===d.text){$('text').value='';$('reply').checked=false;}
      }
    }catch(e){if(stamp===revision)showError(e);}
    finally{working=false;controls();}
    if(known)await sync();
  };
  $('lookup').onclick=async()=>{
    if(working||syncing)return;
    working=true;controls();
    const stamp=revision;
    try{
      const item=await call({op:'get',id:$('pendingId').textContent,version:view.version});
      if(stamp!==revision)return;
      rows.set(item.id,item);pending(null);render();note('已查询原回执，当前状态为'+names[item.status]+'。');
    }catch(error){
      if(stamp!==revision)return;
      $('checked').hidden=true;
      if(!['missing','denied'].includes(error.message)){showError(error);return;}
      try{
        const state=await call({op:'state'});
        if(stamp!==revision)return;
        if(!view||view.version!==state.version){lock(errors.stale);return;}
        view=state;
        $('checked').hidden=state.hold!==null;
        note('未能确认原回执，请在发起设备和执行端核对。');
      }catch(e){if(stamp===revision)showError(e);}
    }
    finally{working=false;controls();}
  };
  $('checked').onclick=()=>{
    if(working||syncing||confirmation||!online||!view||view.hold||$('checked').hidden)return;
    const id=$('pendingId').textContent;
    confirmation={kind:'checked',id};
    review('已在发起设备和执行端核对？','请保留编号，并确认原任务已处理或未受理。',
      '仅解除本机提醒，不会撤回、重发或修改原回执。',id,'已核对');
  };
  $('leave').onclick=async()=>{
    if(!session||working)return;
    const request=post('/leave',{});
    lock('已隐藏本机内容。');
    try{
      const status=(await request).status;
      note(status==='unconfirmed'?'已断开，排队状态请在发起设备复核。':'已断开连接。');
    }catch{note('服务暂时不可用，请在发起设备撤销此连接。');}
  };
  document.addEventListener('visibilitychange',()=>{
    if(document.hidden)suspend('返回后将重新核对授权。');
    else if(session)void sync();
  });
  window.addEventListener('offline',()=>suspend('网络已断开，恢复连接后将先查询回执。'));
  window.addEventListener('online',()=>{if(session)void sync();});
  window.addEventListener('pagehide',clear);
  window.addEventListener('pageshow',event=>{if(event.persisted)void open();});
  async function open(){
    try{
      tab=sessionStorage.getItem(tabKey)||'';
      if(!/^[0-9a-f]{32}$/.test(tab)){lock();return;}
      await enter(await post('/open',{}));
    }catch(error){
      if(['denied','disabled','stale'].includes(error.message))lock();
      else lock('暂时无法恢复连接，请稍后刷新。',false);
    }
  }
  let checking=false;
  async function checkAccess(){
    if(!session||document.hidden||checking)return;
    if(session.until<=Date.now()){lock('本次授权已到期。');return;}
    const draft=confirmation;
    if(!draft){await sync(true);return;}
    const stamp=revision;
    checking=true;
    try{
      const state=await call({op:'state'});
      if(stamp!==revision||draft!==confirmation)return;
      if(state.version!==view.version){lock(errors.stale);return;}
      if((draft.kind==='send'&&(draft.until<=Date.now()||!state.online||state.hold||state.previous!==view.previous))||
        (draft.kind==='cancel'&&draft.id!==state.hold?.id)||(draft.kind==='checked'&&state.hold)){
        dismiss();await sync();note(errors.stale);
      }
    }catch(e){
      if(stamp===revision&&draft===confirmation){
        if(['denied','disabled','stale','integrity'].includes(e.message))lock(errors.denied);
        else suspend('连接已中断，本次确认已取消。');
      }
    }finally{checking=false;}
  }
  setInterval(()=>void checkAccess(),6000);
  void open();
})();

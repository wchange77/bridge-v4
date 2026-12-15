'use strict';
(()=>{
  const root=document.documentElement;
  const byId=id=>document.getElementById(id);
  const title=byId('guide-name'),hint=byId('guide-hint'),go=byId('guide-next');
  const english=()=>root.lang==='en';
  const copy={
    overview:[
      ['先看网络是否就绪','轻点下面任一读数，可查看正常标准和下一步。出口实测会联网。','查看原因','inspect'],
      ['Check readiness','Select a reading for its details. A live test uses the network.','Inspect','inspect']],
    inspect:[
      ['定位需要处理的项目','展开检查项看原因，也可在配置预览中核对将生效的内容。','去配置','setup'],
      ['Find issues','Expand a row to see why it failed. Preview any changes before applying.','Setup','setup']],
    setup:[
      ['按步骤设置这台设备','先检查已有组件，再按向导准备配置。保存和应用会分开确认。','检查组件','doctor'],
      ['Set up this workstation','Inspect installed components, then review changes before saving and applying.','Check','doctor']],
    fleet:[
      ['先检查连接，再选设备','一键连接只检查已登记设备。选中一台后可以查看问题，再决定是否修复。','回到总览','overview'],
      ['Check registered devices','Connect checks registered devices. Select one to review its state before repair.','Overview','overview']],
  };
  function render(){
    const key=root.dataset.screen||'overview', zh=!english();
    const [name,body,button,target]=(copy[key]||copy.overview)[zh?0:1];
    title.textContent=name;hint.textContent=body;go.textContent=button;go.dataset.target=target;
    if(zh) {
      byId('btn-lang').setAttribute('aria-label','切换语言');
      byId('btn-offline').title='重新检查本机';
      byId('btn-offline').setAttribute('aria-label','重新检查本机');
      byId('agent-input').placeholder='说明你的需求，例如“检查本机网络”或“帮我配置这台设备”';
      byId('agent-badge').textContent='本机处理';
      byId('agent-foot-left').textContent='敏感信息仅供本机向导使用，不会发送给对话模型。';
    }
  }
  go.addEventListener('click',()=>{
    if(go.dataset.target==='doctor'){
      byId('drawer-setup').open=true;
      byId('drawer-setup').scrollIntoView({block:'start'});
      byId('doctor-refresh').focus({preventScroll:true});
    }else document.querySelector('[data-view="'+go.dataset.target+'"]')?.click();
  });
  new MutationObserver(render).observe(root,{attributes:true,attributeFilter:['lang','data-screen']});
  render();
})();

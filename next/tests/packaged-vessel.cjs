'use strict';
// This probe interacts only with the Xvfb instance in the disposable PID,
// network and home namespaces created by packaged-history.sh.
const assert=require('node:assert/strict');
const {spawnSync}=require('node:child_process');
const {setTimeout:delay}=require('node:timers/promises');
const {fleet,bind,route,daemon,write,turns,until}=require('./tests/cross-device/vessel-fixture.cjs');

function dialogFor(env=process.env){
  function x(command,...args){
    const result=spawnSync(command,args,{env,encoding:'utf8',timeout:2000});
    return result.status===0?result.stdout.trim():'';
  }
  function visible(){
    return x('xdotool','search','--onlyvisible','--name','.*').split(/\n/).filter(id=>/^\d+$/.test(id)).map(id=>{
      const geometry=x('xdotool','getwindowgeometry','--shell',id);
      const width=Number(/^WIDTH=(\d+)/m.exec(geometry)?.[1]);
      const height=Number(/^HEIGHT=(\d+)/m.exec(geometry)?.[1]);
      return {id,width,height,title:x('xdotool','getwindowname',id).slice(0,60)};
    }).filter(w=>w.width>180&&w.height>72&&w.title).sort((a,b)=>b.width*b.height-a.width*a.height);
  }
  function focus(id){
    x('xdotool','windowfocus','--sync',id);
    assert.equal(x('xdotool','getwindowfocus','-f'),id);
  }
  async function answer(page,button,accept){
    await page.bringToFront();
    const windows=visible();
    const owner=windows[0];
    assert(owner);
    focus(owner.id);
    await until(()=>page.evaluate(()=>document.hasFocus()),'focused desktop');
    await button.click({timeout:5000});
    const modal=await until(()=>{
      const candidate=visible().find(w=>windows.every(other=>other.id!==w.id));
      if(!candidate)return;
      if(!candidate.title.includes('确认协作执行')){
        const parent=x('xprop','-id',candidate.id,'WM_TRANSIENT_FOR');
        if(!parent.includes('0x'+Number(owner.id).toString(16)))return;
      }
      return candidate;
    },'native confirmation',7500);
    focus(modal.id);
    await delay(150);
    x('xdotool','key','--clearmodifiers',...(accept?['Tab','Return']:['Escape']));
    await until(()=>!visible().some(w=>w.id===modal.id),'dialog closed',4500);
    focus(owner.id);
  }
  
  return {answer,visible,focus,x};
}
const dialog=dialogFor();
const {answer,visible}=dialog;

module.exports=async({page,changePlugin,observations})=>{
  assert.equal(__filename,'/qa/packaged-vessel.cjs');
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  assert.equal(process.env.HOME,'/home/test');
  assert.match(process.env.DISPLAY,/^:\d+$/);
  const after=[];
  try{
    const f=await fleet({after:fn=>after.push(fn)});
    bind({home:'/home/test'},f.endpoint,f.credentials[route.from]);
    const worker=daemon(f);
    after.push(()=>worker.stop());
    await worker.online();
    const starts=()=>observations().filter(it=>it.key==='turn/start'||it.key==='thread/start').length;
    const local=starts();
    await page.setViewportSize({width:1030,height:760});
    await page.evaluate(()=>{location.hash='#/settings?tab=shared-tasks';});
    const panel=page.getByTestId('bridge-shares');
    await panel.getByRole('button',{name:'协作执行'}).click({timeout:14000});
    const view=page.getByTestId('bridge-runs');
    const textbox=view.getByRole('textbox',{name:'公开任务说明'});
    const button=view.getByRole('button',{name:'核对并发送'});
    await view.getByText('可接收',{exact:true}).waitFor({timeout:13000});
    assert.equal(await textbox.inputValue(),'');
    assert(await button.isDisabled());
    await textbox.fill('Check the public example.');
    await page.screenshot({path:'/results/send.png'});
    await answer(page,button,false);
    await view.getByText(/已取消，任务说明/).waitFor({timeout:6000});
    assert.equal((await f.ok(route.from,{op:'recent'})).runs.length,0);
    assert.equal(turns(f.receiver),0);
    assert.equal(await textbox.inputValue(),'Check the public example.');
    await answer(page,button,true);
    await view.getByText(/已收到舰艇回执/).waitFor({timeout:8000});
    await until(async()=> (await f.ok(route.from,{op:'recent'})).runs[0]?.status==='done','remote completion',22000);
    const refresh=view.getByRole('button',{name:'刷新'});
    await refresh.click();
    await view.getByText('已完成',{exact:false}).waitFor({timeout:7000});
    const rows=(await f.ok(route.from,{op:'recent'})).runs;
    assert.equal(rows.length,1);
    assert.equal(turns(f.receiver),1);
    assert.equal(starts(),local);
    assert.equal(await textbox.inputValue(),'');
    assert.equal(await view.locator('code').innerText(),rows[0].id);
    assert.equal(await view.evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
    await page.screenshot({path:'/results/receipt.png'});
    await worker.stop();
    await refresh.click();
    await view.getByText(/目标设备尚未准备好/).waitFor({timeout:7000});
    await textbox.fill('Never send after revoke');
    assert(await button.isDisabled());
    write(f.policy,{...f.permissions,generation:2,routes:[]});
    await refresh.click();
    await view.getByText(/没有可用的执行方向/).waitFor({timeout:7000});
    assert.equal(await textbox.count(),0);
    assert.equal(await view.locator('code').count(),0);
    assert(!(await view.innerText()).includes(route.to));
    await changePlugin('bridge-vessel','disable');
    await refresh.click();
    await view.getByText('请先在插件页启用舰艇。').waitFor({timeout:9000});
    assert.equal(starts(),local);
    assert.equal(turns(f.receiver),1);
    console.log('CRUSH_QA_OK vessel native confirm, cancel, single remote run, receipt, offline, revoke and plugin disable');
  }catch(error){
    console.log('qa-vessel-windows',JSON.stringify(visible()).slice(0,158));
    await page.screenshot({path:'/results/failure-vessel.png'}).catch(()=>{});
    throw error;
  }finally{
    for(const fn of after.reverse())await fn();
  }
};
module.exports.answer=answer;

module.exports.dialog=dialog;
module.exports.dialogFor=dialogFor;

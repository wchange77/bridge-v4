import { readFileSync } from 'node:fs';
import { strict as assert } from 'node:assert';
import { test } from 'node:test';
import vm from 'node:vm';
const source = readFileSync(new URL('./src/ui/statusbar.html',import.meta.url),'utf8');
const htmlScript=source.split('<script type="module">')[1].split('</script>')[0];
function status(action, reply, ok=true) {
  const nodes=new Map();
  const doc={getElementById(id){if(!nodes.has(id))nodes.set(id,{className:'',textContent:''});return nodes.get(id)}};
  const ctx=vm.createContext({document:doc,reply,ok,action,clearTimeout:()=>{},setTimeout:()=>0});
  const logic=htmlScript.slice(0,htmlScript.indexOf("document.getElementById('btn-doctor').onclick"));
  vm.runInContext(logic+'; renderResult(action,ok,reply,reply?.message)',ctx);
  return {label:nodes.get('state-pill').textContent,style:nodes.get('state-pill').className,detail:nodes.get('chip-egress').textContent};
}
const yes={installed:true,exitCode:0};
const goodDoctor={...yes,healthy:true,data:{summary:{total:4,ready:4,all_ready:true}}};
const goodVerify={...yes,passed:true,data:{ok:true,blocking_count:0}};
const goodFleet={...yes,data:{summary:{total:3,ok:3,offline:0,errors:0,warnings:0}}};
for(const [action,good]of [['doctor',goodDoctor],['verify',goodVerify],['fleet',goodFleet]]){
 test(action+' requires positive evidence',()=>{assert.equal(status(action,good).label,'通过')});
 for(const [tag,r]of [['absent',{installed:false,ok:false,errorCode:'WNK_NOT_FOUND'}],['invalid',{}],['empty',null],['incomplete',yes],['nonzero exit',{...good,exitCode:2}],['tool failure',{...good,ok:false}]]){
  test(action+' rejects '+tag,()=>assert.notEqual(status(action,r).style,'pill ok'));
 }
 test(action+' failed transport overrides payload',()=>assert.notEqual(status(action,good,false).style,'pill ok'));
}
test('partial readiness and blocking results',()=>{
 assert.notEqual(status('doctor',{...goodDoctor,data:{summary:{ready:1,total:2}}}).style,'pill ok');
 assert.notEqual(status('verify',{...goodVerify,data:{ok:true,blocking_count:1}}).style,'pill ok');
 assert.notEqual(status('fleet',{...goodFleet,data:{summary:{total:3,ok:3,warnings:1}}}).style,'pill ok');
});
const main = readFileSync(new URL('./src/main.js',import.meta.url),'utf8');
async function fake(tool,args,result){
 let call,reply,requests=[],badges=[];
 const sdk={onHostMessage(f){call=f},send(m){if(m.type==='tool-result')reply=m;if(m.type==='badge')badges.push(m);},node:{request:async req=>{requests.push(req);return {ok:true,result}}}};
 vm.runInNewContext(main,{cindy:sdk,fetch:async()=>({ok:true,json:async()=>({})}),BroadcastChannel:class{addEventListener(){}postMessage(){}}});
 await call({type:'tool-call',callId:'qa',tool,args});
 return {reply,requests,badges};
}
test('host badges publish a short summary with the real unread contract', async()=>{
 const {badges}=await fake('net_doctor',{}, {ok:false,installed:false,errorCode:'WNK_NOT_FOUND'});
 assert.equal(badges[0].unread,true);
 assert.match(badges[0].summary,/wnk/);
 assert(!Object.hasOwn(badges[0],'text'));
 const ready=await fake('net_doctor',{},goodDoctor);
 assert.equal(ready.badges[0].unread,false);
});
for(const name of ['net_doctor','net_verify','net_plan','net_privacy_lint','net_fleet_probe']){
 test(name+' propagates missing worker tool',async()=>{
  const {reply}=await fake(name,{}, {ok:false,installed:false,errorCode:'WNK_NOT_FOUND'});
  assert.equal(reply.ok,false);assert.equal(reply.errorCode,'WNK_NOT_FOUND');
 });
}
test('local advice depends on missing components and keeps narrative on device',async()=>{
 const input='测试局域网协作 QA-OFFLINE-INPUT';
 const {reply,requests}=await fake('net_setup_preview',{input},{...yes,healthy:false,data:{summary:{missing_installs:['tailscale','other-private-value']}}});
 assert.equal(reply.ok,true);assert.equal(reply.result.effectState,'not_executed');
 assert.equal(reply.result.purpose,'局域网协作');
 assert.deepEqual(requests.map(t=>t.method),['doctor']);assert(!JSON.stringify(requests).includes(input));assert(!JSON.stringify(reply).includes('other-private-value'));
 assert(reply.result.nextSteps.some(text=>text.includes('Tailscale')));
});
test('a preview never changes a machine when wnk is unavailable',async()=>{
 const {reply,requests}=await fake('net_setup_preview',{input:'检查隐私'},{ok:false,installed:false});
 assert.equal(reply.result.ready,false);assert.equal(reply.result.available,false);assert.deepEqual(requests.map(t=>t.method),['doctor']);
});
test('a preview never invokes an action without confirmation',async()=>{
 const {reply,requests}=await fake('net_apply_safe',{action:'apply',confirm:false},null);
 assert.equal(reply.result.effectState,'not_executed');assert.equal(requests.length,0);
});

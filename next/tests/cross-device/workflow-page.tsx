import { ctx, mountPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/harness';
import WorkflowPanel from '../../.work/cindy-100/apps/desktop/src/renderer/features/cc-agent/workflow/WorkflowPanel';

const cases = ['off','private','empty','draft','dirty','parallel','paused','unknown','gate','commit','manual','blocked','done'];
const scenario = ctx.case === 'default' ? 'draft' : ctx.case;
const head = 'a8b367f1c4'.repeat(4);
const created = 1_800_000_000_000;
const base = {schema:'crush.workflow/1',project:'public-demo',repo:'network',edits:true,vessel:true};
const targets = ['local-codex','remote-win-laptop-codex','remote-mac-codex','local-claude','orca-review'].map(id => ({
  id, source:id==='orca-review'?'orca':id.split('-').at(-1),
  device:id.startsWith('remote')?id.split('-').slice(1,-1).join('-'):'local',
  ready:scenario!=='empty',local:id.startsWith('local'),write:id==='local-codex',external:id==='orca-review',
}));
const draft = ['empty','draft','dirty'].includes(scenario);
const hosts = { ...base,head,dirty: scenario==='dirty',targets,
  recommended:{worker:scenario==='empty'?'':'local-codex',reviewer:'',checks:[]} };
const state = scenario==='parallel'?'running':scenario;
const steps = ({
  parallel:['done','running','queued','waiting'],paused:['done','waiting','waiting','waiting'],
  unknown:['done','unknown','done','waiting'],gate:['done','waiting','waiting','waiting'],
  commit:['commit','waiting','waiting','waiting'],manual:['done','manual','done','waiting'],
  blocked:['done','rejected','done','waiting'],done:['done','done','done','done'],
} as Record<string,string[]>)[scenario] ?? [];
const roles = [scenario==='commit'?'edit':'analyze','verify','verify','review'];
const tasks = steps.map((status,i)=>{
  const target=targets[scenario==='manual'&&i===1?4:i];
  const done=['done','manual','commit'].includes(status);
  return {id:String(i+1).repeat(32),role:roles[i],target,status,canRetry:status==='rejected',needs:[],
    attempts:status==='waiting'?[]:[{id:'b'.repeat(32),head,target,status,at:created,
      started:done||status==='running',summary:done&&(target.local||target.external)?'已核对公开提交和接口边界。':undefined,
      ...(done?{proof:{head,actor:'1'.repeat(64),session:'2'.repeat(64),digest:'3'.repeat(64),decision:'pass',
        ...(roles[i]==='verify'&&!target.external?{execution:{command:'node:test-v1',passed:12,exitCode:0,
          suite:'4'.repeat(64),artifact:'5'.repeat(64),finished:created+50}}:{})}}:{}),
      ...(target.external?{external:{task:'public-review',dispatch:'fixture'}}:{})}]};
});
const latest={id:'f'.repeat(32),revision:12};
const run={...latest,head,base:head,created,updated:created,state,tasks,mode:'cross',order:'parallel',
  active:['parallel','unknown'].includes(scenario),paused:scenario==='paused',gate:scenario==='gate'?'pending':'none',
  stopped:false,obsolete:false,events:[{at:created,kind:'start'}],
  text:'检查公开工程的网络设置，分别在 Windows 和 Mac 上验证，再复核异常处理。'};
const status={...base,latest:draft?null:latest,run:draft?null:run,history:draft?[]:[{...latest,head,state,updated:created,steps:4}],
  tree:scenario==='commit'?{name:'work-'+run.id,retained:true,head:'d'.repeat(40),dirty:false}:null};
void mountPage({
  cases,
  host:{bridgeWorkspace:async({op}:{op:string})=>{
    if (scenario==='off'||scenario==='private')return {ok:false,error:scenario==='off'?'connection':'private'};
    if (op==='workflow-status')return {ok:true,data:status};
    if (op==='workflow-discover')return {ok:true,data:hosts};
    throw Error('Read-only UI fixture');
  }},
  render:()=> <WorkflowPanel onClose={()=>{}}/>,
});

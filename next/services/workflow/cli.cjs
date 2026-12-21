'use strict';
const path=require('node:path');
const {check}=require('../../packages/protocol/index.cjs');
const {runLink,workflowCall}=require('../../plugins/vessel/bridge-vessel/node/vessel.cjs');
const {parse:parseVessel,serve}=require('../vessel/cli.cjs');
const {LocalPort}=require('../vessel/port.cjs');
const {Project,publicUser}=require('./project.cjs');
const {Lead}=require('./lead.cjs');
const {receiver}=require('./remote.cjs');
const {bridgeIssue,label,hash}=require('./contract.cjs');

const usage=[
  'node workflow.cjs lead --public --workspace ABSOLUTE --project PROJECT --repo REPO --allow codex,claude [--vessel] [--allow-edits] [--review-diff] [--test-suite FILE --test-sha256 HEX]',
  'node workflow.cjs work --public --workspace ABSOLUTE --project PROJECT --repo REPO --from DEVICE --to DEVICE --source codex|claude [--review-diff] [--test-suite FILE --test-sha256 HEX]',
  'node workflow.cjs workspace --public --workspace ABSOLUTE (local metadata only)',
  'node workflow.cjs status',
  'node workflow.cjs describe',
  'Verification nodes require a locally trusted absolute .test.cjs file outside the checkout and its SHA-256.',
  'Use only a dedicated public Git checkout. Choose one or both native engines.',
  'Claude requires --review-diff. It receives a small public source diff without tools.',
  'Work accepts read-only jobs from the selected vessel route. Native calls may incur charges.',
  'The lead is local. Authorize each plan from a desktop conversation. Stop with Ctrl+C.',
].join('\n')+'\n';

function parse(args){
  const [command,...rest]=args;
  let tests;
  if(rest.includes('--test-suite')||rest.includes('--test-sha256')){
    check(['lead','work'].includes(command));
    const take=option=>{
      const i=rest.indexOf(option);
      check(i>=0&&i===rest.lastIndexOf(option)&&i+1<rest.length);
      return rest.splice(i,2)[1];
    };
    const file=take('--test-suite');
    check(path.isAbsolute(file)&&file.endsWith('.test.cjs'));
    tests={file,sha256:hash(take('--test-sha256'))};
  }
  const reviewDiff=rest.includes('--review-diff');
  if(reviewDiff)rest.splice(rest.indexOf('--review-diff'),1);
  if(command==='workspace'){
    check(!reviewDiff&&rest.length===3&&rest[0]==='--public'&&rest[1]==='--workspace'&&
      path.isAbsolute(rest[2])&&path.resolve(rest[2])===rest[2],'denied');
    return {command,root:rest[2]};
  }
  if(command==='work'){
    const result=parseVessel([command,...rest]);
    check((result.route.source==='claude')===reviewDiff,'denied');
    return {...result,reviewDiff,tests};
  }
  if(command==='--help'||command==='status'||command==='describe'){
    check(!reviewDiff&&!rest.length);
    return {command};
  }
  check(command==='lead');
  const allowed=new Set(['--workspace','--project','--repo','--public','--allow','--allow-edits','--vessel']);
  const fields={};
  while(rest.length){
    const key=rest.shift();
    check(allowed.delete(key));
    if(['--public','--allow-edits','--vessel'].includes(key))fields[key]=true;
    else{
      const value=rest.shift();
      check(typeof value==='string'&&value&&!value.startsWith('--'));
      fields[key]=value;
    }
  }
  const root=fields['--workspace'],allow=fields['--allow']?.split(',');
  check(typeof root==='string'&&path.isAbsolute(root)&&fields['--public']===true&&
    allow?.length&&allow.every(x=>['codex','claude'].includes(x))&&
    allow.length===new Set(allow).size&&(!fields['--allow-edits']||allow.includes('codex')));
  check(allow.includes('claude')===reviewDiff,'denied');
  return {command,reviewDiff,tests,project:label(fields['--project']),repo:label(fields['--repo']),root,allow,
    allowEdits:!!fields['--allow-edits'],publicOnly:true,vessel:!!fields['--vessel']};
}
function write(row){process.stdout.write(JSON.stringify(row)+'\n');}
async function leadService(options){
  const {catalog,driver}=require('../../adapters/index.cjs');
  let connection;
  const post=options.vessel?input=>(connection??=runLink())(input):undefined;
  let port;
  const lead=new Lead({...options,post,catalog,driver,active:()=>port?.active===true});
  port=new LocalPort('workflow',(_,input,current)=>lead.handle(input,current),bridgeIssue);
  let stop;
  const stopped=new Promise(resolve=>{stop=resolve;});
  process.once('SIGINT',stop);process.once('SIGTERM',stop);
  try{
    await port.listen();
    lead.start();
    write({event:'lead',state:'ready'});
    await stopped;
  }finally{
    process.off('SIGINT',stop);process.off('SIGTERM',stop);
    await Promise.all([port.close(),lead.close()]);
    write({event:'lead',state:'stopped'});
  }
}
async function main(args=process.argv.slice(2)){
  try{
    const options=parse(args);
    if(options.command==='--help'){process.stdout.write(usage);return;}
    if(options.command==='describe')return write({...require('./manifest.json'),
      version:require('../../adapters/builtins.json').version});
    publicUser();
    if(options.command==='workspace')return write(new Project(options.root).localOverview());
    if(options.command==='work')return await serve(options,receiver);
    if(options.command==='lead')return await leadService(options);
    const {run,history}=await workflowCall({op:'status'},()=>true);
    write({latest:history[0]??null,tasks:run?.tasks.map(t=>({id:t.id,role:t.role,status:t.status,
      dispatch:t.attempts.at(-1)?.id??null}))??[]});
  }catch(e){write({error:bridgeIssue(e)});process.exitCode=1;}
}
module.exports={parse,main,leadService};

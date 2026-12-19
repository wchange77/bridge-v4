'use strict';
const path=require('node:path');
const {check}=require('../../packages/protocol/index.cjs');
const {parse:base,leadService}=require('../workflow/cli.cjs');
const {publicUser}=require('../workflow/project.cjs');
const {bridgeIssue}=require('../workflow/contract.cjs');
const {program}=require('./command.cjs');
const {connect,identifier}=require('./adapter.cjs');

const help=[
  'node orca.cjs describe',
  'node orca.cjs inspect --orca-bin ABSOLUTE [--orca-entry ABSOLUTE]',
  'node orca.cjs lead --orca-bin ABSOLUTE [--orca-entry ABSOLUTE] --orca-run RUN --orca-from HANDLE --orca-to HANDLE --public --workspace ABSOLUTE --project PROJECT --repo REPO --allow codex',
  'Use a dedicated public Orca run and a separate reviewer already polling for assignments.',
  'No automatic terminal input or native approval. Reviewers only see the commit and review instructions.',
].join('\n')+'\n';

function parse(args){
  if(args.length===1&&args[0]==='--help')return {help:true};
  if(args.length===1&&args[0]==='describe')return {describe:true};
  const [command,...tail]=args;
  check(['inspect','lead'].includes(command));
  const flags=new Set(['--orca-bin','--orca-entry',...(command==='lead'?['--orca-run','--orca-from','--orca-to']:[])]);
  const fields={},other=[];
  while(tail.length){
    const key=tail.shift();
    if(!key.startsWith('--orca-')){other.push(key);continue;}
    check(flags.delete(key));
    const value=tail.shift();
    check(value&&!value.startsWith('--'));
    fields[key.slice(7)]=value;
  }
  const {bin:binary,entry,run,from,to}=fields;
  check(binary&&path.isAbsolute(binary)&&(!entry||path.isAbsolute(entry)));
  if(command==='inspect'){check(!other.length);return {inspect:true,binary,entry};}
  const lead=base(['lead',...other]);
  check(identifier(from)!==identifier(to));
  return {lead,connector:{binary,entry,root:lead.root,run:identifier(run),from,to}};
}
async function main(args=process.argv.slice(2)){
  try{
    const parsed=parse(args);
    if(parsed.help){process.stdout.write(help);return;}
    if(parsed.describe){
      process.stdout.write(JSON.stringify({...require('./manifest.json'),
        version:require('../../adapters/builtins.json').version})+'\n');
      return;
    }
    publicUser();
    if(parsed.inspect){
      const value=await program(parsed,process.cwd()).send('agent-context');
      process.stdout.write(JSON.stringify({...value,dispatch:true,mode:'manual-review'})+'\n');
      return;
    }
    const external=connect(parsed.connector);
    await leadService({...parsed.lead,external});
  }catch(error){
    process.stdout.write(JSON.stringify({error:bridgeIssue(error)})+'\n');
    process.exitCode=1;
  }
}
module.exports={main,parse};

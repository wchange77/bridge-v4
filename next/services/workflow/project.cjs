'use strict';
// The public workspace is selected locally, never supplied by a remote task.
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const {execFileSync}=require('node:child_process');
const {createHash}=require('node:crypto');
const {check,Fault}=require('../../packages/protocol/index.cjs');
const {publicWorkspace}=require('../vessel/worker.cjs');
const {Journal}=require('../../packages/session-core/index.cjs');

function publicUser({platform=process.platform,env=process.env,home=os.homedir()}={}){
  const blocked=['.crush-private'];
  if(platform==='darwin'){
    check(!Object.hasOwn(env,'DSH_HOME')&&!Object.hasOwn(env,'DEEPSEEK_HOME'),'private');
    blocked.push('.dsh','.deepseek','.deepseek-harness');
  }
  for(const file of blocked){
    try{fs.lstatSync(path.join(home,file));throw new Fault('private');}
    catch(error){if(error.code!=='ENOENT')throw new Fault('private');}
  }
}
function commit(value){
  check(typeof value==='string'&&/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(value)&&!/^[0]+$/.test(value),'mismatch');
  return value;
}
function git(root,args,timeout=4500,raw=false,createPrivate=false,maxBuffer=256*1024){
  const env={LANG:'C',PATH:process.env.PATH,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:'/dev/null',
    GIT_TERMINAL_PROMPT:'0',GIT_NO_LAZY_FETCH:'1',GIT_ALLOW_PROTOCOL:'',GIT_NO_REPLACE_OBJECTS:'1'};
  for(const name of ['HOME','USERPROFILE','WINDIR','SystemRoot','TEMP','TMP','TMPDIR'])
    if(process.env[name])env[name]=process.env[name];
  try{
    const flags=['--no-optional-locks','-c','core.fsmonitor=false','-c','core.hooksPath=/dev/null',
      '-c','submodule.recurse=false','-c','gc.auto=0','-c','maintenance.auto=false',...args];
    const restrict=createPrivate&&process.platform!=='win32';
    const child="process.umask(0o077);require('node:child_process').execFileSync('git',process.argv.slice(1),{stdio:'inherit',timeout:28000});";
    const result=execFileSync(restrict?process.execPath:'git',restrict?['-e',child,'--',...flags]:flags,
      {env,cwd:root,encoding:'utf8',stdio:['ignore','pipe','ignore'],windowsHide:true,shell:false,
        timeout,maxBuffer});
    return raw?result:result.trimEnd();
  }catch{throw new Fault('mismatch');}
}
function same(a,b){
  return path.relative(fs.realpathSync(a),fs.realpathSync(b))==='';
}
function owned(p,dir){
  const s=fs.lstatSync(p);
  check(!s.isSymbolicLink()&&(dir?s.isDirectory():s.isFile()&&s.nlink===1)&&
    (!process.getuid||s.uid===process.getuid()&&!(s.mode&0o022)),'denied');
}
function slot(id,make=false){
  check(typeof id==='string'&&/^[a-f0-9]{32}$/.test(id));
  let dir=fs.realpathSync(os.homedir());
  for(const name of ['Crush Public','Worktrees']){
    dir=path.join(dir,name);
    if(make){
      try{fs.mkdirSync(dir,{mode:0o700});}catch(e){if(e.code!=='EEXIST')throw e;}
    }
    owned(dir,true);
  }
  return path.join(dir,'work-'+id);
}
function busy(project){
  const journal=new Journal();
  try{return journal.projectBusy(project);}finally{journal.close();}
}
// Only metadata is cached. Each authorization still compares live checkout
// identity, HEAD and status. Do not invoke repository-selected filters or
// accept a clean status that depends on hidden index entries.
function fingerprint(file){
  owned(file,false);
  const stat=fs.statSync(file,{bigint:true});
  const version=[stat.dev,stat.ino,stat.size,stat.mtimeNs].join('/');
  return {version,stamp:version+'/'+stat.ctimeNs};
}
function checked(cache,file,inspect){
  let before=fingerprint(file),previous;
  if(cache.get(file)===before.stamp)return;
  cache.delete(file);
  // On some macOS volumes ctime changes even on a read. If that alone
  // changes, require two identical independent Git inspections of the
  // same version. Never cache such a result or retry a side effect.
  for(let attempt=0;attempt<3;attempt++){
    const manifest=inspect();
    const after=fingerprint(file);
    check(before.version===after.version,'stale');
    if(before.stamp===after.stamp){
      if(cache.size>=16)cache.clear();
      cache.set(file,after.stamp);
      return;
    }
    const signature=createHash('sha256').update(manifest).digest('hex');
    if(previous===signature)return;
    previous=signature;
    before=after;
  }
  throw new Fault('stale');
}
function settings(root,meta,cache){
  const file=path.join(meta,'config');
  checked(cache,file,()=>{
    const names=git(root,['config','--file',file,'--no-includes','--name-only','-z','--list'],4500,true).split('\0');
    for(const key of names)check(!/^(?:include(?:if)?\.|filter\.|core\.(?:worktree|sparsecheckout)$|extensions\.worktreeconfig$)/i.test(key),'denied');
    return names.join('\0');
  });
}
function checkout(root,meta,cache){
  const fields=git(root,['rev-parse','--path-format=absolute','--show-toplevel','--git-common-dir','--git-dir',
    '--verify','HEAD^{commit}']).split(/\r?\n/);
  check(fields.length===4&&same(fields[0],root)&&same(fields[1],meta),'mismatch');
  const dir=fs.realpathSync(fields[2]);
  owned(dir,true);
  if(!same(root,path.dirname(meta))){
    check(same(path.dirname(dir),path.join(meta,'worktrees'))&&
      same(git(root,['rev-parse','--git-path','index']),path.join(dir,'index')),'mismatch');
  }else check(same(dir,meta),'mismatch');
  checked(cache,path.join(dir,'index'),()=>{
    const index=git(root,['ls-files','--stage','-v','-z'],12000,true,false,64*1024*1024);
    check(index.endsWith('\0'),'stale');
    for(const item of index.slice(0,-1).split('\0'))
      check(/^H 100(?:644|755) [0-9a-f]{40,64} 0\t/.test(item),'denied');
    return index;
  });
  return commit(fields[3]);
}
function state(root,head){
  const dirty=git(root,['status','--porcelain=v1','--untracked-files=normal','--ignore-submodules=none'])!=='';
  check(head===git(root,['rev-parse','--verify','HEAD']),'stale');
  return {head,dirty};
}
class Project{
  #checked=new Map();
  constructor(root,owners=[]){
    publicUser();
    this.owners=owners;
    this.base=publicWorkspace(root);
    this.check();
  }
  check(){
    publicUser();
    const {root,project}=this.base;
    check(publicWorkspace(root).project===project,'mismatch');
    for(const owner of this.owners)publicWorkspace(root,owner);
    const meta=path.join(root,'.git');
    owned(root,true);
    owned(meta,true);
    settings(root,meta,this.#checked);
    return checkout(root,meta,this.#checked);
  }
  localOverview(){
    // The root is selected on this machine. No filenames or file contents in this projection.
    const head=this.check(),root=this.base.root;
    const sample=()=>git(root,['status','--porcelain=v2','--branch','--no-renames','-z',
      '--untracked-files=normal','--ignore-submodules=none'],12000,true);
    const output=sample(),rows=output.split('\0');
    check(rows.pop()===''&&rows.shift()==='# branch.oid '+head,'stale');
    const ref=rows.shift();
    check(ref?.startsWith('# branch.head '),'mismatch');
    const branch=ref.slice('# branch.head '.length);
    check(branch.length>0&&branch.length<=1024&&!/[\p{Cc}\p{Cf}\ufffd]/u.test(branch),'mismatch');
    let ahead=null,behind=null,changed=0,untracked=0;
    for(const row of rows){
      if(row.startsWith('# branch.ab ')){
        const counts=/^# branch\.ab \+(\d+) -(\d+)$/.exec(row);
        check(counts&&ahead===null,'mismatch');
        ahead=Number(counts[1]);behind=Number(counts[2]);
        check(Number.isSafeInteger(ahead)&&Number.isSafeInteger(behind),'mismatch');
      }else if(row.startsWith('1 '))changed++;
      else if(row.startsWith('? '))untracked++;
      else check(row.startsWith('# branch.upstream '),'mismatch');
    }
    // Show availability of the two conventional, tracked files. No content or paths leave this process.
    const tracked=new Set(git(root,['ls-files','-z','--','docs/HANDOFF.md','docs/log.tsv'],4500,true).split('\0'));
    const present=name=>{
      if(!tracked.has('docs/'+name))return false;
      const dir=path.join(root,'docs');
      try{
        if(!fs.lstatSync(dir).isDirectory())return false;
        const stat=fs.lstatSync(path.join(dir,name));
        return stat.isFile()&&stat.nlink===1;
      }catch(error){if(error.code==='ENOENT')return false;throw new Fault('denied');}
    };
    const handoff=present('HANDOFF.md'),decisions=present('log.tsv');
    check(this.check()===head&&sample()===output,'stale');
    return {head,branch:branch==='(detached)'?null:branch,ahead,behind,
      dirty:changed+untracked>0,changed,untracked,handoff,decisions};
  }
  inspect(){
    return state(this.base.root,this.check());
  }
  require(head){
    const result=this.inspect();
    check(!result.dirty&&result.head===commit(head),'stale');
    return result;
  }
  create(id,head){
    this.require(head);
    check(!busy(this.base),'occupied');
    const dest=slot(id,true);
    const relative=path.relative(this.base.root,dest);
    check(relative==='..'||relative.startsWith('..'+path.sep)||path.isAbsolute(relative),'denied');
    // Reserve an empty, local directory without replacing another checkout.
    fs.mkdirSync(dest,{mode:0o700});
    // Keep the creating user's permissive shell umask out of Git's new
    // files. Only the short-lived child changes its creation mask. Never
    // chmod any existing user file, and still verify what Git created.
    const args=['worktree','add','--detach','--',dest,commit(head)];
    git(this.base.root,args,30000,false,true);
    const result=this.resolve(id);
    check(!result.dirty&&result.head===head&&!busy(result.project),'stale');
    return result;
  }
  resolve(id,expected){
    this.check();
    const dest=slot(id);
    owned(dest,true);
    owned(path.join(dest,'.git'),false);
    const project=publicWorkspace(dest);
    for(const owner of this.owners)publicWorkspace(dest,owner);
    check(!expected||expected===project.project,'mismatch');
    const head=checkout(dest,path.join(this.base.root,'.git'),this.#checked);
    return {project,...state(dest,head)};
  }
  current(run){
    this.require(run.base);
    if(!run.tree)return {project:this.base,head:run.base,dirty:false};
    return this.resolve(run.tree.id,run.tree.project);
  }
  verify(run){
    const s=this.current(run);
    check(s.head===run.head&&!s.dirty,'stale');
    return s.project;
  }
  reviewed(run){
    const item=this.current(run);
    check(run.tree&&!item.dirty&&item.head!==run.base&&!busy(item.project),'stale');
    check(git(item.project.root,['rev-list','--parents','-n','1',item.head])===
      item.head+' '+commit(run.base),'mismatch');
    return item.head;
  }
  // A tool-free reviewer cannot inspect the checkout. With explicit local
  // permission, provide only the entire small, public source change. Examine
  // names and modes before opening any blob; never truncate a review.
  diff(workspace,head){
    commit(head);
    const root=workspace.root;
    const rev=git(root,['rev-list','--parents','-n','1',head]).split(' ');
    check(rev.length===2&&rev[0]===head,'unsupported');
    const args=['--no-ext-diff','--no-textconv','--no-renames','--ignore-submodules=none',commit(rev[1]),head,'--'];
    const names=git(root,['diff','--raw','-z',...args],4500,true).split('\0');
    check(names.pop()===''&&names.length>=2&&names.length<=48&&names.length%2===0,'unsupported');
    for(let i=0;i<names.length;i+=2){
      check(/^:(?:100(?:644|755)|000000) (?:100(?:644|755)|000000) [0-9a-f]+ [0-9a-f]+ [AMD]$/.test(names[i]),'denied');
      const name=names[i+1];
      check(name.length<=220&&!/(?:^|\/)\.|[\\\u0000-\u001f\u007f]|\ufffd|private|secret|passw|creden|oauth|token|api[-_]?key|session|auth[-_.]|\.env|\.pem|\.key|id_rsa|id_ed25519/iu.test(name)&&
        /\.(?:[cm]?[jt]sx?|py|rs|sh|go|rb|c|cpp|h|hpp|java|swift|kt|cs|css|scss|html|vue|svelte|md|toml)$/i.test(name),'private');
    }
    const contents=git(root,['diff','--no-color','--unified=2',...args],4500,true);
    check(contents&&!/Binary files |GIT binary patch|\ufffd/.test(contents)&&Buffer.byteLength(contents)<=49152,'unsupported');
    return contents;
  }
  // No automatic pruning or removal. The desktop and local journal may have
  // independent sessions; a clean Git status alone is never a cleanup permit.
  protection(run){
    if(!run.tree)return null;
    try{
      const item=this.resolve(run.tree.id,run.tree.project);
      return {name:path.basename(item.project.root),head:item.head,dirty:item.dirty,
        occupied:busy(item.project),terminal:'unverified',retained:true};
    }catch{return {unavailable:true,retained:true};}
  }
}
module.exports={Project,publicUser,commit,busy};

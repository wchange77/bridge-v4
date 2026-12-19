'use strict';
const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const {check,Fault,digest,profileTag,sessionKey,nativeId}=require('../protocol/index.cjs');

function localPath(value){
  check(typeof value==='string'&&value.length>0&&value.length<=4096&&value===value.trim()&&
    !/[\0-\x1f\x7f]/.test(value)&&path.isAbsolute(value)&&!/^[/\\]{2}/.test(value)&&
    !value.split(process.platform==='win32'?/[\\/]/:/\//).includes('..')&&
    (process.platform!=='win32'||(/^[a-z]:[/\\]/i.test(value)&&!value.slice(2).includes(':'))),'mismatch');
  return path.resolve(value);
}

function directory(value,own=false){
  try{
    const raw=localPath(value);
    // On a case-insensitive macOS volume the JS path walker preserves an
    // alias supplied by the caller. Resolve the spelling held by the volume.
    const full=localPath(process.platform==='darwin'?fs.realpathSync.native(raw):fs.realpathSync(raw));
    const stat=fs.statSync(full,{bigint:true});
    check(stat.isDirectory()&&full!==path.parse(full).root,'mismatch');
    if(own&&process.getuid)check(stat.uid===BigInt(process.getuid()),'denied');
    return {full,stat};
  }catch(error){
    throw error instanceof Fault?error:new Fault('mismatch');
  }
}

// A live binding also pins the physical directory. Keep this process-local
// so existing session keys, exports and restored ledgers retain their shape.
const directoryIds=new WeakMap();
function identity(adapter,env=process.env){
  const {source,profile,folder}=adapter;
  check(!!profile&&typeof folder==='string','unsupported');
  const base=source==='zcode'&&env.ZCODE_DATA_BASE_DIR!==undefined
    ?directory(env.ZCODE_DATA_BASE_DIR,true).full:os.homedir();
  const raw=env[profile]??path.join(base,folder);
  let full,stat;
  try{({full,stat}=directory(raw,true));}
  catch(error){
    // A first run may not have created the default profile yet. An explicit
    // profile must already exist. Never try another user's default.
    if(env[profile]!==undefined||fs.existsSync(raw))throw error;
    const home=directory(base,true).full;
    full=path.join(home,folder);
    for(let at=full;at!==home;at=path.dirname(at)){
      check(at.startsWith(home+path.sep),'mismatch');
      try{
        const stat=fs.lstatSync(at);
        check(stat.isDirectory()&&!stat.isSymbolicLink(),'mismatch');
      }catch(err){if(err.code!=='ENOENT')throw new Fault('mismatch');}
    }
  }
  if(source==='zcode'){
    // Both settings must select a single account tree. Do not redirect an
    // ambiguous CLI profile to the desktop's login or its default storage.
    check(path.basename(full)==='.zcode','mismatch');
    check(!fs.existsSync(raw)||!fs.lstatSync(raw).isSymbolicLink(),'mismatch');
    if(env.ZCODE_DATA_BASE_DIR!==undefined)check(path.dirname(full)===base,'mismatch');
  }
  const device=os.hostname();
  const tag=profileTag(source,full);
  const owner=Object.freeze({device,source,tag,profile,explicit:env[profile]!==undefined,root:full,
    key:native=>sessionKey(device,source,tag,nativeId(native))});
  directoryIds.set(owner,stat?digest(['crush-profile-v1',tag,String(stat.dev),String(stat.ino),String(stat.birthtimeNs)]):null);
  return owner;
}

function profileDirectoryId(owner){
  const value=directoryIds.get(owner);
  check(typeof value==='string','mismatch');
  return value;
}

function workspace(value){
  const {full,stat}=directory(value);
  const normalized=process.platform==='win32'?full.toLowerCase():full;
  const project=digest([normalized,String(stat.dev),String(stat.ino)]);
  return Object.freeze({root:full,project});
}

function verifyProfile(adapter,owner){
  const now=identity(adapter);
  check(directoryIds.has(owner)&&now.tag===owner.tag&&now.device===owner.device&&
    now.profile===owner.profile&&now.explicit===owner.explicit,'mismatch');
  const pinned=directoryIds.get(owner),current=directoryIds.get(now);
  // A provider may create its default directory on first use. Once observed,
  // neither disappearance nor replacement is a new first use.
  if(pinned===null&&current!==null)directoryIds.set(owner,current);
  else check(pinned===current,'mismatch');
}

function verifyBinding(adapter,owner,project){
  check(workspace(project.root).project===project.project,'mismatch');
  verifyProfile(adapter,owner);
}

function scope(owner,project,isPrivate){
  return digest([owner.device,owner.source,owner.tag,project.project,!!isPrivate]);
}

module.exports={localPath,directory,identity,profileDirectoryId,workspace,verifyProfile,verifyBinding,scope};

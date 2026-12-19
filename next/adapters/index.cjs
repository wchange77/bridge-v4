'use strict';
const fs=require('node:fs');
const path=require('node:path');
const {createHash}=require('node:crypto');
const {spawn}=require('node:child_process');
const {check}=require('../packages/protocol/index.cjs');
const {oneShot}=require('../packages/agent-core/peer.cjs');
const {identity}=require('../packages/session-core/identity.cjs');
const {environment}=require('./resolve.cjs');
const {catalog,approved}=require('./builtins.json');

// The assembler extracts files from the same approved .crush archives that
// ship in the desktop. A missing component must not break unrelated providers.
function verify(source){
  check(Object.hasOwn(approved,source),'unsupported');
  const dir=path.join(__dirname,source,'node');
  for(const [relative,sha] of Object.entries(approved[source])){
    const f=path.resolve(dir,relative);
    try{
      const info=fs.lstatSync(f);
      check(f.startsWith(dir+path.sep)&&info.isFile()&&info.size<=1024*1024&&
        fs.realpathSync(f)===f&&createHash('sha256').update(fs.readFileSync(f)).digest('hex')===sha,'integrity');
    }catch{check(false,'integrity');}
  }
  return dir;
}

function driver(meta,project){
  const cli=meta.source==='claude';
  function launch(checkOnly,version){
    const dir=verify(meta.source);
    const script=meta.source==='zcode'?'zcode.cjs':cli?'claude.cjs':checkOnly?'worker.cjs':'native.cjs';
    check(Object.hasOwn(approved[meta.source],script),'integrity');
    const env=environment(process.execPath,meta.id);
    if(meta.source==='zcode'){
      const owner=identity(meta);
      if(!checkOnly&&version)env.CRUSH_ZCODE_VERSION=version;
      env.ZCODE_HOME=owner.root;
      env.ZCODE_DATA_BASE_DIR=path.dirname(owner.root);
    }
    return spawn(process.execPath,[path.join(dir,script)],{env,cwd:project.root,windowsHide:true,shell:false,stdio:['pipe','pipe','ignore']});
  }
  return {
    inspect:async()=>{
      check(meta.transport!=='optional-plugin','unsupported');
      return oneShot(launch(true),'engine/inspect',{});
    },
    open:version=>launch(false,version),
  };
}
module.exports={catalog,driver};

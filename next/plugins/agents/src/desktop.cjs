'use strict';
const path=require('node:path');
const {desktop}=require('./packages/agent-core/desktop.cjs');
const {environment}=require('./resolve.cjs');
const meta=require('./adapter.json');
if(process.argv.length!==2)process.exitCode=2;
else{
  try{desktop(meta,path.join(__dirname,'native.cjs'),environment(process.execPath,meta.id));}
  catch{process.stderr.write('本机运行环境不可用，请复核原生配置。\n');process.exitCode=1;}
}

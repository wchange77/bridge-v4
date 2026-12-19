'use strict';
const {spawn} = require('node:child_process');
const {detect,engine} = require('./engine.cjs');
const {environment} = require('./resolve.cjs');
function fail(message) {
  process.stderr.write(message+'\n',()=>process.exit(1));
}
async function run() {
  if (process.argv.length !== 2) return fail('此入口只接入本机配置，不支持其他账号、远程或共享工作区。');
  const {report,command} = await detect({forLaunch:true});
  if (!command) return fail(report.message);
  const child=spawn(command.program,[...command.args,...engine.argv], {
    env:environment(command.program,engine.id),windowsHide:true,shell:false,stdio:['pipe','pipe','ignore']
  });
  let stopping=false;
  function stop() {
    if (stopping || child.exitCode !== null || child.signalCode !== null) return;
    stopping=true;
    child.kill('SIGTERM');
    setTimeout(()=>{ if(child.exitCode === null && child.signalCode === null) child.kill('SIGKILL'); },2000).unref();
  }
  process.once('SIGINT',stop);
  process.once('SIGTERM',stop);
  process.stdin.once('end',()=>setTimeout(stop,1500).unref());
  process.stdin.once('error',stop);
  process.stdout.once('error',stop);
  child.stdin.on('error',e=>{ if (e.code!=='EPIPE') stop(); });
  child.stdout.once('error',stop);
  child.once('error',()=>fail('本机原生引擎未能启动。'));
  child.once('close',code=>{
    process.stdin.unpipe(child.stdin);
    process.stdin.pause();
    process.stdout.write('',()=>process.exit(code ?? 1));
  });
  process.stdin.pipe(child.stdin);
  child.stdout.pipe(process.stdout,{end:false});
}
run().catch(()=>fail('本机适配器初始化失败。'));

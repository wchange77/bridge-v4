import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { deflateSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { begin, verify } from './verify-fleet.mjs';
import { fleetDraft } from '../src/home-fleet.ts';

const tool = fileURLToPath(new URL('./verify-fleet.mjs', import.meta.url));
const digest = input => createHash('sha256').update(input).digest('hex');
const save = (file, data) => writeFileSync(file, JSON.stringify(data));
const commit = 'a'.repeat(40);
const task = 'wk-20261213-0800-abcd';
const platforms = {
  win32: ['x86_64-pc-windows-msvc', 'Bridge_0.4.3_x64-setup.exe', 'Bridge_0.4.3_x64_en-US.msi'],
  linux: ['x86_64-unknown-linux-gnu', 'Bridge_0.4.3_amd64.deb'],
  darwin: ['aarch64-apple-darwin', 'Bridge_0.4.3_aarch64.dmg'],
};
const machines = ['win-desktop','win-laptop','ubuntu','mac'];
const systems = ['win32','win32','linux','darwin'];

function fixture() {
  const root = mkdtempSync(join(tmpdir(),'fleet-proof-'));
  const state = join(root, 'state');
  const file = join(root, 'plan.json');
  const input = join(root, 'results.json');
  function builds(head) {
    for (const [platform,[host,...files]] of Object.entries(platforms)) {
      const out = join(root, platform);
      mkdirSync(out, { recursive: true });
      const artifacts = files.map(name => {
        const body = Buffer.from('package ' + name);
        writeFileSync(join(out,name), body);
        return { name, bytes: body.length, sha256: digest(body) };
      });
      const sums = artifacts.map(x => x.sha256 + '  ' + x.name).join('\n') + '\n';
      writeFileSync(join(out,'SHA256SUMS'), sums);
      save(join(out, 'release-evidence.json'), { schema:1, passed:true, operation:'build', host, platform, version:'0.4.3',
        artifacts, build_commit:head, manifest_sha256:digest(sums), directory:'do-not-expose' });
    }
  }
  builds(commit);
  const plan = { schema:1, project:'alpha', work_id:task, head_sha:commit, build_commit:commit, version:'0.4.3',
    devices:machines.map((device,i) => ({ device, device_id:'device-' + i, release_dir:systems[i],
      installer:platforms[systems[i]][1], binary_sha256:digest('binary ' + systems[i]) })) };
  save(file,plan);
  const observations = batch => plan.devices.map(({ device, device_id, installer, binary_sha256 },i) => {
    const instance_id = digest(device).slice(0,32);
    const at = batch.started_at;
    return { device, device_id, platform:systems[i], project:plan.project, work_id:plan.work_id,
      head_sha:plan.head_sha, build_commit:plan.build_commit, batch_id:batch.batch_id,
      online:true, observed_at:at, installer_sha256:digest('package ' + installer),
      installed:{ version:plan.version, sha256:binary_sha256 },
      process:{ instance_id, version:plan.version, sha256:binary_sha256, started_at:at-86400, pid:4101+i, running:true },
      retest:{ batch_id:batch.batch_id, instance_id, at, passed:true, project_count:i+1, projects_sha256:digest(device) } };
  });
  return { root,state,file,input,plan,observations,builds };
}

test('四机按同批复测，对原先已运行的进程也可核对，命令行只消费一次', () => {
  const f = fixture();
  const run = (...args) => spawnSync(process.execPath, [tool,...args], { encoding:'utf8', timeout:15000, windowsHide:true });
  const issued = run('begin', f.file, f.state);
  assert.equal(issued.status,0,issued.stdout);
  const batch = JSON.parse(issued.stdout);
  assert.match(batch.batch_id,/^[a-f0-9]{32}$/);
  save(f.input,f.observations(batch));
  const call = () => run('verify', f.state, batch.batch_id, f.input);
  const first = call();
  assert.equal(first.status,0,first.stdout);
  const result = JSON.parse(first.stdout);
  assert.equal(result.passed, true);
  assert.equal(result.verified, 4);
  assert.match(result.summary, /四机运行一致/);
  assert.equal(result.devices[0].actual.retest.project_count,1);
  assert.equal(result.devices[0].actual.retest.projects_sha256,digest(result.devices[0].device));
  assert.doesNotMatch(first.stdout + issued.stdout,/do-not-expose|device-0|fleet-proof-/);
  assert.notEqual(call().status,0);
  const next=JSON.parse(run('begin',f.file,f.state).stdout);
  save(f.input,f.observations(next).slice(0,3));
  const partial=run('verify',f.state,next.batch_id,f.input);
  assert.equal(partial.status,1);
  assert.equal(JSON.parse(partial.stdout).verified,3);
});

test('原卡摘要只接受本任务同一批的四个实测实例，不传本机字段', async () => {
  const f=fixture(), batch=await begin(f.file,f.state);
  save(f.input,f.observations(batch));
  const result=verify(f.state,batch.batch_id,f.input);
  const origin={ scope:'self', project:batch.project, work_id:batch.work_id };
  const name=batch.batch_id+'.result.json';
  const content=readFileSync(join(f.state,name),'utf8');
  const summary=fleetDraft(origin,name,content);
  assert.equal(summary.head,batch.head_sha);
  assert.equal(summary.batch,batch.batch_id);
  assert.match(summary.text,/四台桌面/);
  assert.doesNotMatch(summary.text,/device-|fleet-proof-|win-laptop|win-desktop/);
  for (const different of [{project:'wrong'}, {work_id:'wk-20261213-0800-cafe'}])
    assert.equal(fleetDraft({...origin,...different},name,content),null);
  assert.equal(fleetDraft(origin,'wrong.json',content),null);
  for (const change of [
    r=>r.work_id=null, r=>r.passed=false, r=>r.task_receipt=true, r=>r.devices.pop(),
    r=>r.devices[0].status='offline', r=>r.devices[1].actual.process.version='0.1.0',
    r=>r.devices[2].actual.retest.batch_id='f'.repeat(32), r=>r.devices[3].actual.retest.at--,
    r=>r.devices[3].actual.retest.project_count=0,
    r=>r.devices[3].actual.installer_sha256=digest('stale'), r=>r.version='v1 local path'
  ]) {
    const invalid=structuredClone(result);
    change(invalid);
    assert.equal(fleetDraft(origin,name,JSON.stringify(invalid)),null);
  }
});

test('未绑定任务的专用分支明确不产生回执，不接受不同构建提交', async () => {
  const f = fixture();
  f.plan.work_id = null;
  save(f.file,f.plan);
  const batch = await begin(f.file,f.state);
  save(f.input,f.observations(batch));
  const result = verify(f.state,batch.batch_id,f.input);
  assert.equal(result.passed,true);
  assert.equal(result.work_id,null);
  assert.equal(result.binding,'未绑定任务');
  assert.equal(result.task_receipt,false);
  const retry=await begin(f.file,f.state);
  const rows=f.observations(retry);
  rows[0].work_id=task;
  save(f.input,rows);
  assert.equal(verify(f.state,retry.batch_id,f.input).passed,false);
  f.plan.head_sha = 'b'.repeat(40);
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/未绑定/);
});

test('三台更新、设备离线、刚换包未重启、摘要不符和过时实测都不能声称一致', async () => {
  const f = fixture();
  for (const [state,change] of [
    ['missing', rows => rows.pop()],
    ['offline', rows => rows[3].online = false],
    ['process_mismatch', rows => rows[3].process.version='0.4.2'],
    ['process_mismatch', rows => { delete rows[3].process.running; }],
    ['process_mismatch', rows => rows[3].process.pid=0],
    ['process_mismatch', rows => rows[3].process.sha256=digest('old binary')],
    ['disk_mismatch', rows => rows[3].installed.sha256=digest('modified')],
    ['package_mismatch', rows => rows[3].installer_sha256=digest('wrong installer')],
    ['identity_mismatch', rows => rows[3].device_id='wrong'],
    ['wrong_batch', rows => rows[3].batch_id=digest('another').slice(0,32)],
    ['wrong_target', rows => rows[3].work_id='wk-20261212-0800-abcd'],
    ['wrong_target', rows => rows[3].head_sha='e'.repeat(40)],
    ['wrong_target', rows => rows[3].build_commit='d'.repeat(40)],
    ['wrong_target', rows => rows[3].project='beta'],
    ['wrong_target', rows => rows[3].platform='linux'],
    ['stale', rows => rows[3].observed_at--],
    ['stale', rows => rows[3].retest.at--],
    ['stale', rows => rows[3].retest.batch_id=rows[3].process.instance_id],
    ['stale', rows => rows[3].retest.instance_id=rows[0].process.instance_id],
    ['stale', rows => rows[3].process.started_at+=100000],
    ['retest_failed', rows => rows[3].retest.passed=false],
    ['retest_failed', rows => rows[3].retest.project_count=0],
    ['retest_failed', rows => { delete rows[3].retest.projects_sha256; }],
  ]) {
    const batch = await begin(f.file, f.state);
    const rows = f.observations(batch);
    change(rows);
    save(f.input, rows);
    const report = verify(f.state,batch.batch_id,f.input);
    assert.equal(report.passed,false,state);
    assert.equal(report.verified,3,state);
    assert.doesNotMatch(report.summary,/四机运行一致/);
    assert.equal(report.devices.find(row=>row.device==='mac').status,state);
    assert.throws(() => verify(f.state,batch.batch_id,f.input),/已使用/);
  }
});

test('同名或同设备标识重复，额外机器和跨批复用都不能补足四台', async () => {
  const f = fixture();
  const prior = await begin(f.file,f.state);
  for (const change of [
    rows => rows[3] = rows[0], rows => rows[3].device_id=rows[0].device_id,
    rows => rows.push({...rows[0],device:'other'}),
    rows => { rows[3].process.instance_id=rows[3].retest.instance_id=rows[0].process.instance_id; },
    rows => rows[3]=f.observations(prior)[3],
  ]) {
    const batch=await begin(f.file,f.state);
    const rows=f.observations(batch);
    change(rows);
    save(f.input,rows);
    assert.equal(verify(f.state,batch.batch_id,f.input).passed,false);
  }
  f.plan.devices[3].device_id=f.plan.devices[0].device_id;
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/设备/);
});


test('包内容、发布清单、构建提交与可信程序摘要不可混用', async () => {
  const f = fixture();
  const target = join(f.root,'linux','release-evidence.json');
  const report = JSON.parse(readFileSync(target,'utf8'));
  for (const change of [
    { operation:'verify' }, { build_commit:undefined }, { build_commit:'e'.repeat(40) }, { host:platforms.win32[0] },
    { version:'0.4.1' }, { manifest_sha256:digest('other') }, { artifacts:[] }, { passed:false },
  ]) {
    save(target,{ ...report,...change });
    await assert.rejects(begin(f.file,f.state),/linux/);
  }
  save(target,report);
  writeFileSync(join(f.root,'linux',platforms.linux[1]),'replaced');
  await assert.rejects(begin(f.file,f.state),/linux/);
  f.builds(commit);
  const windows = f.plan.devices[1];
  windows.binary_sha256=digest('package ' + windows.installer);
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/混用/);
  windows.binary_sha256=digest('unrelated');
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/不一致/);
  windows.binary_sha256=f.plan.devices[0].binary_sha256;
  windows.installer=platforms.win32[2];
  save(f.file,f.plan);
  const batch = await begin(f.file,f.state);
  save(f.input,f.observations(batch));
  assert.equal(verify(f.state,batch.batch_id,f.input).passed,true);
});

test('观察允许分批次内先后采集，超时、未来及同批重启后使用旧复测均拒绝', async t => {
  const f = fixture();
  let seconds=1800000000;
  t.mock.method(Date,'now',()=>seconds*1000);
  const long = await begin(f.file,f.state);
  save(f.input,f.observations(long));
  seconds+=3600;
  assert.equal(verify(f.state,long.batch_id,f.input).passed,true);
  const old = await begin(f.file,f.state);
  save(f.input,f.observations(old));
  seconds=old.expires_at+1;
  const stale = verify(f.state,old.batch_id,f.input);
  assert.equal(stale.verified,0);
  assert.ok(stale.devices.every(row=>row.status==='expired'));
  for (const change of [
    row=>row.observed_at++,
    row=>row.retest.at++,
    row=>row.retest.instance_id=digest('before restart').slice(0,32),
    row=>row.process.running=false,
    row=>row.process.running=0,
    row=>row.process=null,
  ]) {
    const batch = await begin(f.file,f.state);
    const rows=f.observations(batch);
    change(rows[0]);
    save(f.input,rows);
    assert.equal(verify(f.state,batch.batch_id,f.input).verified,3);
  }
});

test('批次目录、编号、内容不可互换，核验失败时不打印原输入', async () => {
  const f=fixture();
  const batch=await begin(f.file,f.state);
  const file=batch.batch_id+'.json';
  const original=join(f.state,file);
  const other=join(f.root,'moved');
  mkdirSync(other);
  copyFileSync(original,join(other,file));
  const rows=f.observations(batch);
  rows[0].device_id='do-not-expose';
  rows[0].process.version='untrusted-output';
  rows[1].raw_log='untrusted-output';
  save(f.input,rows);
  assert.throws(()=>verify(other,batch.batch_id,f.input),/目录/);
  assert.throws(()=>verify(f.state,'../'+batch.batch_id,f.input),/编号/);
  const pending = verify(f.state,batch.batch_id,f.input);
  assert.equal(pending.passed,false);
  assert.doesNotMatch(JSON.stringify(pending),/do-not-expose|untrusted-output|device-1/);
  save(original,{...JSON.parse(readFileSync(original,'utf8')),version:'8.8.8'});
  assert.throws(()=>verify(f.state,batch.batch_id,f.input),/改动/);
});

test('并发核验同一批次，只有一份结果能被写入', async () => {
  const f=fixture();
  const batch=await begin(f.file,f.state);
  save(f.input,f.observations(batch));
  const run=()=>new Promise(resolve=>execFile(process.execPath,[tool,'verify',f.state,batch.batch_id,f.input],
    { encoding:'utf8',timeout:15000,windowsHide:true }, (err,out)=>resolve([err?.code ?? 0,JSON.parse(out)])));
  const reports=await Promise.all([run(),run()]);
  assert.deepEqual(reports.map(x=>x[0]).sort(),[0,1]);
  assert.match(reports.find(([code])=>code===1)[1].error,/已使用/);
  assert.deepEqual(reports.find(([code])=>code===0)[1],
    JSON.parse(readFileSync(join(f.state,batch.batch_id+'.result.json'),'utf8')));
});

test('仅当本地历史能证明构建提交包含原任务头，才允许不同的两个提交', async () => {
  const f=fixture();
  // 只在样例目录写入合成的 Git 对象，不读写工作仓库或创建真实分支。
  const repo=join(f.root,'fixture.git');
  mkdirSync(join(repo,'refs','heads'),{recursive:true});
  writeFileSync(join(repo,'HEAD'),'ref: refs/heads/example\n');
  function object(title,parent) {
    const person='Example <example@example.invalid> 1700000000 +0000\n';
    const body='tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n'+(parent?'parent '+parent+'\n':'')+
      'author '+person+'committer '+person+'\n'+title+'\n';
    const raw='commit '+body.length+'\0'+body;
    const id=createHash('sha1').update(raw).digest('hex');
    const dir=join(repo,'objects',id.slice(0,2));
    mkdirSync(dir,{recursive:true});
    writeFileSync(join(dir,id.slice(2)),deflateSync(raw));
    return id;
  }
  f.plan.head_sha=object('task head');
  f.plan.build_commit=object('integration',f.plan.head_sha);
  f.builds(f.plan.build_commit);
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/本机项目仓/);
  f.plan.repo='fixture.git';
  save(f.file,f.plan);
  const batch = await begin(f.file,f.state);
  save(f.input,f.observations(batch));
  assert.equal(verify(f.state,batch.batch_id,f.input).passed,true);
  mkdirSync(join(repo,'nested'));
  f.plan.repo='fixture.git/nested';
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/提交历史/);
  f.plan.repo='fixture.git';
  f.plan.head_sha=object('unrelated');
  save(f.file,f.plan);
  await assert.rejects(begin(f.file,f.state),/提交历史/);
});

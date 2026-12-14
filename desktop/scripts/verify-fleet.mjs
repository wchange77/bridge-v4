#!/usr/bin/env node
// 只读发行目录和采集记录，在指定状态目录内独占创建批次及结果。不联网、不安装、不重启。
import { spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { targets } from './license-sbom.mjs';
import { verifyArtifacts } from './release-artifacts.mjs';

const platforms = { 'win-desktop':'win32', 'win-laptop':'win32', ubuntu:'linux', mac:'darwin' };
const names = Object.keys(platforms);
const lifetime = 2 * 60 * 60;
const now = () => Math.floor(Date.now() / 1000);
const sha = data => createHash('sha256').update(data).digest('hex');
const matches = (value, expression) => typeof value === 'string' && expression.test(value);
const digest = value => matches(value, /^[a-f0-9]{64}$/);
const instance = value => matches(value, /^[a-f0-9]{32}$/);
const gitId = value => matches(value, /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/);
const version = value => matches(value, /^\d+\.\d+\.\d+$/);
const stamp = value => Number.isSafeInteger(value) && value > 0;
const deviceId = value => typeof value === 'string' && value.length > 0 && value.length <= 160 &&
  value.trim() === value && !/[\u0000-\u001f\u007f/\\]/.test(value) && !/^(?:bvl_|bm_|brf_)/i.test(value);
const workId = value => {
  const match = typeof value === 'string' &&
    /^wk-(\d{4})(\d{2})(\d{2})-(?:[01]\d|2[0-3])[0-5]\d-[0-9a-f]{4}$/.exec(value);
  if (!match || match[1] === '0000') return false;
  const day = match.slice(1,4).join('-');
  const parsed = new Date(day);
  return Number.isFinite(parsed.getTime()) && parsed.toISOString().startsWith(day);
};

class FleetError extends Error {}
function requireThat(ok, reason) { if (!ok) throw new FleetError(reason); }

function bytes(path) {
  const info = lstatSync(path);
  requireThat(info.isFile() && info.size > 0 && info.size <= 1024 * 1024, '需要不超过 1 MiB 的普通 JSON 文件。');
  return readFileSync(path);
}
const read = path => JSON.parse(bytes(path).toString('utf8').replace(/^\uFEFF/,''));

function storeOnce(path, content) {
  try {
    writeFileSync(path, content, { flag:'wx', mode:0o600, flush:true });
  } catch (error) {
    if (error.code === 'EEXIST') throw new FleetError('实测批次已使用，请另开一批重新采集。');
    throw error;
  }
}

function stateDirectory(path, create) {
  if (create) mkdirSync(path, { recursive:true, mode:0o700 });
  requireThat(lstatSync(path).isDirectory(), '状态目录必须是真实目录。');
  return realpathSync(path);
}

function validateIdentity(target) {
  requireThat(target?.schema === 1 && matches(target.project, /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,79}$/) &&
    !target.project.includes('..') && !/^(?:bvl_|bm_|brf_)/i.test(target.project) &&
    (target.work_id === null || workId(target.work_id)) && gitId(target.head_sha) &&
    gitId(target.build_commit) && target.head_sha.length === target.build_commit.length &&
    version(target.version), '请核对项目、工作号、完整提交和版本。');
  requireThat(target.work_id !== null || target.head_sha === target.build_commit, '未绑定任务时，任务头必须与构建提交相同。');
}

function validateTarget(target, root) {
  validateIdentity(target);
  if (target.head_sha === target.build_commit) return;
  requireThat(typeof target.repo === 'string' && target.repo, '构建提交与任务头不同时需提供本机项目仓作祖先核对。');
  const repo = resolve(root,target.repo);
  requireThat(lstatSync(repo).isDirectory(), '无法核实本地仓库。');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.toUpperCase().startsWith('GIT_')));
  const result = spawnSync('git', ['-C',repo,'merge-base','--is-ancestor',target.head_sha,target.build_commit], {
    windowsHide:true, timeout:15000, stdio:'ignore',
    // 只认指定仓库根，避免 Git 自动向上找到其他项目。
    env:{ ...env, GIT_CEILING_DIRECTORIES:dirname(realpathSync(repo)), GIT_NO_REPLACE_OBJECTS:'1',
      GIT_TERMINAL_PROMPT:'0', GIT_ALLOW_PROTOCOL:'', GIT_NO_LAZY_FETCH:'1', GIT_OPTIONAL_LOCKS:'0' },
  });
  requireThat(result.status === 0, '本地提交历史无法证明构建提交包含任务头。');
}

async function release(dir, plan, platform) {
  try {
    const verified = await verifyArtifacts(dir);
    const report = read(join(dir,'release-evidence.json'));
    const expected = verified.artifacts;
    requireThat(verified.platform === platform && report.platform === platform && verified.version === plan.version &&
      report.schema === 1 && report.operation === 'build' && report.passed === true && report.version === plan.version &&
      report.build_commit === plan.build_commit && Object.values(targets[platform]).includes(report.host) &&
      verified.manifest_sha256 === report.manifest_sha256 && Array.isArray(report.artifacts) &&
      report.artifacts.length === expected.length && expected.every(item => report.artifacts.some(row =>
        row.name === item.name && row.bytes === item.bytes && row.sha256 === item.sha256)), '发布清单不一致。');
    return { host:report.host, platform, manifest_sha256:verified.manifest_sha256, artifacts:expected };
  } catch {
    throw new FleetError('无法核对 ' + platform + ' 平台包、SHA256SUMS 或 release-evidence.json。');
  }
}

// 发行包的哈希与包内程序的哈希分开锁定。旧版发布清单不记录后者，须由受信制包方提供。
export async function begin(planFile, stateDir) {
  const root = dirname(resolve(planFile));
  const plan = read(planFile);
  validateTarget(plan,root);
  requireThat(Array.isArray(plan.devices) && plan.devices.length === names.length, '计划应恰好包含四台设备。');
  const builds = new Map();
  const ids = new Set();
  const programs = new Map();
  const devices = [];
  for (const device of names) {
    const platform = platforms[device];
    const spec = plan.devices.find(row => row?.device === device);
    requireThat(spec && deviceId(spec.device_id) && !ids.has(spec.device_id), '缺少设备或有重复设备标识。');
    ids.add(spec.device_id);
    requireThat(typeof spec.release_dir === 'string' && spec.release_dir && digest(spec.binary_sha256),
      '缺少受信发布目录或包内程序摘要。');
    const dir = resolve(root,spec.release_dir);
    if (!builds.has(dir)) builds.set(dir,await release(dir,plan,platform));
    const build = builds.get(dir);
    const artifact = build.artifacts.find(row => row.name === spec.installer);
    requireThat(build.platform === platform && artifact && artifact.sha256 !== spec.binary_sha256,
      '所选安装器与设备平台不匹配，或混用了安装包和应用程序摘要。');
    requireThat(!programs.has(artifact.sha256) || programs.get(artifact.sha256) === spec.binary_sha256,
      '同一个安装包的程序摘要不一致。');
    programs.set(artifact.sha256,spec.binary_sha256);
    devices.push({ device, device_id_sha256:sha(spec.device_id), platform, host:build.host,
      manifest_sha256:build.manifest_sha256, installer_sha256:artifact.sha256, binary_sha256:spec.binary_sha256 });
  }
  const home = stateDirectory(stateDir,true);
  const started_at = now();
  const { project, work_id, head_sha, build_commit, version } = plan;
  const target = { project, work_id, head_sha, build_commit, version,
    binding:work_id === null ? '未绑定任务' : '关联任务', task_receipt:false };
  const batch = { schema:1, ...target, started_at, expires_at:started_at+lifetime, devices };
  // 编号同时绑定随机挑战、状态目录和整份目标。改动状态或搬到另一个目录均不能复用。
  const body = JSON.stringify({ ...batch, challenge:randomBytes(16).toString('hex'), state:sha(home) });
  const batch_id = sha(body).slice(0,32);
  storeOnce(join(home,batch_id+'.json'),body);
  return { ...batch, batch_id, operation:'begin' };
}

const reasons = {
  verified:'运行程序和本批功能复测一致',
  missing:'待验证，缺少本机实测记录',
  offline:'待验证，设备离线',
  expired:'实测批次已过期，请重新采集',
  duplicate:'设备、标识或进程实例重复',
  identity_mismatch:'舰艇登记的设备标识不符',
  wrong_batch:'设备观察来自其他批次',
  wrong_target:'项目、工作号、提交或平台不符',
  package_mismatch:'安装包摘要不符',
  disk_mismatch:'磁盘程序的版本或摘要不符',
  process_mismatch:'活进程未核实，或仍在运行旧程序',
  stale:'观察时间、复测时间、批次或进程实例不符',
  retest_failed:'未通过本批次的功能复测',
};

function statusFor(target, batch, rows, checkedAt) {
  if (checkedAt < batch.started_at || checkedAt > batch.expires_at) return 'expired';
  const matches = rows.filter(row => row?.device === target.device);
  if (!matches.length) return 'missing';
  const row = matches[0];
  if (matches.length > 1 || (deviceId(row.device_id) &&
      rows.some(other => other !== row && other?.device_id === row.device_id))) return 'duplicate';
  if (row.online !== true) return 'offline';
  if (!deviceId(row.device_id) || sha(row.device_id) !== target.device_id_sha256) return 'identity_mismatch';
  if (row.batch_id !== batch.batch_id) return 'wrong_batch';
  if (row.project !== batch.project || row.work_id !== batch.work_id || row.head_sha !== batch.head_sha ||
      row.build_commit !== batch.build_commit || row.platform !== target.platform) return 'wrong_target';
  if (row.installer_sha256 !== target.installer_sha256) return 'package_mismatch';
  if (row.installed?.version !== batch.version || row.installed.sha256 !== target.binary_sha256) return 'disk_mismatch';
  const live = row.process;
  if (!instance(live?.instance_id) || (live.running !== true || !stamp(live.pid)) || live.version !== batch.version ||
      live.sha256 !== target.binary_sha256 || !stamp(live.started_at)) return 'process_mismatch';
  if (rows.some(other => other !== row && other?.process?.instance_id === live.instance_id)) return 'duplicate';
  const test = row.retest;
  if (!stamp(row.observed_at) || row.observed_at < batch.started_at || row.observed_at > checkedAt ||
      !stamp(test?.at) || test.at < batch.started_at || test.at < live.started_at || test.at > row.observed_at ||
      test.batch_id !== batch.batch_id || test.instance_id !== live.instance_id) return 'stale';
  return test.passed === true && stamp(test.project_count) && digest(test.projects_sha256)
    ? 'verified' : 'retest_failed';
}

// 只返回核验需要的字段。错误数据、路径、日志和设备原始标识不进报告。
function observed(row) {
  const program = item => ({
    version:version(item?.version) ? item.version : null,
    sha256:digest(item?.sha256) ? item.sha256 : null,
  });
  const seconds = value => stamp(value) ? value : null;
  return { online:row.online === true, observed_at:seconds(row.observed_at),
    device_id_sha256:deviceId(row.device_id) ? sha(row.device_id) : null,
    batch_id:instance(row.batch_id) ? row.batch_id : null,
    installer_sha256:digest(row.installer_sha256) ? row.installer_sha256 : null,
    installed:program(row.installed),
    process:{ ...program(row.process), started_at:seconds(row.process?.started_at),
      pid:stamp(row.process?.pid) ? row.process.pid : null,
      instance_id:instance(row.process?.instance_id) ? row.process.instance_id : null,
      running:typeof row.process?.running === 'boolean' ? row.process.running : null },
    retest:{ at:seconds(row.retest?.at), passed:row.retest?.passed === true,
      project_count:stamp(row.retest?.project_count) ? row.retest.project_count : null,
      projects_sha256:digest(row.retest?.projects_sha256) ? row.retest.projects_sha256 : null,
      batch_id:instance(row.retest?.batch_id) ? row.retest.batch_id : null,
      instance_id:instance(row.retest?.instance_id) ? row.retest.instance_id : null } };
}

export function verify(stateDir, batch_id, observationFile) {
  requireThat(instance(batch_id), '实测批次编号不合法。');
  const home = stateDirectory(stateDir,false);
  const raw = bytes(join(home,batch_id+'.json'));
  requireThat(sha(raw).slice(0,32) === batch_id, '批次记录已被改动。');
  const { challenge,state,...issued } = JSON.parse(raw.toString('utf8'));
  validateIdentity(issued);
  requireThat(state === sha(home) && issued.schema === 1 && instance(challenge) && stamp(issued.started_at) &&
    issued.expires_at === issued.started_at+lifetime && Array.isArray(issued.devices) && issued.devices.length === names.length &&
    issued.task_receipt === false && issued.binding === (issued.work_id === null ? '未绑定任务' : '关联任务') &&
    names.every((device,i) => {
      const row=issued.devices[i];
      return row?.device === device && row.platform === platforms[device] && digest(row.device_id_sha256) &&
        Object.values(targets[row.platform]).includes(row.host) && digest(row.manifest_sha256) && digest(row.installer_sha256) &&
        digest(row.binary_sha256) && row.binary_sha256 !== row.installer_sha256;
    }) && new Set(issued.devices.map(row=>row.device_id_sha256)).size === names.length,
    '无法核实原批次和状态目录。');
  const batch = { ...issued, batch_id };
  const rows = read(observationFile);
  requireThat(Array.isArray(rows), '设备实测数据须为数组。');
  const checked_at = now();
  const unexpected = rows.some(row => !names.includes(row?.device));
  const devices = batch.devices.map(target => {
    const status = statusFor(target,batch,rows,checked_at);
    const row = rows.find(row => row?.device === target.device);
    return { ...target, status, reason:reasons[status], actual:row ? observed(row) : null };
  });
  const verified = devices.filter(row => row.status === 'verified').length;
  const passed = !unexpected && rows.length === names.length && verified === names.length;
  const report = { ...batch, operation:'verify', checked_at, devices, verified, total:names.length, passed,
    summary:(passed ? '四机运行一致' : '已核实 ' + verified + '/4，' + (unexpected ? '存在未登记的设备记录' : '其余待验证')) +
      ' · ' + batch.binding };
  // 成功和失败均消耗批次。并发执行只允许第一个独占创建结果文件的调用返回。
  storeOnce(join(home,batch_id+'.result.json'),JSON.stringify(report));
  return report;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [action,...args] = process.argv.slice(2);
  try {
    let result;
    if (action === 'begin' && args.length === 2) result = await begin(...args);
    else if (action === 'verify' && args.length === 3) result = verify(...args);
    else throw new FleetError('用法为 begin PLAN.json STATE_DIR 或 verify STATE_DIR BATCH_ID OBSERVATIONS.json。');
    console.log(JSON.stringify(result));
    if (result.passed === false) process.exitCode = 1;
  } catch (error) {
    const reason = error instanceof FleetError ? error.message : '无法读取或写入核验材料，请检查文件和本机权限。';
    console.log(JSON.stringify({ schema:1, passed:false, error:reason }));
    process.exitCode = 1;
  }
}

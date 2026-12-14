// 公开的复测摘要只作为成员对原回执的补充。不会改变验收、合并或发布状态。
import type { DiscussionCard } from './home-discussion-logic.ts';

type FileProof = {
  device: string; device_id_sha256: string; platform: string; status: string;
  binary_sha256: string; installer_sha256: string; manifest_sha256: string;
  actual: {
    device_id_sha256: string; online: boolean; installer_sha256: string; batch_id: string; observed_at: number;
    installed: { version: string; sha256: string };
    process: { version: string; sha256: string; pid: number; running: boolean; started_at: number; instance_id: string };
    retest: { at: number; batch_id: string; passed: boolean; instance_id: string; project_count: number; projects_sha256: string };
  };
};
type Verified = {
  schema: number; operation: string; project: string; work_id: string; head_sha: string; build_commit: string;
  batch_id: string; version: string; checked_at: number; started_at: number; expires_at: number; passed: boolean;
  verified: number; total: number; devices: FileProof[]; task_receipt: boolean;
};
const expected = new Map([['win-desktop','win32'],['win-laptop','win32'],['ubuntu','linux'],['mac','darwin']]);
const hex = (s: string, n: number) => typeof s === 'string' && s.length === n && /^[a-f0-9]+$/.test(s);
const positive = (x: number) => Number.isSafeInteger(x) && x > 0;

export function fleetDraft(card: DiscussionCard, name: string, body: string) {
  try {
    const r: Verified = JSON.parse(body);
    if (r.schema !== 1 || r.operation !== 'verify' || r.task_receipt !== false || r.passed !== true ||
        r.project !== card.project || r.work_id !== card.work_id || !card.work_id ||
        !(hex(r.head_sha,40) || hex(r.head_sha,64)) || !hex(r.build_commit,r.head_sha.length) ||
        !hex(r.batch_id,32) || name !== r.batch_id + '.result.json' ||
        typeof r.version !== 'string' || !/^\d{1,6}\.\d{1,6}\.\d{1,6}$/.test(r.version) ||
        r.verified !== 4 || r.total !== 4 || !Array.isArray(r.devices) || r.devices.length !== 4 ||
        !positive(r.started_at) || !positive(r.checked_at) || r.expires_at !== r.started_at + 7200 ||
        r.checked_at > r.expires_at) return null;
    const left = new Map(expected);
    const ids = new Set<string>(), instances = new Set<string>();
    for (const d of r.devices) {
      const a = d.actual, t = a.retest, p = a.process;
      if (d.status !== 'verified' || left.get(d.device) !== d.platform || !left.delete(d.device) ||
          !hex(d.device_id_sha256,64) || ids.has(d.device_id_sha256) || a.device_id_sha256 !== d.device_id_sha256 ||
          !hex(d.manifest_sha256,64) || !hex(d.binary_sha256,64) || !hex(d.installer_sha256,64) ||
          d.installer_sha256 === d.binary_sha256 || a.installer_sha256 !== d.installer_sha256 ||
          a.online !== true || a.batch_id !== r.batch_id || a.installed.version !== r.version ||
          a.installed.sha256 !== d.binary_sha256 || p.sha256 !== d.binary_sha256 || p.version !== r.version ||
          !positive(p.pid) || p.running !== true || !hex(p.instance_id,32) || instances.has(p.instance_id) ||
          !positive(p.started_at) || !positive(t.at) || !positive(a.observed_at) ||
          t.at < p.started_at || t.at < r.started_at || t.at > a.observed_at || a.observed_at > r.checked_at ||
          t.instance_id !== p.instance_id || t.batch_id !== r.batch_id || t.passed !== true ||
          !positive(t.project_count) || !hex(t.projects_sha256,64)) return null;
      ids.add(d.device_id_sha256);
      instances.add(p.instance_id);
    }
    // 只带固定文案和已校验的字段。文件、机器标识和本机路径均不发出。
    const text = `成员附记 · v${r.version} 的四台桌面已核对安装与运行版本，均已复测项目清单。\n` +
      `任务提交 ${r.head_sha}\n构建提交 ${r.build_commit}\n核验批次 ${r.batch_id} · ${new Date(r.checked_at*1000).toISOString()}`;
    return { text, batch:r.batch_id, head:r.head_sha };
  } catch { return null; }
}

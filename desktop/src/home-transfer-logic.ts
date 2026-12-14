export interface Execution {
  state: {
    project_id: string; work_id: string; device: string; owner_device: string; head_sha: string;
    round: number; can_write: boolean; phase: 'active' | 'prepared' | 'released' | 'failed';
    target_device: string | null; target_sha: string | null;
  };
  local_id: string | null; local_sha: string | null; paused: boolean; child?: boolean;
}
export const labels = {
  prepare: '拉取并申请接手', claim: '接手并启动新一轮', release: '停写并交出',
  cancel: '撤回申请', resume: '恢复原工作树写入', recover: '核实本机接手回执',
  publish: '推送本次交接提交', fail: '停写并报失败', retry: '重新拉取并重试子任务',
};
export type Move = keyof typeof labels;
export const needsStop = (action: Move) => ['publish', 'release', 'fail'].includes(action);
export function moves({ state: s, local_id, local_sha, paused, child }: Execution): Move[] {
  if (s.owner_device !== s.device) {
    if (s.phase === 'active') return ['prepare'];
    return s.phase === 'released' && s.target_device === s.device && s.head_sha === s.target_sha ? ['claim'] : [];
  }
  if (!local_id) return s.can_write && s.round > 1 && s.phase === 'active' ? ['recover'] : [];
  if (s.phase === 'failed') return paused ? ['retry'] : [];
  if (s.phase === 'released') return ['cancel'];
  if (s.phase === 'prepared') return s.can_write && local_sha === s.head_sha && s.head_sha === s.target_sha
    ? ['release', 'cancel'] : ['cancel'];
  if (!s.can_write) return [];
  if (paused) return ['resume'];
  const unpublished = local_sha && local_sha !== s.head_sha;
  if (child) return unpublished ? ['fail','publish'] : ['fail'];
  return unpublished ? ['publish'] : [];
}

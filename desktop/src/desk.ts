export type Partner = 'codex' | 'gemini' | 'agy';
export type Suite = 'cargo' | 'npm' | 'python';
export type Provider = 'personal' | 'anthropic_api' | 'bedrock' | 'vertex';
export type Phase = 'standby' | 'checking' | 'running' | 'stopping' | 'frozen';
export interface Worktree { id: string; session: number; path: string; scope: string | null; partner: Partner; suite: Suite }
export interface Slot { id: string; provider: Provider; phase: Phase; terminal: number | null; reason: string | null }
export interface Handover { work_id: string; base: string; verified_head: string | null; reason: 'egress_lost' | 'interrupted' | 'quota' }
export interface Snapshot {
  worktrees: Worktree[]; slots: Slot[]; cage: { available: boolean; update: string | null } | null;
  recovery: boolean; recovery_slot?: { runner: string; reservation: string } | null;
  handover: Handover | null; issue: string | null;
}
export interface TestView {
  proof: {
    work_id: string; commit: string; ancestry: boolean; scope: boolean; exit_code: number | null; review: boolean;
    diff_stat: { files: number; insertions: number; deletions: number }
  };
  output: string;
}

export const partnerName: Record<Partner, string> = { codex: 'Codex', gemini: 'Gemini', agy: 'Antigravity (agy)' };
export const phaseName: Record<Phase, string> = { standby: '待机', checking: '核验固定出口', running: '运行中', stopping: '等待停机回执', frozen: '已熔断' };
export const providerName: Record<Provider, string> = { personal: '个人订阅', anthropic_api: 'Anthropic API', bedrock: 'Bedrock', vertex: 'Vertex' };

export function proofChecks(result?: TestView) {
  return {
    ancestry: result?.proof.ancestry === true,
    tests: result?.proof.exit_code === 0,
    scope: result?.proof.scope === true,
    review: result?.proof.review === true,
  };
}

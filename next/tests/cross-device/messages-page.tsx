import { ctx, mountPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/harness';
import { BridgeShares } from '../../.work/cindy-100/apps/desktop/src/renderer/components/settings/BridgeShares';
import { BridgeMessages } from '../../.work/cindy-100/apps/desktop/src/renderer/components/settings/BridgeMessages';

const scenario = ctx.case === 'default' ? 'send' : ctx.case;
const role = scenario === 'view' || scenario === 'read' ? scenario : 'send';
const version = 'f'.repeat(64);
const unknown = scenario === 'unknown';
const receipt = {
  id: 'b'.repeat(32), created: 1_800_000_000_000, cursor: 1,
  status: unknown ? 'unknown' : 'done',
};
const text = '请检查公开项目的构建结果。';
const answer = '构建已完成，所有检查通过。';
const data = {
  state: {
    project: 'public-demo', repo: 'public-app', to: 'workstation', source: 'codex', role,
    version, online: scenario !== 'offline', previous: unknown ? null : receipt.id,
    hold: unknown ? receipt : null,
  },
  items: role === 'view' ? [receipt] : [{ ...receipt, via: 'feishu', text, answer: unknown ? null : answer }],
  more: false, after: 1,
};
if (scenario === 'pending') sessionStorage.setItem('crush.message.' + version, 'c'.repeat(32));

void mountPage({
  cases: ['send', 'view', 'read', 'offline', 'unknown', 'pending', 'revoked', 'navigate'],
  route: scenario === 'navigate' ? '/settings?tab=shared-tasks' : undefined,
  host: {
    bridgeWorkspace: async ({ op, after }: { op: string; after: number }) => {
      if (scenario === 'navigate' && op === 'list') {
        const task = { id: 'demo', title: '公开项目验证', mine: true, closed: false, updated: receipt.created };
        return { ok: true, data: { host: 'demo', seats: 2, tasks: [task], audience: 'public' } };
      }
      if (op !== 'message-sync') throw Error('Unexpected operation in read-only fixture');
      if (scenario === 'revoked') return { ok: false, error: 'denied' };
      return { ok: true, data: after ? { ...data, items: [] } : data };
    },
  },
  render: () => (
    <div className="h-full w-full overflow-y-auto px-6">
      {scenario === 'navigate' ? <BridgeShares /> : <BridgeMessages onBack={() => {}} />}
    </div>
  ),
});

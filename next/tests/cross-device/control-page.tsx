import { ctx, mountPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/harness';
import { BridgeShares } from '../../.work/cindy-100/apps/desktop/src/renderer/components/settings/BridgeShares';
import { BridgeControl } from '../../.work/cindy-100/apps/desktop/src/renderer/components/settings/BridgeControl';

const scenario = ctx.case === 'default' ? 'host' : ctx.case;
const viewer = ['viewer','waiting','offline','frozen','file','paint','terminal','revoked'].includes(scenario);
const host = !viewer;
const disconnected = ['offline','revoked'].includes(scenario);
const terminal = disconnected || scenario === 'terminal';
const screen = !terminal;
const route = { from: 'laptop', to: 'workstation', project: 'public-demo', repo: 'public-app', source: terminal ? 'terminal' : 'screen' };
const target = 'c'.repeat(32);
const direction = {
  route, side: host ? 'host' : 'viewer', files: screen, grant: '9'.repeat(64),
  busy: viewer && scenario !== 'waiting',
  offer: !viewer || scenario === 'waiting' ? null : { link: 'b'.repeat(32), target, direct: false, files: screen },
};
const list = {
  routes: scenario === 'empty' ? [] : [direction], mode: 'relay',
  displays: [{ index: 1, primary: true, selection: 'a'.repeat(64), width: 1920, height: 1080 },
    { index: 2, primary: false, selection: 'b'.repeat(64), width: 2560, height: 1440 }],
};
const picture = document.createElement('canvas');
picture.width = 640;
picture.height = 360;
const context = picture.getContext('2d')!;
context.fillStyle = '#1a4168';
context.fillRect(0, 0, 640, 360);
context.fillStyle = '#f4f9fc';
context.font = '24px sans-serif';
context.fillText('公开桌面 · 仅供验证', 48, 88);
const frame = { kind: 'screen', width: 640, height: 360, display: 1, quality: 'balanced',
  jpeg: picture.toDataURL('image/jpeg', .7).split(',')[1] };
const state = {
  direction, host, source: route.source, files: screen, direct: false, target,
  id: 'a'.repeat(32), quality: 'balanced', display: 2,
  resumable: scenario === 'offline', offline: disconnected, active: !disconnected && scenario !== 'pair',
  error: scenario === 'revoked' ? 'denied' : undefined,
  code: scenario === 'pair' ? '12345ABCDE' : null,
  armed: false, arming: false, frozen: scenario === 'frozen', background: scenario === 'background',
  transfer: scenario === 'file' ? {
    id: 'd'.repeat(32), name: '演示资料-' + 'W'.repeat(82) + '.md', sha: '0'.repeat(64),
    state: 'incoming', size: 24680, offset: 0,
  } : null,
  sample: scenario === 'terminal'
    ? { frame: { kind: 'terminal', text: 'Crush Public\r\nfixed echo', offset: 0, cols: 100, rows: 30 }, proof: 'f'.repeat(32) }
    : ['paint','file','frozen'].includes(scenario) ? { frame, proof: 'e'.repeat(32) } : undefined,
};
const active = ['pair','offline','file','frozen','paint','terminal','revoked','background'].includes(scenario);
void mountPage({
  cases: ['host','viewer','waiting','empty','denied','pair','offline','frozen','paint','file','terminal','revoked','background','navigate'],
  route: scenario === 'navigate' ? '/settings?tab=shared-tasks' : undefined,
  host: {
    bridgeWorkspace: async ({ op }: { op: string }) => {
      if (scenario === 'navigate' && op === 'list') {
        const task = { id: 'demo', title: '公开项目验证', mine: true, closed: false, updated: 1_800_000_000_000 };
        return { ok: true, data: { host: 'demo', seats: 2, tasks: [task], audience: 'public' } };
      }
      if (op === 'control-current') return { ok: true, data: active ? state : null };
      if (op === 'control-list') return scenario === 'denied' ? { ok: false, error: 'private' } : { ok: true, data: list };
      if (op === 'control-status') return { ok: true, data: state };
      if (op === 'control-stop' || op === 'control-pause') return { ok: true, data: null };
      throw Error('This fixture may not start or control a session');
    },
  },
  render: () => (
    <div className="h-full w-full overflow-y-auto px-6">
      {scenario === 'navigate' ? <BridgeShares /> : <BridgeControl onBack={() => {}} />}
    </div>
  ),
});

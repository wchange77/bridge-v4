import { useState } from 'react';
import { ctx, mountPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/harness';
import { ProviderShareApplyDialog } from '../../.work/cindy-100/apps/desktop/src/renderer/features/provider-share/ProviderShareApplyDialog';
import type { ProviderShareSettledEvent } from '../../.work/cindy-100/apps/desktop/src/shared/providerShare';

const scenario = ctx.case === 'default' ? 'early' : ctx.case;
const preview = {
  shareId: 'fixture-share', providerId: 'xd', providerLabel: 'Fixture Provider',
  owner: { displayName: '公开测试用户', avatarUrl: null, region: 'global' as const },
  deviceName: '公开测试设备', state: 'unused' as const, expiresAt: new Date(Date.now() + 600000).toISOString(),
};
const pending = { requestId: 'fixture-request', status: 'pending' as const, pairingCode: '0000', expiresAt: preview.expiresAt };
const listeners = new Set<(event: ProviderShareSettledEvent) => void>();
const audit = document.documentElement.dataset;
audit.sent = '0';
audit.listening = '0';
function emit(status: 'approved' | 'rejected' | 'expired', requestId = pending.requestId, shareId = preview.shareId) {
  const event = { state: { ...pending, requestId, status }, preview: { ...preview, shareId } };
  for (const listener of [...listeners]) listener(event);
}

function Example() {
  const [closed, close] = useState(false);
  if (closed) return <p data-testid="dialog-closed">已关闭</p>;
  return <ProviderShareApplyDialog link="https://fixture.test/provider-share/join#temporary"
    onClose={() => close(true)} onNewTask={() => { throw new Error('No launch allowed'); }} />;
}

void mountPage({
  cases: ['early', 'rejected', 'expired', 'unrelated', 'closed', 'retry'],
  host: {
    providerShare: {
      onSettled(callback: (event: ProviderShareSettledEvent) => void) {
        listeners.add(callback);
        audit.listening = String(listeners.size);
        return () => {
          listeners.delete(callback);
          audit.listening = String(listeners.size);
        };
      },
      async command({ action }: { action: string }) {
        if (action === 'preview') return preview;
        if (action !== 'send-request') throw new Error('Unexpected provider command');
        audit.sent = String(Number(audit.sent) + 1);
        if (scenario === 'retry' && audit.sent === '1') throw new Error('Synthetic send error');
        if (scenario === 'unrelated' || scenario === 'closed') {
          emit('approved', 'another-request');
          emit('approved', pending.requestId, 'another-share');
        } else if (scenario === 'expired') {
          queueMicrotask(() => queueMicrotask(() => emit('expired')));
        } else {
          emit(scenario === 'rejected' ? 'rejected' : 'approved');
        }
        return pending;
      },
    },
  },
  render: () => <Example />,
});

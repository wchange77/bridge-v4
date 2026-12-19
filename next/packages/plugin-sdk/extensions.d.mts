export const EXTENSION_PROTOCOL: 1;
export type PluginArea = 'workspace' | 'agents' | 'devices' | 'knowledge' | 'development' | 'documents' | 'automation' | 'system' | 'other';
export function areaOf(id: string): PluginArea;
export interface Extension {
  readonly protocol: 1;
  readonly id: string;
  readonly version: string;
  readonly kind: 'ui' | 'tool' | 'agent' | 'service';
  readonly launch: 'on-demand' | 'resident';
  readonly worker: 'on-demand' | 'resident' | null;
  readonly idle: 'until-disabled' | 'timeout' | 'host-managed' | 'release-on-close';
  readonly idleSeconds: number | null;
  readonly minimum: string | null;
  readonly permissions: readonly string[];
  readonly capabilities: readonly string[];
  readonly surfaces: readonly string[];
  readonly tools: readonly string[];
  readonly dependencies: readonly string[];
  readonly data: 'local-profile' | 'plugin-private' | 'host-managed';
  readonly health: 'passive';
  readonly platforms: readonly string[];
}
export function describeGhost(manifest: unknown): Extension;
export function describeAdapter(manifest: unknown): Extension;
export class Activity {
  count(key: string): number;
  retain(key: string): () => void;
  reserveIdle(key: string, isBusy: (key: string) => boolean): (() => void) | null;
}

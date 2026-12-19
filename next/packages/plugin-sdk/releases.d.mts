export type Release = Readonly<{
  id: string; version: string; file: string; digest: string; known: readonly string[];
  harness: string | null; ui: boolean;
}>;
export type Installed = Readonly<{
  id: string; instance: string; version: string; revision: string;
  digest: string | null; approved: boolean; enabled: boolean; retired: boolean; ambiguous: boolean;
}>;
export type ReleaseAction = 'removed' | 'disabled' | 'unapproved' | 'current' | 'foreign' | 'install' | 'upgrade';
export type ReleaseResult = Readonly<{ id: string; status:
  Exclude<ReleaseAction, 'install' | 'upgrade'> | 'updated' | 'installed' | 'deferred' | 'failed' }>;
export interface ReleasePorts {
  readSeen(): Promise<unknown>;
  writeSeen(ids: string[]): Promise<void>;
  assertCurrent(): void;
  read(release: Release): Installed | null;
  inspect(release: Release): Promise<Pick<Release, 'id' | 'version' | 'digest'>>;
  apply(release: Release, prior: Installed | null, check: () => void, cancelUnplaced: () => Promise<never>): Promise<'committed' | 'busy'>;
}
export function releases(artifacts: Record<string, string>, previous: Record<string, readonly string[]>): readonly Release[];
export function decide(release: Release, installed: Installed | null, seen: boolean): ReleaseAction;
export function reconcile(catalog: readonly Release[], ports: ReleasePorts): Promise<readonly ReleaseResult[]>;

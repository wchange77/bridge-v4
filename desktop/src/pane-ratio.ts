export const MIN = 14;
export const MAX = 28;

export function paneRatio(value: number): number {
  return Number.isFinite(value) ? Math.min(MAX, Math.max(MIN, Math.round(value))) : MIN;
}

export function paneKey(value: number, key: string, right: boolean, fine: boolean): number | null {
  if (key === 'Home') return MIN;
  if (key === 'End') return MAX;
  if (key !== 'ArrowLeft' && key !== 'ArrowRight') return null;
  return paneRatio(value + (key === 'ArrowRight' ? 1 : -1) * (right ? -1 : 1) * (fine ? 1 : 2));
}

import type { Choice } from './clothes.ts';
export function paintPortrait(el: HTMLElement, choice: Choice): void;
export function createStage(pick: () => Choice, report: (state: string) => void): {
  seat(place: HTMLElement | null, enabled: boolean): void;
  cue(action: string): void;
};

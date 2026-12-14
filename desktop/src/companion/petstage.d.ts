import type { Choice } from './clothes.ts';
export function petThumb(canvas: HTMLCanvasElement, key: Choice['pet']): Promise<void>;
export function petStage(button: HTMLButtonElement, enabled: () => boolean): {
  seat(place: HTMLElement | null, choice: Choice): void;
  greet(): void;
};

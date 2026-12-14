declare module 'virtual:bridge-companion' {
  export const assets: Partial<Record<string, () => Promise<string>>>;
  export const license: string;
  export const player: (() => Promise<{ K2DStagePlayer: unknown }>) | null;
}

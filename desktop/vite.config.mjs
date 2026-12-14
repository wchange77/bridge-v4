import { companionAssets } from './scripts/companion-assets.mjs';

// 仅构建时读取一套固定素材。没有素材的检出仍能独立运行任务工作台。
const dir = process.env.BRIDGE_COMPANION_DIR;
export default {
  define: { 'import.meta.env.BRIDGE_COMPANION': JSON.stringify(!!dir) },
  plugins: [companionAssets(dir)],
};

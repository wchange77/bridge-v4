import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { isAbsolute, join } from 'node:path';

const rootId = 'virtual:bridge-companion';
const prefix = '\0' + rootId + '/';

// 复用原型编译器的三个适配。WebGL 2 和 WebGPU 共用网格、透明度和配饰变换。
function withProjection(source) {
  return source.replace('createWebGPURenderer(canvas),',
    "canvas.dataset.backend === 'webgl2' ? createMeshGL(canvas) : createWebGPURenderer(canvas),")
    .replace("createImageBitmap(new Blob([slice], { type: L.mime || 'image/webp' }))",
      "createImageBitmap(new Blob([slice], { type: L.mime || 'image/webp' }), {premultiplyAlpha: 'premultiply'})")
    .replace('getEyeModelCenter: () =>', `locateProp: (x, y, kind) => {
      const out = [x, y];
      if (kind !== 'cloth' && model.headRestRoll) {
        const a = model.headRestRoll * Math.PI / 180, c = Math.cos(a), s = Math.sin(a);
        const [cx,cy] = head.PIV, dx = x-cx, dy = y-cy;
        x = cx+c*dx+s*dy;
        y = cy-s*dx+c*dy;
      }
      if (kind === 'ear') earDeform(x, y, out);
      else if (kind === 'cloth') bodyT(x, y, out);
      else { surfMap(SKIN, x, y, out); headPose(out); }
      return out;
    },
    getEyeModelCenter: () =>`);
}

export function companionAssets(dir) {
  const files = new Map();
  if (dir) {
    if (!isAbsolute(dir)) throw new Error('BRIDGE_COMPANION_DIR 需要绝对路径');
    const pins = JSON.parse(readFileSync(new URL('./companion-sha256.json', import.meta.url), 'utf8'));
    for (const [path, sha] of Object.entries(pins)) {
      const bytes = readFileSync(join(dir, path));
      if (createHash('sha256').update(bytes).digest('hex') !== sha) {
        throw new Error('同伴素材与已核对版本不符：' + path);
      }
      files.set(path, bytes);
    }
  }

  // 只把白名单内的原始字节按角色分包，WebView 不读磁盘路径、脚本 URL 或原型 HTML。
  const imports = [...files.keys()].filter(path => path.startsWith('art/')).map(path =>
    JSON.stringify(path.slice(4)) + ': () => import(' + JSON.stringify(rootId + '/' + path) + ').then(m => m.default)');
  const forge = 'runtime/forge/';
  return {
    name: 'bridge-companion',
    resolveId(id, importer) {
      if (id === rootId) return prefix + 'index';
      if (id.startsWith(rootId + '/')) return prefix + id.slice(rootId.length + 1);
      if (importer?.startsWith(prefix + forge) && id.startsWith('./')) {
        return prefix + forge + id.slice(2).split('?')[0];
      }
    },
    load(id) {
      if (!id.startsWith(prefix)) return;
      const file = id.slice(prefix.length);
      if (file === 'index') {
        const runtime = dir ? `() => import('${rootId}/runtime/forge/k2d_stage_player.js')` : 'null';
        const license = files.get(forge + 'LICENSE')?.toString() ?? '';
        return `export const assets = {${imports.join(',')}}; export const player = ${runtime};
          export const license = ${JSON.stringify(license)};`;
      }
      const bytes = files.get(file);
      if (!bytes) throw new Error('未登记的同伴资源 ' + file);
      if (file.startsWith('art/')) {
        const data = file.endsWith('.webp') ? 'data:image/webp;base64,' : '';
        return "export default '" + data + bytes.toString('base64') + "';";
      }
      if (file === forge + 'engine.js') {
        return withProjection(bytes.toString()) + '\n' + files.get('source/mesh-gl.js').toString();
      }
      return bytes.toString();
    },
  };
}

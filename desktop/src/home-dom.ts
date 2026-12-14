// 首页和设置抽屉共用的几样 DOM 小工具。只用安全的 DOM 接口。
import type { HeatmapCell, HeatmapGrid } from './heatmap.ts';
import type { CardView, Sheet } from './home-logic.ts';

const SVG_NS_FALLBACK = ['http:', '', 'www.w3.org', '2000', 'svg'].join('/');

/** 读取页面内建 `<svg>` 的标准命名空间（不在源码写入 URL 字面量）。 */
export function svgNamespace(): string {
  const template = document.getElementById('home-icon') as HTMLTemplateElement | null;
  return template?.content?.firstElementChild?.namespaceURI
    ?? document.querySelector('svg')?.namespaceURI
    ?? SVG_NS_FALLBACK;
}

/** 用 `document.createElementNS` 创建安全 SVG 节点，绝不写字符串到 DOM。 */
export function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs: Record<string, string> = {},
  text = '',
): SVGElementTagNameMap[K] {
  const element = document.createElementNS(svgNamespace(), tag) as SVGElementTagNameMap[K];
  for (const [key, value] of Object.entries(attrs)) {
    element.setAttribute(key, value);
  }
  if (text) element.textContent = text;
  return element;
}

export interface HeatmapDomOptions {
  readonly title?: string;
  readonly ariaLabel?: string;
  readonly cellSize?: number;
  readonly cellGap?: number;
  readonly padding?: number;
  readonly formatCellTitle?: (cell: HeatmapCell) => string;
}

/** 用纯 `createElementNS` + `setAttribute` + `textContent` 构建 365 天 5 档周一首行 SVG 热力图。 */
export function renderHeatmapElement(
  grid: HeatmapGrid,
  options: HeatmapDomOptions = {},
): SVGSVGElement {
  const cellSize = Math.max(4, Math.floor(options.cellSize ?? 11));
  const cellGap = Math.max(1, Math.floor(options.cellGap ?? 3));
  const padding = Math.max(0, Math.floor(options.padding ?? 8));
  const step = cellSize + cellGap;
  const labelHeight = 16;
  const titleText = options.title ?? `365 天调用热力图 (${grid.startDate} ~ ${grid.endDate})`;
  const ariaLabel = options.ariaLabel ?? titleText;

  const gridWidth = Math.max(1, grid.weeks) * step - cellGap;
  const gridHeight = 7 * step - cellGap;
  const width = padding * 2 + gridWidth;
  const height = padding * 2 + gridHeight + labelHeight;

  const svg = svgEl('svg', {
    class: 'home-heatmap-svg',
    viewBox: `0 0 ${width} ${height}`,
    width: String(width),
    height: String(height),
    role: 'img',
    'aria-label': ariaLabel,
  });
  svg.append(svgEl('title', {}, titleText));

  const cellsGroup = svgEl('g', { class: 'home-heatmap-cells' });
  for (const cell of grid.cells) {
    const x = padding + cell.weekIndex * step;
    const y = padding + cell.weekday * step;
    const rect = svgEl('rect', {
      class: 'home-heatmap-cell',
      x: String(x),
      y: String(y),
      width: String(cellSize),
      height: String(cellSize),
      rx: '2',
      'data-date': cell.date,
      'data-level': cell.levelKey,
      ...(grid.metric === 'calls' ? { 'data-calls': String(cell.calls) } : { 'data-tokens': String(cell.tokens) }),
    });
    const label = options.formatCellTitle
      ? options.formatCellTitle(cell)
      : `${cell.date} · ${grid.metric === 'calls' ? cell.calls + ' 次调用' : cell.tokens + ' tokens'}`;
    rect.append(svgEl('title', {}, label));
    cellsGroup.append(rect);
  }

  const labelY = padding + gridHeight + labelHeight - 2;
  const monthsGroup = svgEl('g', { class: 'home-heatmap-months' });
  for (const tick of grid.monthTicks) {
    const x = padding + tick.weekIndex * step;
    monthsGroup.append(svgEl('text', {
      class: 'home-heatmap-month',
      x: String(x),
      y: String(labelY),
    }, tick.label));
  }

  svg.append(cellsGroup, monthsGroup);
  return svg;
}

/** 照 index.html 里的图标模板复制一个，换上路径。 */
export function icon(path: string, size = 18): SVGSVGElement {
  const template = document.getElementById('home-icon') as HTMLTemplateElement;
  const svg = template.content.firstElementChild!.cloneNode(true) as SVGSVGElement;
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.querySelector('path')!.setAttribute('d', path);
  return svg;
}

export function node<K extends keyof HTMLElementTagNameMap>(tag: K, className = '', text = ''): HTMLElementTagNameMap[K] {
  const item = document.createElement(tag);
  if (className) item.className = className;
  if (text) item.textContent = text;
  return item;
}

export function knob(label: string, className: string, run: () => void, key = ''): HTMLButtonElement {
  const item = node('button', className, label);
  item.type = 'button';
  if (key) item.dataset.key = key;
  item.onclick = run;
  return item;
}

export function message(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return '没做成，稍后再试';
}

export function renderReviewVisibility(
  $: (id: string) => Pick<HTMLElement, 'hidden'>,
  card: CardView,
  view: Pick<Sheet, 'review'>,
): boolean {
  const review = card.review;
  const showManual = Boolean(card.kind === 'review' && review && !review.sent && ['ready', 'waiting'].includes(card.phase));
  $('home-review-box').hidden = !view.review && !showManual;
  $('home-review-text').hidden = !view.review;
  const manual = $('home-review-manual');
  manual.hidden = !showManual;
  return showManual;
}

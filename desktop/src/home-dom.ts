// 首页和设置抽屉共用的几样 DOM 小工具。只用安全的 DOM 接口。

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

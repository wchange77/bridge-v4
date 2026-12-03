import { MIN, MAX, paneRatio, paneKey } from './pane-ratio.ts';

export function setupPaneLayout(workspace: HTMLElement) {
  const controls = [...workspace.querySelectorAll<HTMLElement>('.pane-divider')];
  for (const [index, control] of controls.entries()) {
    const right = index === 1;
    const variable = right ? '--inspector-size' : '--rail-size';
    const key = 'bridge.pecan.' + variable.slice(2);
    const target = document.getElementById(control.getAttribute('aria-controls')!)!;
    const current = () => Math.round(target.offsetWidth * 100 / Math.max(1, workspace.clientWidth));
    const announce = () => {
      control.setAttribute('aria-valuenow', String(paneRatio(current())));
      control.setAttribute('aria-valuetext', target.offsetWidth + ' 像素');
    };
    control.setAttribute('aria-valuemin', String(MIN));
    control.setAttribute('aria-valuemax', String(MAX));
    let value: number | null = null;
    try {
      const saved = localStorage.getItem(key);
      if (saved !== null && saved.trim() && Number.isFinite(Number(saved))) value = paneRatio(Number(saved));
    } catch { /* Storage may be disabled; current sizing still works. */ }
    function set(next: number | null, persist = false) {
      value = next;
      if (value === null) workspace.style.removeProperty(variable);
      else workspace.style.setProperty(variable, value + '%');
      if (persist) {
        announce();
        try {
          if (value === null) localStorage.removeItem(key);
          else localStorage.setItem(key, String(value));
        } catch { /* This session does not need storage. */ }
      }
    }
    set(value);
    let drag: { id: number; x: number; width: number } | undefined;
    control.addEventListener('pointerdown', (event) => {
      if (!event.isPrimary || event.button !== 0) return;
      control.setPointerCapture(event.pointerId);
      drag = { id: event.pointerId, x: event.clientX, width: target.offsetWidth };
      control.dataset.dragging = '';
    });
    control.addEventListener('pointermove', (event) => {
      if (drag?.id !== event.pointerId) return;
      const width = drag.width + (event.clientX - drag.x) * (right ? -1 : 1);
      set(paneRatio(width * 100 / Math.max(1, workspace.clientWidth)));
    });
    control.addEventListener('lostpointercapture', () => {
      drag = undefined;
      delete control.dataset.dragging;
      set(value, true);
    });
    control.addEventListener('keydown', (event) => {
      const next = paneKey(current(), event.key, right, event.shiftKey);
      if (next === null) return;
      event.preventDefault();
      set(next, true);
    });
    control.addEventListener('dblclick', () => set(null, true));
    new ResizeObserver(announce).observe(target);
  }
}

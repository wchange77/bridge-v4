'use strict';

if (typeof document !== 'undefined') {
  const actions = document.querySelectorAll('button[data-guide]');
  for (const action of actions) {
    action.addEventListener('click', () => {
      for (const item of actions) item.setAttribute('aria-pressed', String(item === action));
      for (const panel of document.querySelectorAll('[data-instructions]')) {
        panel.hidden = panel.dataset.instructions !== action.dataset.guide;
      }
    });
  }
}

// WCAG 2.2 1.4.3. Runs in Chromium against rendered styles, including placeholders.
export function documentContrast() {
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const context = canvas.getContext('2d', { willReadFrequently: true });
  const colors = new Map();
  function rgba(css) {
    if (!colors.has(css)) {
      context.clearRect(0, 0, 1, 1);
      context.fillStyle = css;
      context.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
      colors.set(css, [r / 255, g / 255, b / 255, a / 255]);
    }
    return colors.get(css);
  }
  function over(front, back) {
    const alpha = front[3] + back[3] * (1 - front[3]);
    if (!alpha) return [0, 0, 0, 0];
    return [...front.slice(0, 3).map((channel, index) =>
      (channel * front[3] + back[index] * back[3] * (1 - front[3])) / alpha), alpha];
  }
  function luminance(rgb) {
    return [0.2126, 0.7152, 0.0722].reduce((sum, coefficient, index) => {
      const value = rgb[index];
      return sum + coefficient * (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    }, 0);
  }
  const modal = document.activeElement?.closest('dialog:modal') ?? [...document.querySelectorAll('dialog:modal')].at(-1);
  const root = modal ?? document.body;
  const failures = [];
  let count = 0;
  let minimum = Infinity;
  const styles = new Map();
  const style = (element) => {
    if (!styles.has(element)) styles.set(element, getComputedStyle(element));
    return styles.get(element);
  };
  function check(element, label, placeholder = false) {
    if (!element || element.closest('script, style, option, .visually-hidden, [hidden], :disabled') ||
        !element.getClientRects().length || style(element).visibility !== 'visible') return;
    let background = [0, 0, 0, 0];
    for (let layer = element; layer; layer = layer.parentElement) {
      const surface = style(layer);
      if (Number(surface.opacity) === 0) return;
      if (Number(surface.opacity) !== 1) {
        failures.push({ label, reason: 'non-opaque text ancestor requires visual contrast measurement' });
        return;
      }
      if (background[3] === 1) continue;
      if (surface.backgroundImage !== 'none') {
        failures.push({ label, reason: 'text over a background image requires visual contrast measurement' });
        return;
      }
      background = over(background, rgba(surface.backgroundColor));
    }
    background = over(background, [1, 1, 1, 1]);
    const text = placeholder ? getComputedStyle(element, '::placeholder') : style(element);
    const color = [...rgba(text.color)];
    if (placeholder) color[3] *= Number(text.opacity);
    const light = luminance(over(color, background)), dark = luminance(background);
    const ratio = (Math.max(light, dark) + 0.05) / (Math.min(light, dark) + 0.05);
    const points = Number.parseFloat(text.fontSize) * 0.75;
    const required = points >= 18 || (points >= 14 && Number(text.fontWeight) >= 700) ? 3 : 4.5;
    if (ratio < required) failures.push({ label, ratio, required });
    count += 1;
    minimum = Math.min(minimum, ratio);
  }
  const text = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = text.nextNode(); node; node = text.nextNode()) {
    if (node.textContent.trim()) check(node.parentElement, node.textContent.trim().slice(0, 64));
  }
  for (const field of root.querySelectorAll('input, textarea, select')) {
    if (field.matches('input[type=checkbox], input[type=radio], input[type=hidden]')) continue;
    if (field.value) check(field, field.id || field.tagName);
    else if (field.placeholder) check(field, field.placeholder, true);
  }
  return { count, minimum, failures };
}

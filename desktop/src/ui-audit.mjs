import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';

export const viewports = [
  [2560,1440], [1920,1080], [1440,900], [1280,800], [1024,768], [390,844],
].map(([width,height]) => ({ width,height }));

function layoutAudit() {
  const rect = (selector) => document.querySelector(selector).getBoundingClientRect();
  const near = (a, b) => Math.abs(a - b) <= 1;
  const bad = [];
  const width = document.documentElement.clientWidth;
  if (document.documentElement.scrollWidth > width) bad.push('page overflow');
  const buttons = [...document.querySelectorAll('button, input:not([type=hidden]), select, summary, [role=separator]')]
    .filter((node) => node.offsetWidth && !node.closest('.xterm'));
  for (const node of buttons) {
    const box = node.getBoundingClientRect();
    const id = node.id || node.textContent.trim().slice(0,32);
    if (box.left < -1 || box.right > width + 1) bad.push('outside: ' + id);
    if (node.scrollWidth > node.clientWidth + 1 && getComputedStyle(node).textOverflow !== 'ellipsis') bad.push('clipped: ' + id);
  }
  const header = buttons.filter((node) => node.closest('.topbar') && !node.closest('.status-pills'));
  for (const [i,node] of header.entries()) for (const sibling of header.slice(i+1)) {
    const a = node.getBoundingClientRect(), b = sibling.getBoundingClientRect();
    if (Math.min(a.right,b.right)-Math.max(a.left,b.left)>1 && Math.min(a.bottom,b.bottom)-Math.max(a.top,b.top)>1) bad.push('header overlap: ' + node.textContent + '/' + sibling.textContent);
  }
  const lightness = (css) => css.match(/\d+/g).slice(0,3).reduce((sum,raw,i) => {
    const v = Number(raw)/255;
    return sum + [.2126,.7152,.0722][i] * (v <= .04045 ? v/12.92 : ((v+.055)/1.055)**2.4);
  },0);
  for (const divider of document.querySelectorAll('.pane-divider')) {
    if (!divider.offsetWidth) continue;
    const edge = lightness(getComputedStyle(divider,'::before').backgroundColor);
    const ground = lightness(getComputedStyle(divider.parentElement).backgroundColor);
    if ((Math.max(edge,ground)+.05)/(Math.min(edge,ground)+.05) < 3) bad.push('divider edge contrast');
  }
  const sources = [...document.querySelectorAll('.source')];
  const wires = [...document.querySelectorAll('.wires i')];
  if (sources[0]?.offsetWidth) {
    for (const [i,node] of sources.entries()) {
      const a = node.getBoundingClientRect(), b = wires[i].getBoundingClientRect();
      if (!near(a.y+a.height/2,b.y+b.height/2) || !near(a.right,b.left)) bad.push('disconnected wire');
    }
    const a = rect('.wires'), b = rect('.task-node'), network = rect('.network');
    if (!near(a.y+a.height/2,b.y+b.height/2) || a.right > b.left + 1 || b.right > network.right) bad.push('task connector clipped');
  }
  return { checked:buttons.length, bad };
}

async function contrastAt(page, locator, mode) {
  await locator.scrollIntoViewIfNeeded();
  const box = await locator.boundingBox();
  // Capture only the top edge midpoint; avoid rounded corners, labels and icons.
  const clip = { x:Math.round(box.x+box.width/2), y:Math.max(0,Math.round(box.y)-7), width:1, height:15 };
  const png = (await page.screenshot({ clip, scale:'css' })).toString('base64');
  return locator.evaluate(async (node, { mode,png,offset }) => {
    const cv = document.createElement('canvas');
    cv.width = 1; cv.height = 15;
    const ctx = cv.getContext('2d', { willReadFrequently:true });
    const image = new Image();
    image.src = 'data:image/png;base64,' + png;
    await image.decode();
    ctx.drawImage(image,0,0);
    const rgb = (y) => [...ctx.getImageData(0,y,1,1).data].slice(0,3);
    const luma = (channels) => channels.reduce((sum,c,i) => {
      c /= 255;
      return sum + [0.2126,0.7152,0.0722][i] * (c <= .04045 ? c/12.92 : ((c+.055)/1.055)**2.4);
    }, 0);
    const ratio = (p,q) => (Math.max(luma(p),luma(q))+.05)/(Math.min(luma(p),luma(q))+.05);
    const outside = rgb(Math.max(0,offset-7));
    const inside = rgb(offset+5);
    const edge = rgb(mode === 'focus' ? offset-4 : offset);
    const style = getComputedStyle(node);
    const cssColor = (color) => color.match(/[\d.]+/g).slice(0,3).map(Number);
    return {
      pixels:{ outside,edge,inside }, control:Math.min(ratio(edge,outside),ratio(edge,inside)),
      text:ratio(cssColor(style.color),inside),
    };
  },{ mode,png,offset:Math.round(box.y)-clip.y });
}

export async function auditDesktop(page, viewport) {
  const settings = page.locator('#settings');
  const stop = page.locator('#stop-all');
  await page.locator('#git-diff [data-line]').first().waitFor();
  const { checked,bad } = await page.evaluate(layoutAudit);
  assert.deepEqual(bad,[],JSON.stringify(viewport));
  const { count,minimum,failures } = await page.evaluate(documentContrast);
  assert(count > 30 && minimum >= 4.5 && failures.length === 0,JSON.stringify(failures));
  const states = { normal:await contrastAt(page,settings,'normal') };
  await settings.hover();
  states.hover = await contrastAt(page,settings,'hover');
  await page.mouse.move(0,0);
  await page.locator('#net-control').focus();
  await page.keyboard.press('Tab');
  assert(await settings.evaluate((node) => node.matches(':focus-visible')));
  states.focus = await contrastAt(page,settings,'focus');
  await settings.evaluate((node) => node.blur());
  await page.locator('#update').waitFor();
  states.goldPill = await contrastAt(page,page.locator('#update'),'gold');
  states.gold = await contrastAt(page,page.locator('#local-cards .gold-card').first(),'gold');
  states.coral = await contrastAt(page,stop,'coral');
  // Deliberately expose the existing disabled state regardless of which fixture PTY was selected.
  await stop.evaluate((node) => { node.disabled = true; });
  states.disabled = await contrastAt(page,stop,'disabled');
  for (const [state,sample] of Object.entries(states)) {
    assert(sample.control >= 3 && sample.text >= 4.5,JSON.stringify({ viewport,state,sample }));
  }
  const divider = page.getByRole('separator', { name:'工作区宽度' });
  if (viewport.width > 760) {
    const rail = page.locator('#workbench-rail');
    const defaultWidth = (await rail.boundingBox()).width;
    await divider.focus();
    await page.keyboard.press('End');
    assert((await rail.boundingBox()).width > defaultWidth);
    await page.keyboard.press('Shift+ArrowLeft');
    assert.equal(await divider.getAttribute('aria-valuenow'),'27');
    const box = await divider.boundingBox();
    const x = box.x+4, y = 120;
    await page.mouse.move(x,y);
    await page.mouse.down();
    await page.mouse.move(x-22,y,{ steps:4 });
    await page.mouse.up();
    assert(Number(await divider.getAttribute('aria-valuenow')) < 27);
    const dragged = (await rail.boundingBox()).width;
    assert.deepEqual((await page.evaluate(layoutAudit)).bad,[]);
    await page.reload();
    assert.equal((await rail.boundingBox()).width,dragged);
    await divider.dblclick({ position:{ x:3,y:52 } });
    assert.equal((await rail.boundingBox()).width,defaultWidth);
  } else assert.equal(await divider.count(),0);
  assert.equal(await settings.evaluate((node) => getComputedStyle(node).transitionDuration),'0s');
  return { ...viewport, buttons:checked, textNodes:count, minimum, states };
}

import assert from 'node:assert/strict';

// Injected only in disposable Chromium contexts, before local app scripts run.
export function watchUiBoundaries() {
  const dom = [], csp = [];
  Object.defineProperty(window,'pecanUiBoundary',{ value:{ dom,csp } });
  window.addEventListener('securitypolicyviolation',(event) => csp.push(event.violatedDirective));
  const stop = (key) => {
    dom.push(key);
    throw Error('Unexpected string-to-DOM write');
  };
  for (const [host,key] of [
    [Element.prototype,'inner'+'HTML'], [Element.prototype,'outer'+'HTML'], [ShadowRoot.prototype,'inner'+'HTML'],
    [Element.prototype,'insertAdjacent'+'HTML'], [Document.prototype,'write'], [Document.prototype,'writeln'],
  ]) {
    const old = Object.getOwnPropertyDescriptor(host,key);
    if (!old) continue;
    const guarded = old.set ? { ...old,set:() => stop(key) } : { ...old,value:() => stop(key) };
    Object.defineProperty(host,key,guarded);
  }
}

export async function assertBoundary(page) {
  const result = await page.evaluate(() => window.pecanUiBoundary);
  assert.deepEqual(result,{ dom:[],csp:[] });
}

export async function auditA11y(page) {
  const session = await page.context().newCDPSession(page);
  const roles = new Set(['button','link','textbox','searchbox','combobox','spinbutton','checkbox','tab','separator','dialog','listbox','option']);
  try {
    const { nodes } = await session.send('Accessibility.getFullAXTree');
    const controls = nodes.filter((node) => !node.ignored && roles.has(node.role?.value));
    const missing = controls.filter((node) => !String(node.name?.value ?? '').trim());
    const links = await page.evaluate(() => {
      const roots = [document];
      const bad = [];
      for (const root of roots) {
        for (const host of root.querySelectorAll('*')) if (host.shadowRoot) roots.push(host.shadowRoot);
        for (const node of root.querySelectorAll('[aria-controls],[aria-describedby],[aria-labelledby],[aria-activedescendant]')) {
          if (!node.getClientRects().length) continue;
          for (const attr of ['aria-controls','aria-describedby','aria-labelledby','aria-activedescendant']) {
            for (const id of (node.getAttribute(attr) || '').split(/\s+/)) if (id && !root.getElementById(id)) bad.push(id);
          }
        }
      }
      return bad;
    });
    assert.deepEqual(missing.map((node) => ({ role:node.role.value, id:node.backendDOMNodeId })),[]);
    assert.deepEqual(links,[]);
    return { axNodes:nodes.length, controls:controls.length, violations:0 };
  } finally { await session.detach(); }
}

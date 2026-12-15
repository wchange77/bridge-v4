'use strict';
(async () => {
  const el = id => document.getElementById(id);
  const input = el('wnk-root'), status = el('status'), save = el('save-btn');
  const read = async () => {
    const response = await fetch('/kv');
    if (!response.ok) throw Error();
    const kv = await response.json();
    if (!kv || typeof kv !== 'object' || Array.isArray(kv)) throw Error();
    return kv;
  };
  const reflect = root => {
    el('mode').textContent = root ? '诊断工具 · 本机开发版' : '诊断工具 · 内置版本';
    el('manual').checked = Boolean(root);
    el('builtin').checked = !root;
    el('location').hidden = !root;
    input.value = root || '';
  };
  try {
    const kv = await read();
    reflect(typeof kv.wnkRoot === 'string' ? kv.wnkRoot : '');
    save.disabled = false;
  } catch {
    el('mode').textContent = '暂时无法读取设置';
    status.textContent = '请重新打开插件，现有设置未改动。';
    return;
  }
  const edit = () => {
    el('location').hidden = !el('manual').checked;
    status.textContent = '尚未保存';
  };
  el('builtin').onchange = el('manual').onchange = input.oninput = edit;
  save.onclick = async () => {
    const root = el('manual').checked ? input.value.trim() : '';
    if (el('manual').checked && (!/^(?:[A-Za-z]:[\\/]|\/(?!\/))/.test(root) || /[\r\n\0]/.test(root))) {
      status.textContent = '请填写这台设备上的完整目录，或选择内置版本。';
      input.focus();
      return;
    }
    save.disabled = true;
    try {
      const kv = await read();
      const res = await fetch('/kv', {method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify({...kv,wnkRoot:root})});
      if (!res.ok) throw Error();
      reflect(root);
      status.textContent = '已保存，下次诊断时生效。';
    } catch {
      status.textContent = '保存失败，请稍后重试。';
    } finally {
      save.disabled = false;
    }
  };
})();

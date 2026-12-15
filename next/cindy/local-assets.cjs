
'use strict';
const fs = require('node:fs');
const path = require('node:path');

// These are the pinned client's static templates. None of the replacements
// run on user messages, provider names, invitation values or network data.
function invitation(source) {
  const download = source.match(/<a id="download" href="[^"]+" rel="noreferrer">Download Cindy<\/a>/)?.[0];
  const automatic = "try { location.href = el('open').href; } catch { /* The user can retry with the button. */ }";
  const region = source.match(/el\('download'\)\.href = [^\r\n;]+;/)?.[0];
  if (![download,automatic,region].every(value => value && source.split(value).length===2)) {
    throw Error('Unexpected invitation template, check the pinned source');
  }
  return source.replace(download,'<span id="download" hidden></span>')
    .replace(automatic,'// Open the verified invitation only on a user click.')
    .replace(region,"el('download').hidden = true;")
    .replaceAll('Opening Cindy','Open crush').replaceAll('Cindy','crush');
}

function localAssets(base) {
  const src = path.join(base,'apps/desktop/src');
  const sharing = path.join(base,'packages/device-link-sharing/src');
  const portrait = fs.readFileSync(path.join(src,'renderer/assets/bot-presets/crush.png')).toString('base64');
  const files = new Map([
    [path.join(src,'main/maker-ipc/helpKnowledge.generated.ts'),()=>
      'export const HELP_KNOWLEDGE='+JSON.stringify(require('./local-help.cjs'))+';'],
    [path.join(src,'main/assets/loginCallbackAssets.ts'),()=>
      'const avatar="data:image/png;base64,'+portrait+'";'+
      'export const LOGIN_CALLBACK_CHIBI={success:avatar,failure:avatar,neutral:avatar};'],
    [path.join(sharing,'invitationMark.ts'),()=>
      'export const invitationBrandMark=Buffer.from("'+portrait+'","base64");'],
    ...['publicTaskPage.ts','publicProviderPage.ts'].map(name=>[
      path.join(sharing,name),file=>invitation(fs.readFileSync(file,'utf8')),
    ]),
  ]);
  return {
    name:'crush-local-assets',enforce:'pre',
    // A shared dependency store can otherwise resolve to another checkout.
    resolveId(specifier) {
      return specifier==='@cindy/device-link-sharing/pages' ? path.join(sharing,'pages.ts') : null;
    },
    load(id) {
      const file=path.normalize(id);
      const render=files.get(file);
      if (!render) return null;
      return render(file);
    },
  };
}
module.exports = {localAssets,invitation};

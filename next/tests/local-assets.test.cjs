
'use strict';
const assert=require('node:assert/strict');
const test=require('node:test');
const vm=require('node:vm');
const fs=require('node:fs');
const path=require('node:path');
const {localAssets,invitation}=require('../cindy/local-assets.cjs');

const base=fs.realpathSync(process.env.CINDY_SOURCE || path.resolve(__dirname,'../.work/cindy'));
const plugin=localAssets(base);
const sharing=path.dirname(plugin.resolveId('@cindy/device-link-sharing/pages'));

test('the local help keeps the topic IDs without promoting upstream accounts',()=>{
  const help=require('../cindy/local-help.cjs');
  const old=fs.readFileSync(path.join(base,'apps/desktop/src/main/maker-ipc/helpKnowledge.generated.ts'),'utf8');
  const ids=[...old.matchAll(/^    id: "([^"]+)"/gm)].map(m=>m[1]).sort();
  assert.deepEqual(help.map(t=>t.id).sort(),ids);
  assert(help.every(t=>t.title&&t.summary&&t.content&&!/Cindy|https?:/i.test(t.content)));
  assert(help.find(x=>x.id==='shared-tasks').content.includes('不会自动共享'));
});

test('limits overrides to the pinned static assets',()=>{
  assert.equal(plugin.load(path.join(base,'other/publicTaskPage.ts')),null);
  assert.equal(plugin.resolveId('@cindy/device-link-sharing'),null);
  assert.throws(()=>invitation('unexpected input'),/Unexpected invitation/);
  const avatar=fs.readFileSync(path.resolve(__dirname,'../assets/crush.png')).toString('base64');
  assert(plugin.load(path.join(sharing,'invitationMark.ts')).includes(avatar));
  assert(plugin.load(path.join(base,'apps/desktop/src/main/assets/loginCallbackAssets.ts')).includes(avatar));
});

for (const [fileName,kind] of [['publicTaskPage.ts','shared-task'],['publicProviderPage.ts','provider-share']]) {
  test(kind+' retains explicit open and copy and rejects an invalid invitation',async()=>{
    const text=plugin.load(path.join(sharing,fileName));
    assert(!text.includes('Cindy'));
    assert(!text.includes('location.href ='));
    assert(!text.includes('href="https:'));
    const start=text.indexOf('String.raw'+String.fromCharCode(96));
    assert(start>=0);
    const code=text.slice(start+11,text.lastIndexOf(String.fromCharCode(96)));
    for (const valid of [false,true]){
      const fields=new Map();
      const get=id=>{
        if(!fields.has(id))fields.set(id,{hidden:true,addEventListener(k,fn){this[k]=fn;}});
        return fields.get(id);
      };
      const href='http://localhost/'+kind+'/join#'+(valid?'a'.repeat(43):'invalid');
      const doc={documentElement:{},getElementById:get};
      const clipboard=[];
      const sandbox={URL,document:doc,location:{href},navigator:{
        language:'zh-CN',languages:['zh-CN'],userAgent:'Desktop',platform:'Linux',maxTouchPoints:0,
        clipboard:{writeText:async v=>clipboard.push(v)},
      },setTimeout:fn=>fn()};
      vm.runInNewContext(code,sandbox,{timeout:800});
      assert.equal(sandbox.location.href,href);
      assert.equal(get('download').href,undefined);
      assert(!doc.title.includes('Cindy'));
      assert.equal(get('actions').hidden,!valid);
      if(valid){
        assert(get('open').href.includes('/'+kind+'/join'));
        assert.deepEqual(clipboard,[]);
        await get('copy').click();
        assert.deepEqual(clipboard,[href]);
      }else{
        assert.equal(get('open').href,undefined);
        assert.equal(get('copy').click,undefined);
      }
    }
  });
}

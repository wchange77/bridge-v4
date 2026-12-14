const assert=require("node:assert/strict");
const {test}=require("node:test");
const fs=require("node:fs");
const os=require("node:os");
const path=require("node:path");
const {createHost,manifest}=require("./fixture.cjs");
const example={source:"Gemini 网页",project:"示例",title:"归档演练",body:"Hello，第一行\n中文 100%_x"};
const all={source:"",query:"",offset:0};

test("only app tools and isolated library",()=>{
  assert.equal(manifest.library,true);
  for (const key of ["agent","node","network","deviceSync","sessionContext","eventSubscriptions"])assert.ok(!(key in manifest));
  for (const t of manifest.tools)assert.deepEqual(manifest.mcpApps.ui.tools[t.name].visibility,["app"]);
  assert.deepEqual(manifest.mcpApps.host.capabilities,["context"]);
});
test("persist, re-open, dedup, query across fields",async t=>{
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),"history-fixture-"));
  const file=path.join(dir,"fixture.sqlite");
  let host=createHost(file);
  t.after(()=>{host.close();fs.rmSync(dir,{recursive:true,force:true})});
  const r=await host.invoke("archive_save",example);
  assert.equal(r._meta.archive.duplicate,false);
  assert.equal(r.content.length,0);assert.equal(r.structuredContent,undefined);
  host.close();host=createHost(file);
  const r2=await host.invoke("archive_save",{...example,title:"改名",body:example.body.replace("\n","\r\n")});
  assert.equal(r2._meta.archive.duplicate,true);
  assert.equal(r2._meta.archive.item.title,example.title);
  for(const query of ["示例 %_x","HELLO 归档","中文", "Gemini"]){
    const reply=await host.invoke("archive_search",{...all,query});
    assert.equal(reply._meta.archive.items.length,1);
    assert.equal(reply._meta.archive.items[0].body,undefined);
  }
  assert.equal((await host.invoke("archive_read",{id:r._meta.archive.item.id}))._meta.archive.item.body,example.body);
  assert.equal((await host.invoke("archive_search",{...all,query:"' OR 1=1 --"}))._meta.archive.items.length,0);
  assert.equal((await host.invoke("archive_search",{...all,source:"Codex"}))._meta.archive.items.length,0);
  assert.equal((await host.invoke("archive_save",{...example,project:"另一个项目"}))._meta.archive.duplicate,false);
});
test("replayed saves are idempotent, pages contain no repeats",async t=>{
  const h=createHost();t.after(()=>h.close());
  const results=await Promise.all(Array.from({length:5},()=>h.invoke("archive_save",example)));
  assert.equal(results.filter(r=>!r._meta.archive.duplicate).length,1);
  for(let i=0;i<20;i++)await h.invoke("archive_save",{...example,body:"摘录 "+i});
  const first=(await h.invoke("archive_search",all))._meta.archive;
  const second=(await h.invoke("archive_search",{...all,offset:20}))._meta.archive;
  assert.equal(first.more,true);assert.equal(second.more,false);
  assert.equal(new Set([...first.items,...second.items].map(x=>x.id)).size,21);
});
test("reject malformed, oversized, and unavailable stores",async t=>{
  const h=createHost();t.after(()=>h.close());
  for(const invalid of [{source:"%unknown"},{project:"\0"},{body:"  "},{body:"x".repeat(60001)},{title:5}]){
    assert.equal((await h.invoke("archive_save",{...example,...invalid})).isError,true);
  }
  assert.equal((await h.invoke("archive_read",{id:"1"})).isError,true);
  assert.equal((await h.invoke("archive_search",{...all,offset:-1})).isError,true);
  h.setOffline(true);
  assert.equal((await h.invoke("archive_search",all)).isError,true);
  assert.equal((await h.invoke("archive_save",example)).isError,true);
  h.setOffline(false);
  assert.equal((await h.invoke("archive_search",all))._meta.archive.items.length,0);
});

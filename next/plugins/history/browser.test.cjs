const {chromium}=require("playwright");
const path=require("node:path"),fs=require("node:fs");
const assert=require("node:assert/strict");
const {createHost,dir}=require("./fixture.cjs");

(async()=>{
 const browser=await chromium.launch({headless:true, executablePath:process.env.CHROMIUM_PATH});
 const host=createHost();
 try{
  const page=await browser.newPage({viewport:{width:360,height:770}});
  const errors=[];let saves=0;
  page.on("pageerror",e=>errors.push(e.message));
  page.setDefaultTimeout(3500);
  await page.exposeFunction("callHost",async({name,arguments:args})=>{
    if(name==="archive_save")saves++;
    return host.invoke(name,args);
  });
  const source=fs.readFileSync(path.join(dir,"ui/history.html"),"utf8");
  const mock='class App{connect(){return Promise.resolve()} getHostContext(){return {cindy:window.fixture}} callServerTool(msg){return window.callHost(msg)}}';
  await page.route("**/*",route=>{
    if(route.request().url()!=="https://fixture.invalid/page")return route.abort();
    return route.fulfill({contentType:"text/html",body:source.replace('import { App } from "@modelcontextprotocol/ext-apps";',mock)});
  });
  await page.addInitScript(()=>{window.fixture={source:{viewId:"capture",sessionId:"synthetic"},selection:"合成选区 <img src=x> 不运行"}});
  await page.goto("https://fixture.invalid/page");
  await page.waitForSelector("#editor:visible");
  assert.equal(saves,0);assert.equal(await page.inputValue("#body"),"合成选区 <img src=x> 不运行");
  await page.fill("#title","测试摘录");
  await page.fill("#project","合成项目");
  await page.click("#save");await page.waitForSelector("#detail:visible");
  assert.equal(await page.locator("#bodyDisplay img").count(),0);
  assert.equal(saves,1);await page.click("#back");
  await page.waitForSelector(".record");assert.equal(await page.locator(".record").count(),1);
  await page.fill("#query","不存在");await page.waitForSelector("#empty:visible");
  await page.fill("#query","摘录");await page.waitForSelector(".record");
  await page.click("#add");await page.selectOption("#origin","Gemini 网页");await page.fill("#body","手动粘贴的整段对话");
  host.setOffline(true);await page.click("#save");await page.waitForSelector("#status.bad");
  assert.equal(await page.inputValue("#body"),"手动粘贴的整段对话");
  host.setOffline(false);await page.click("#save");await page.waitForSelector("#detail:visible");await page.click("#back");
  await page.selectOption("#sourceFilter","Gemini 网页");
  await page.waitForFunction(()=>document.querySelectorAll(".record").length===1);
  assert.match(await page.locator(".record").innerText(),/Gemini 网页/);
  await page.selectOption("#sourceFilter","");
  await page.waitForFunction(()=>document.querySelectorAll(".record").length===2);
  for (const w of [280,360,900]){
    await page.setViewportSize({width:w,height:720});
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  }
  assert.deepEqual(errors,[]);
  console.log("Browser fixture passed: selection, manual confirmation, search, XSS-safe display, paste, offline retry, filter, layout");
 }finally{await browser.close();host.close()}
})().catch(e=>{ console.error(e);process.exitCode=1; });

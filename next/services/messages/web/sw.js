'use strict';
// Keep only this fixed offline notice. Never cache an application page or a server response.
const entry=new URL('/phone/',self.location.origin).href;
const notice=`<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark"><title>Crush · 连接中断</title>
<style>*{box-sizing:border-box}body{font:16px/1.6 system-ui,sans-serif;margin:0;background:#f3f6f6;color:#192e38}main{max-width:27rem;margin:14vh auto;padding:1.6rem}strong{color:#00685d}h1{font-size:1.55rem;line-height:1.35;margin:1.4rem 0 .6rem}p{margin:0 0 1.5rem;color:#506673}a{display:inline-block;background:#00685d;color:#fff;font-weight:600;text-decoration:none;padding:.72rem 1.4rem;border-radius:.7rem}@media(prefers-color-scheme:dark){body{background:#11191e;color:#edf4f4}p{color:#b5c6cc}strong{color:#6fd9c3}a{background:#6fd9c3;color:#11191e}}</style></head>
<body><main id="offline"><strong>Crush · 共享对话</strong>
<h1>暂时无法连接舰桥</h1>
<p>请检查网络和发起设备上的消息服务。重新连接后会先核对授权和回执，不会自动发送消息。</p>
<a href="/phone/">重新连接</a></main></body></html>`;
self.addEventListener('activate',event=>event.waitUntil(self.clients.claim()));
self.addEventListener('fetch',event=>{
  const r=event.request;
  if(r.method!=='GET'||r.mode!=='navigate'||r.url!==entry)return;
  event.respondWith(fetch(r).catch(()=>new Response(notice,{status:503,headers:{
    'Content-Type':'text/html; charset=utf-8',
    'Cache-Control':'private, no-store',
    'Content-Security-Policy':"default-src 'none'; style-src 'sha256-UBX2O3mSehZ2qr9hjmU2Tj8nSRi/qZU+WDmiX8fEdpg='; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    'Referrer-Policy':'no-referrer',
    'X-Content-Type-Options':'nosniff',
  }})));
});

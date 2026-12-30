'use strict';
// Pairing, library responses, artwork and media are never handled here.
const prefix='aes-companion-shell-';
const cacheName=prefix+'__AES_VERSION__';
const shell=['/','/manifest.webmanifest','/icon-192.png','/icon.png','/apple-touch-icon.png'];

self.addEventListener('install',event=>event.waitUntil((async()=>{
  const cache=await caches.open(cacheName);
  await cache.addAll(shell.map(path=>new Request(path,{cache:'reload',credentials:'omit',redirect:'error'})));
  await self.skipWaiting();
})()));

self.addEventListener('activate',event=>event.waitUntil((async()=>{
  const old=(await caches.keys()).filter(key=>key.startsWith(prefix)&&key!==cacheName);
  await Promise.all(old.map(key=>caches.delete(key)));
  await self.clients.claim();
})()));

async function openShell(request,path){
  // Fetch the latest UI when AES is running. On a sleeping or unreachable
  // PC let the cached page start its existing reconnect loop promptly.
  const controller=new AbortController();
  const timer=setTimeout(()=>controller.abort(),3500);
  try{
    return await fetch(request,{signal:controller.signal});
  }catch(error){
    const cached=await caches.match(path,{cacheName});
    if(cached)return cached;
    throw error;
  }finally{clearTimeout(timer)}
}
self.addEventListener('fetch',event=>{
  const request=event.request;
  if(request.method!=='GET'||request.headers.has('authorization')||request.headers.has('range'))return;
  const url=new URL(request.url);
  if(url.origin!==self.location.origin||url.search||!shell.includes(url.pathname))return;
  event.respondWith(openShell(request,url.pathname));
});

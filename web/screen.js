'use strict';
// An installed fullscreen app has no browser chrome to toggle. Only a
// user gesture can enter browser fullscreen on an ordinary local URL.
const immersiveLaunch=!!navigator.standalone||!!window.matchMedia?.('(display-mode: standalone)').matches||
  (!!window.matchMedia?.('(display-mode: fullscreen)').matches&&!document.fullscreenElement);
const canGoFull=!!document.fullscreenEnabled&&!immersiveLaunch;
function paintFullscreen(button){
  if(!canGoFull){button.hidden=true;return}
  const active=!!document.fullscreenElement;
  const path=active?'M3 9h6V3m6 0v6h6m0 6h-6v6m-6 0v-6H3':'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6';
  button.setAttribute('aria-label',active?'Exit full screen':'Full screen');
  button.innerHTML='<svg aria-hidden="true" viewBox="0 0 24 24"><path d="'+path+'"/></svg>';
}
async function toggleFullscreen(){
  try{
    if(document.fullscreenElement)await document.exitFullscreen();
    else await document.documentElement.requestFullscreen({navigationUI:'hide'});
  }catch{
    library.notify('Full screen is unavailable in this browser.');
  }
}
let landscapeRequested=false;
function syncGameOrientation(){
  const landscape=(immersiveLaunch||!!document.fullscreenElement)&&library.streaming();
  if(landscape===landscapeRequested)return;
  landscapeRequested=landscape;
  try{
    if(landscape)screen.orientation?.lock?.('landscape').catch(()=>{});
    else screen.orientation?.unlock?.();
  }catch{}
}
document.addEventListener('fullscreenchange',()=>{
  document.querySelectorAll('button.full').forEach(paintFullscreen);
  syncGameOrientation();
});

// A single foreground session spans track changes, menus and host updates.
const keepScreenAwake=(()=>{
  let session;
  async function requestLock(signal){
    try{
      const lock=await navigator.wakeLock.request('screen');
      // Playback can end while the browser is still deciding.
      if(signal.aborted){await lock.release();return}
      const retry=()=>{
        // The browser can release a lock without a visibility change. The
        // next AES status update can then request it again.
        if(!signal.aborted)session=null;
      };
      if(lock.released){retry();return}
      lock.addEventListener('release',retry,{once:true});
      signal.addEventListener('abort',()=>lock.release().catch(()=>{}),{once:true});
    }catch{
      // Respect power and permission restrictions. Only retry on interaction
      // or a new playback session, never on every host status packet.
      if(!signal.aborted)document.addEventListener('pointerdown',()=>requestLock(signal),{once:true,signal});
    }
  }

  // Local HTTP lacks the Screen Wake Lock API. Android browsers can keep
  // the display on for a playing video MediaStream. Generate it locally,
  // independent of the game decoder, sound output and WebRTC connection.
  function playLocalStream(signal){
    const canvas=document.createElement('canvas');
    if(!canvas.captureStream)return;
    canvas.width=canvas.height=2;
    const ctx=canvas.getContext('2d');
    if(!ctx)return;
    const player=document.createElement('video');
    player.muted=true;
    player.playsInline=true;
    player.disablePictureInPicture=true;
    player.disableRemotePlayback=true;
    player.setAttribute('aria-hidden','true');
    player.style.cssText='position:fixed;inset:0;opacity:0;pointer-events:none';
    const stream=canvas.captureStream(1);
    let tick=0;
    function draw(){
      ctx.fillStyle=++tick%2?'#000':'#111';
      ctx.fillRect(0,0,2,2);
    }
    const timer=setInterval(draw,1000);
    signal.addEventListener('abort',()=>{
      clearInterval(timer);
      player.pause();
      player.srcObject=null;
      stream.getTracks().forEach(track=>track.stop());
      player.remove();
    },{once:true});
    document.body.append(player);
    player.srcObject=stream;
    draw();
    function retryOnTap(){
      if(!signal.aborted)document.addEventListener('pointerdown',start,{once:true,signal});
    }
    function start(){player.play().catch(retryOnTap)}
    player.addEventListener('pause',retryOnTap,{signal});
    start();
  }

  return wanted=>{
    if(!wanted||document.hidden){
      session?.abort();
      session=null;
    }else if(!session){
      session=new AbortController();
      if(navigator.wakeLock?.request)requestLock(session.signal);
      else {
        try{playLocalStream(session.signal)}catch{session.abort()}
      }
    }
  };
})();

'use strict';
const $=q=>document.querySelector(q);
const root=$('#oxide-link'), video=$('video'), play=$('#play'), pad=$('.pad');
const held=new Map(), axes=new Int8Array(4);
let media;
const buttons={SELECT:0,START:3,Up:4,Right:5,Down:6,Left:7,L2:8,R2:9,L1:10,R1:11,Y:12,B:13,A:14,X:15};
const fragment=new URLSearchParams(location.hash.slice(1));
let token=fragment.get('pair'),ticket=fragment.get('move'),checkedHome=false;
history.replaceState(null,'',location.pathname);
const retry=$('#retry'), leave=$('#leave'), forget=$('#forget');
let saved=null;
try{saved=JSON.parse(localStorage.getItem('aes-phone'))}catch{}
let pc,dc,sequence=0,live=false,playing=false,closed=true,heartbeat,stats,ready=false;
let reconnect,deadline,generation=0,resumable=false,lastSeen=0,stored=true;
let ctl,visibleSince=0,playbackId=0,recoverAfter=0;
let sleeping=document.hidden,busyRetries=0;
function reportVisibility(){
  // The pad channel is unordered and can drop a single transition.
  if(!command('background','',Number(sleeping))&&dc?.readyState==='open'){
    try{dc.send(sleeping?'away':'idr')}catch{}
  }
}
const sound=$('#sound'),unlock=$('#enable-sound');
function command(op,id='',value=0){
  if(ctl?.readyState!=='open'||ctl.bufferedAmount>16384)return false;
  try{ctl.send(JSON.stringify({op,id,value}));return true}catch{return false}
}
function enableAudio(){
  if(!sound.srcObject||!sound.paused)return;
  const stamp=generation;
  sound.play().catch(e=>{if(stamp===generation&&e.name==='NotAllowedError'&&library.wantsSound())unlock.hidden=false});
}
function syncScreen(){
  // WebRTC keeps its audio track open even when the host pauses a song.
  const listening=library.wantsSound()&&!sound.muted&&!sound.paused&&sound.readyState>=2;
  keepScreenAwake(ready&&!closed&&!sleeping&&(library.streaming()||listening));
}
sound.onplaying=()=>{unlock.hidden=true;send();syncScreen()};
sound.onpause=sound.onended=sound.onvolumechange=syncScreen;
unlock.onclick=enableAudio;
function message(title,detail,action=false){
  library.hide();$('.wait').style.visibility='';unlock.hidden=true;root.classList.add('waiting');$('#headline').textContent=title;$('#message').textContent=detail;play.hidden=!action;
  retry.hidden=!closed||!saved;
  forget.hidden=!closed||!saved;
  leave.hidden=closed||!saved;
  $('.device').textContent=saved?(stored?'Paired · '+saved.id+(immersiveLaunch?'':'   /   Bookmark this page to return'):'Browser storage unavailable. Keep this tab open.'):'';
  if(location.protocol==='https:')companionApp.show(closed&&!saved,title);
}
function rememberPhone(result){
  saved=result;
  try{localStorage.setItem('aes-phone',JSON.stringify(saved))}catch{stored=false}
}
// Like AruanREC, keep the numeric address on phones without local name
// resolution. Only move after a second request reaches the same AES.
async function useLocalName(current){
  if(location.protocol==='https:'||checkedHome||location.hostname.endsWith('.local')||!stored||
     immersiveLaunch||matchMedia('(display-mode: standalone)').matches||navigator.standalone)return false;
  const controller=new AbortController();
  const timer=setTimeout(()=>controller.abort(),3000);
  try{
    const reply=await post('/home',saved.key,{},3000);
    if(!reply.ok)return false;
    const {name,id,ticket}=await reply.json();
    checkedHome=true;
    if(!name||!id||!ticket||current!==generation)return false;
    const home='http://'+name;
    const probe=await fetch(home+'/hello',{cache:'no-store',credentials:'omit',signal:controller.signal});
    if(!probe.ok||(await probe.json()).id!==id||current!==generation)return false;
    location.replace(home+'/#move='+ticket);
    return true;
  }catch{return false}
  finally{clearTimeout(timer)}
}
function clearSaved(){
  saved=null;
  try{localStorage.removeItem('aes-phone')}catch{}
}
function end(reason,automatic=false,detail=''){
  ++generation;
  clearTimeout(deadline);clearTimeout(reconnect);clearInterval(heartbeat);clearInterval(stats);
  library.reset(!!(saved&&automatic));
  syncGameOrientation();
  release();
  if(dc?.readyState==='open')try{dc.send('bye')}catch{}
  if(dc)dc.onclose=dc.onopen=dc.onmessage=null;
  if(pc){pc.onconnectionstatechange=pc.ontrack=null;pc.close()}
  ctl=dc=pc=null;
  sound.pause();sound.srcObject=null;
  video.pause();video.muted=true;video.srcObject=null;
  media=null;keepScreenAwake(false);
  ready=playing=live=false;closed=true;resumable=!!(saved&&automatic);
  message(reason,detail||(resumable?'Reconnecting to AES…':saved?'Your phone is still paired.':'Scan a new code from Remote Play in AES.'));
  if(resumable&&!sleeping&&!document.hidden)reconnect=setTimeout(()=>start(true),1500);
}
function post(path,key,body,timeout=16000){
  const controller=new AbortController();
  const timer=setTimeout(()=>controller.abort(),timeout);
  const headers={'Content-Type':'application/json'};
  if(key)headers.Authorization='Bearer '+key;
  return fetch(path,{method:'POST',headers,
    body:JSON.stringify(body),cache:'no-store',signal:controller.signal}).finally(()=>clearTimeout(timer));
}
retry.onclick=()=>start(false);
leave.onclick=()=>end('Disconnected');
forget.onclick=async()=>{
  if(!saved||!confirm('Forget this PC? Pairing again will require a new code.'))return;
  clearTimeout(reconnect);resumable=false;
  retry.disabled=forget.disabled=true;
  try{
    const response=await post('/forget',saved.key,{});
    if(!response.ok&&response.status!==401)throw Error();
    clearSaved();end('PC forgotten');
  }catch{message('Could not forget this PC','Open AES on this PC and try again, or remove the phone in Remote Play.')}
  finally{retry.disabled=forget.disabled=false}
};
function send(){
  if(dc?.readyState!=='open'||dc.bufferedAmount>1024)return;
  const packet=new DataView(new ArrayBuffer(11));
  let bits=0;for(const m of held.values())bits|=m;
  packet.setUint32(0,++sequence,true);
  packet.setUint16(4,bits,true);
  axes.forEach((value,i)=>packet.setInt8(6+i,value));
  const track=media?.getAudioTracks()[0];
  const audible=!sound.paused&&!sound.muted&&sound.readyState>=2&&track&&!track.muted&&track.readyState==='live';
  packet.setUint8(10,audible?(sleeping?3:1):0);
  try{dc.send(packet.buffer)}catch{}
}
function release(){
  held.clear();axes.fill(0);
  for(const b of pad.querySelectorAll('button')){
    b.classList.remove('down');
    const cap=b.querySelector('.cap');if(cap)cap.style.transform='';
  }
  send();
}
for(const button of pad.querySelectorAll('button')){
  const cap=button.querySelector('.cap'), offset=button.classList.contains('alt')?2:0;
  let id=null,previous=0;
  const reset=()=>{
    if(id===null)return;
    held.delete(id);id=null;
    button.classList.remove('down');
    if(cap){axes[offset]=axes[offset+1]=0;cap.style.transform=''}
    send();
  };
  function move(e){
    if(id!==e.pointerId||!cap)return;
    const r=button.getBoundingClientRect(),x=e.clientX-r.left-r.width/2,y=e.clientY-r.top-r.height/2;
    const length=Math.hypot(x,y),range=r.width*.25;
    const k=length<range*.1?0:1/Math.max(range,length);
    axes[offset]=Math.round(x*k*127);axes[offset+1]=Math.round(-y*k*127);
    cap.style.transform='translate('+x*k*range+'px,'+y*k*range+'px)';
    send();
  }
  button.onpointerdown=e=>{
    e.preventDefault();if(id!==null&&held.has(id))return;
    id=e.pointerId;button.setPointerCapture(id);button.classList.add('down');
    if(cap){
      const now=performance.now();held.set(id,previous&&now-previous<280?1<<(offset?2:1):0);previous=now;move(e);
    }else{
      const bit=buttons[button.getAttribute('aria-label')||button.textContent.trim()];
      if(bit!==undefined)held.set(id,1<<bit);
      send();
    }
  };
  button.onpointermove=move;
  button.onpointerup=button.onpointercancel=button.onlostpointercapture=e=>{if(id===e.pointerId)reset()};
}
document.oncontextmenu=e=>e.preventDefault();
function background(){
  if(sleeping)return;
  sleeping=true;
  clearTimeout(reconnect);
  release();
  reportVisibility();
  library.subscribe();
  keepScreenAwake(false);
}
function foreground(){
  if(document.hidden)return;
  const waking=sleeping;
  sleeping=false;
  visibleSince=performance.now();
  if(closed){if(resumable)start(true);return}
  if(!ready)return;
  if(dc?.readyState!=='open'||ctl?.readyState==='closed'||['failed','closed'].includes(pc?.connectionState)){
    end('Reconnecting…',true);return;
  }
  if(waking)playbackId++;
  lastSeen=visibleSince;
  reportVisibility();
  library.subscribe();send();
  enableAudio();update();
}
document.addEventListener('visibilitychange',()=>document.hidden?background():foreground());
document.addEventListener('freeze',background);
document.addEventListener('resume',foreground);
window.addEventListener('online',foreground);
window.addEventListener('blur',release);
// Mobile browsers may cache the page on lock. Only explicit disconnect
// should send "bye". A true unload closes the WebRTC peer itself.
window.addEventListener('pagehide',background);
window.addEventListener('pageshow',e=>{if(e.persisted||sleeping)foreground()});
$('.toggle').onclick=()=>{
  release();pad.hidden=!pad.hidden;$('.toggle').setAttribute('aria-pressed',String(!pad.hidden));
};
$('.sound').onclick=()=>library.overlay('output');
$('.game-menu').onclick=()=>library.overlay('menu');
const full=$('.full');
paintFullscreen(full);
full.onclick=toggleFullscreen;
function update(){
  if(closed||!ready)return;
  syncScreen();
  if(!library.streaming()){
    if(playing){video.pause();release();playing=false}
    root.classList.add('waiting');
    $('.wait').style.visibility='hidden';
    library.show();
    return;
  }
  $('.wait').style.visibility='';
  root.classList.remove('waiting');
  if(!sleeping&&(!playing||video.paused))beginPlayback();
}
function beginPlayback(){
  if(!ready||!video.srcObject||sleeping)return;
  if(!playing){
    playing=true;playbackId++;
    if(dc.readyState==='open')dc.send('idr');
  }
  video.play().catch(()=>{});
}
function start(automatic){
  if(!closed)return;
  clearTimeout(reconnect);
  const current=++generation;
  closed=false;resumable=false;
  connect(current,automatic).catch(()=>{if(current===generation)end('AES unavailable',!!saved)});
}
async function connect(current,automatic){
  if(!window.RTCPeerConnection){end('WebRTC unavailable',false,'Open this page in a browser with WebRTC support.');return}
  if(ticket){
    const reply=await post('/claim',ticket,{},5000);
    if(current!==generation)return;
    ticket=null;
    if(reply.ok){
      const phone=await reply.json();
      if(current!==generation)return;
      rememberPhone(phone);
    }else if(!saved){
      end('Transfer expired',false,'Open the numeric address shown in AES to reconnect.');
      return;
    }
  }
  const appPin=location.protocol==='https:'?companionApp.takePin():null;
  if(!saved&&(appPin||token)){
    message('Waiting for approval','Choose Allow in AES on your PC.');
    const name=/iPhone/.test(navigator.userAgent)?'iPhone':/iPad/.test(navigator.userAgent)?'iPad':/Android/.test(navigator.userAgent)?'Android phone':'Web browser';
    const response=await post('/pair',appPin?null:token,appPin?{name:name+' app',pin:appPin}:{name},125000);
    if(current!==generation)return;
    if(!response.ok){end(response.status===401?'Incorrect pairing code':'Pairing expired or declined');return}
    const result=await response.json();
    if(current!==generation)return;
    rememberPhone(result);token=null;
  }
  if(!saved){end('Pair your phone');return}
  message(automatic?'Reconnecting…':'Connecting…','Starting Remote Play.');
  if(await useLocalName(current)||current!==generation)return;
  // A MediaStream that has ended can't reliably be reused on mobile.
  // Bind once per connection, regardless of which track arrives first.
  media=new MediaStream();
  const peer=pc=new RTCPeerConnection({iceServers:[],bundlePolicy:'max-bundle'});
  dc=pc.createDataChannel('pad',{ordered:false,maxRetransmits:0});
  ctl=pc.createDataChannel('control');
  ctl.onopen=()=>{if(current===generation){reportVisibility();library.subscribe()}};
  ctl.onclose=()=>{if(current===generation&&!closed)end('Remote disconnected',true)};
  dc.binaryType='arraybuffer';
  dc.onclose=()=>{if(current===generation)end('Disconnected',true)};
  pc.onconnectionstatechange=()=>{if(current===generation&&peer.connectionState==='failed')end('Connection lost',true)};
  pc.ontrack=({track,receiver})=>{
    if('jitterBufferTarget' in receiver)try{receiver.jitterBufferTarget=0}catch{}
    else if('playoutDelayHint' in receiver)try{receiver.playoutDelayHint=0}catch{}
    if(current!==generation)return;
    media.addTrack(track);
    if(track.kind==='audio'){
      sound.srcObject=new MediaStream([track]);
      track.onunmute=()=>{if(current===generation)enableAudio()};
      enableAudio();
    }else{
      video.srcObject=new MediaStream([track]);
      video.muted=true;
      if(ready)update();
    }
  };
  let receivedMeter=0,receivedState=0,progress=0,lastFrame=0,stalled=false,picture=false;
  // Sample presentation once per stats window. Never queue another
  // callback until a frame has actually reached the compositor.
  let presented=0,pending=false,presentationDelay;
  let measuredPlayback=-1,delaySum=0,emitted=0,behind=0;
  function watchPicture(){
    if(!video.requestVideoFrameCallback||pending)return;
    pending=true;
    const playback=playbackId;
    video.requestVideoFrameCallback((now,frame)=>{
      if(current!==generation)return;
      pending=false;presented++;
      if(playback===playbackId&&playing&&Number.isFinite(frame.receiveTime)){
        presentationDelay=now-frame.receiveTime;
      }
    });
  }
  dc.onmessage=({data})=>{
    if(current!==generation)return;
    lastSeen=performance.now();
    if(data instanceof ArrayBuffer){
      if(data.byteLength!==36)return;
      const seq=new DataView(data).getUint32(0,true);
      if(seq>receivedMeter){receivedMeter=seq;library.spectrum(new Uint8Array(data,4))}
      return;
    }
    const state=JSON.parse(data);
    if(state.seq<=receivedState)return;
    receivedState=state.seq;
    if(/^#[0-9a-f]{6}$/.test(state.accent)){
      root.style.setProperty('--ice',state.accent);
      document.documentElement.style.setProperty('--ice',state.accent);
      library.accent(state.accent);
    }
    if(state.live!==live){live=state.live;progress=performance.now();picture=stalled=false}
    if(state.state)library.sync(state.state);
    update();
  };
  dc.onopen=()=>{
    if(current!==generation)return;
    clearTimeout(deadline);lastSeen=performance.now();
    ready=true;busyRetries=0;
    if(sleeping)reportVisibility();
    update();send();watchPicture();heartbeat=setInterval(send,40);
    let count=0,time=0,packets=0,lost=0,dropped=0;
    stats=setInterval(async()=>{
      if(current!==generation||closed)return;
      if(sleeping||document.hidden){progress=lastSeen=performance.now();return}
      if(performance.now()-lastSeen>3500){end('Connection lost',true);return}
      if(!playing||!live){progress=performance.now();behind=0;return}
      if(measuredPlayback!==playbackId){
        measuredPlayback=playbackId;
        time=emitted=behind=0;presentationDelay=undefined;
        lastFrame=presented;progress=performance.now();picture=stalled=false;
      }
      const reports=await peer.getStats().catch(()=>null);
      if(!reports||generation!==current)return;
      let decoded,bufferDelay;
      reports.forEach(s=>{
        if(s.type!=='inbound-rtp'||(s.kind||s.mediaType)!=='video')return;
        decoded=s.framesDecoded;
        // Jitter stats are cumulative for the entire connection. Only count
        // samples emitted in this interval, never time spent browsing.
        if(Number.isFinite(s.jitterBufferDelay)&&s.jitterBufferEmittedCount){
          if(emitted&&s.jitterBufferEmittedCount>emitted){
            bufferDelay=1000*(s.jitterBufferDelay-delaySum)/(s.jitterBufferEmittedCount-emitted);
          }
          emitted=s.jitterBufferEmittedCount;delaySum=s.jitterBufferDelay;
        }
        if(decoded){
          const fps=s.framesPerSecond??(time?1000*(s.framesDecoded-count)/(s.timestamp-time):0);
          const received=s.packetsReceived||0,loss=s.packetsLost||0,skips=s.framesDropped||0;
          if(time&&dc.readyState==='open'&&((received-packets>40&&loss-lost>(received-packets)*.025)||skips-dropped>=4)){
            dc.send('slow');
          }
          packets=received;lost=loss;dropped=skips;
          count=s.framesDecoded;time=s.timestamp;
          const h=s.frameHeight||video.videoHeight;
          $('.signal span').textContent=h?h+'p'+(fps?' · '+Math.round(fps)+' fps':''):'Remote Play';
        }
      });
      if(!playing||!live||sleeping||document.hidden||dc.readyState!=='open'){
        progress=performance.now();return;
      }
      watchPicture();
      const frames=video.requestVideoFrameCallback?presented:decoded??video.getVideoPlaybackQuality?.().totalVideoFrames;
      if(frames===undefined)return;
      const now=performance.now();
      progress=Math.max(progress,visibleSince);
      if(frames>lastFrame){
        // A decoder can be rendering at 60 fps while playing seconds behind.
        // Ask for a lighter keyframe first. Only rebuild a persistently late
        // receiver, keeping the pairing and the running core intact.
        const delay=presentationDelay??bufferDelay;
        presentationDelay=undefined;
        behind=delay>180&&now-visibleSince>2000?behind+1:0;
        if(behind===2){dc.send('slow');dc.send('idr')}
        if(behind>=4&&now>=recoverAfter&&saved){
          recoverAfter=now+60000;
          end('Catching up to live video',true);
          return;
        }
        progress=now;
        if(!picture||stalled)dc.send('picture');
        stalled=false;picture=true;
      }else if(now-progress>1500){
        behind=0;
        if(!stalled){
          stalled=true;dc.send('stalled');
          if(video.paused)beginPlayback();
        }
        dc.send('idr');
        if(now-progress>2500)dc.send('slow');
        $('.signal span').textContent='Restoring video…';
        if(now-progress>8500)end('Restoring video',true);
      }
      lastFrame=frames;
    },1000);
  };
  const trans=pc.addTransceiver('video',{direction:'recvonly'});
  pc.addTransceiver('audio',{direction:'recvonly'});
  const codecs=window.RTCRtpReceiver?.getCapabilities?.('video')?.codecs.filter(c=>c.mimeType.toLowerCase()==='video/h264'&&/packetization-mode=1/.test(c.sdpFmtpLine||''));
  if(codecs?.length&&trans.setCodecPreferences)trans.setCodecPreferences(codecs);
  const gathered=new Promise(resolve=>{
    pc.onicecandidate=e=>{if(!e.candidate)resolve()};
    setTimeout(resolve,1500);
  });
  const offer=await peer.createOffer();
  if(current!==generation)return;
  await peer.setLocalDescription(offer);
  await gathered;
  if(current!==generation)return;
  const response=await post('/resume',saved.key,{sdp:peer.localDescription.sdp,automatic},automatic?5500:16000);
  if(current!==generation)return;
  if(response.status===401){
    clearSaved();
    if(token){end('Pairing…');start(false);return}
    end('Pairing removed');return
  }
  // The old peer can still own the slot for three seconds after a freeze.
  if(response.status===409&&automatic&&busyRetries++<2){end('Reconnecting…',true);return}
  if(response.status===409){end('Remote Play is busy',false,'Close pairing or disconnect the other session in AES.');return}
  if(response.status===423){end('Disconnected by AES');return}
  if(!response.ok){end('Could not connect',true);return}
  const answer=await response.json();
  if(current!==generation)return;
  deadline=setTimeout(()=>{if(!ready&&generation===current)end('Connection timed out',true)},10000);
  await peer.setRemoteDescription(answer);
}
// Finish the page load before the browser starts waiting for game media.
window.addEventListener('load',()=>start(false),{once:true});
window.addEventListener('hashchange',()=>location.reload());

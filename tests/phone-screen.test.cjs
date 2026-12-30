// Run from the Companion root with node --test tests/phone-screen.test.cjs
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {readFileSync}=require('node:fs');
const {join}=require('node:path');
const vm=require('node:vm');
const code=['screen','pwa','phone'].map(name=>readFileSync(join(__dirname,'../web',name+'.js'),'utf8')).join('\n');

function handset(wakeLock,fullscreenEnabled=false){
  const media={music:false,game:false};
  const sound={paused:false,muted:false,readyState:4};
  const ui={querySelectorAll:()=>[],classList:{add(){},remove(){}},style:{},
    setAttribute(name,value){this[name]=value}};
  const document=Object.assign(new EventTarget(),{
    hidden:false,fullscreenEnabled,querySelector:q=>q==='#sound'?sound:ui,querySelectorAll:()=>[ui]
  });
  const context=vm.createContext({
    document,window:new EventTarget(),navigator:{wakeLock},AbortController,URLSearchParams,
    location:{hash:''},history:{replaceState(){}},clearTimeout,
    library:{wantsSound:()=>media.music,streaming:()=>media.game,show(){},subscribe(){}}
  });
  vm.runInContext(code+'\nready=true;closed=false;',context);
  return {context,document,media,sound,update:context.update};
}

test('fullscreen survives game exit and follows the browser Back action',async()=>{
  const {context,document,media}=handset(undefined,true);
  const button=document.querySelector('.full');
  const rotations=[];
  context.screen={orientation:{
    lock:async mode=>{rotations.push(mode)},unlock:()=>rotations.push('auto')
  }};
  let navigation;
  document.documentElement={async requestFullscreen(options){
    navigation=options.navigationUI;
    document.fullscreenElement=this;
    document.dispatchEvent(new Event('fullscreenchange'));
  }};
  await button.onclick();
  assert.equal(navigation,'hide');
  assert.equal(button['aria-label'],'Exit full screen');
  assert.deepEqual(rotations,[]);
  media.game=true;context.syncGameOrientation();
  media.game=false;context.syncGameOrientation();
  assert.deepEqual(rotations,['landscape','auto']);
  assert.equal(document.fullscreenElement,document.documentElement);
  document.fullscreenElement=null;
  document.dispatchEvent(new Event('fullscreenchange'));
  assert.equal(button['aria-label'],'Full screen');
});

test('music keeps the display on only while playing on the phone, game video works muted',async()=>{
  let requests=0,releases=0;
  const h=handset({async request(kind){
    assert.equal(kind,'screen');
    requests++;
    return Object.assign(new EventTarget(),{async release(){releases++}});
  }});
  h.update();
  assert.equal(requests,0);
  h.media.music=true;
  h.update();h.update();
  await new Promise(setImmediate);
  assert.equal(requests,1);
  h.sound.muted=true;
  h.sound.onvolumechange();
  assert.equal(releases,1);
  h.media.game=true;
  h.update();
  await new Promise(setImmediate);
  assert.equal(requests,2);
  h.document.hidden=true;
  h.document.dispatchEvent(new Event('visibilitychange'));
  assert.equal(releases,2);
});

test('a late native request releases immediately after the song pauses',async()=>{
  let grant,released=false;
  const h=handset({request:()=>new Promise(resolve=>{grant=resolve})});
  h.media.music=true;h.update();
  h.media.music=false;h.update();
  grant({async release(){released=true}});
  await new Promise(setImmediate);
  assert.equal(released,true);
});

test('HTTP uses one local muted stream and stops its timer and track with playback',()=>{
  const h=handset();
  let plays=0,stops=0,timers=0;
  h.context.setInterval=()=>++timers;
  h.context.clearInterval=()=>timers--;
  const canvas={getContext:()=>({fillRect(){}}),
    captureStream:()=>({getTracks:()=>[{stop(){stops++}}]})};
  const video=Object.assign(new EventTarget(),{
    style:{},setAttribute(){},async play(){plays++},pause(){},remove(){}
  });
  h.document.body={append(){}};
  h.document.createElement=tag=>tag==='canvas'?canvas:video;
  h.media.music=true;
  h.update();h.update();
  assert.equal(video.muted,true);
  assert.deepEqual([plays,timers],[1,1]);
  h.media.music=false;h.update();
  assert.deepEqual([stops,timers],[1,0]);
  assert.equal(video.srcObject,null);
});

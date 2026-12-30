'use strict';
const library=(()=>{
const root=document.getElementById('aes-handset'),shell=root.querySelector('.shell');
let games=[],systems={},keys=[],all=[],discs=[],tracks=[],gameMap=new Map(),trackMap=new Map();
let artRevision=0,rev=0,fetching=false,retryAt=0,failed=false,active=0,queue=[],inflight=new Map(),urls=new Map();
let restoreStream=false;
try{restoreStream=sessionStorage.getItem('aes-stream')==='1'}catch{}
let subscribed=false,columns=[],meter=null;
const positions=new Map();
let filters=new Map(),pendingBoard=null;
function rememberPosition(){
 const scroll=shell.querySelector('.scroll');
 if(!lastPage||!scroll||!scroll.clientHeight)return;
 positions.set(lastPage,{y:scroll.scrollTop,strips:Array.from(scroll.querySelectorAll('.strip'),e=>e.scrollLeft)});
}
function pageKey(s){
 if(s.page==='library'&&s.from)return 'detail';
 if(s.page==='songs')return 'songs:'+discs[s.disc]?.[1];
 if(s.page==='system')return 'system:'+s.sys+':'+s.board;
 return s.page;
}
let state,host,stream=false,waiting='',waitUntil=0,routeUntil=0,holdUntil=0,pendingFocus='';
let returnTo=null;
function reset(preserve=false){
  if(!preserve)returnTo=null;
  else if(rev){
    const {page,sys,from,query,aquery}=state;
    returnTo={page,sys,from,query,aquery,disc:discs[state.disc]?.[1],focus:games[state.focus]?.[4]};
  }
  rememberPosition();pendingBoard=null;filters.clear();
  subscribed=false;columns=[];meter=null;
  state={page:'library',levels:[100,100],route:1,track:-1,run:-1,focus:0,disc:-1,position:0,recents:[],favs:[],sys:'',board:'',query:'',aquery:'',from:'',pop:''};
  clearTimeout(noticeTimer);notice=rendered=lastPage='';
  host={};rev=retryAt=holdUntil=routeUntil=0;pendingFocus='';
  stream=fetching=failed=false;waiting='';
  games=[];discs=[];tracks=[];keys=[];systems={};all=[];gameMap.clear();trackMap.clear();
  observer?.disconnect();queue=[];inflight.clear();
  urls.forEach(url=>{if(url)URL.revokeObjectURL(url)});urls.clear();
  shell.innerHTML='';root.hidden=true;
}
const escape=s=>String(s??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
function image(id,fallback=''){
  return '<img alt="" data-cover="'+id+'" data-fallback="'+fallback+'">';
}
function display(el,url){
  if(!el.isConnected)return;
  if(url){
    if(el.tagName==='IMG')el.src=url;
    else el.style.backgroundImage='url("'+url+'")';
  }else if(el.dataset.fallback){
    el.dataset.cover=el.dataset.fallback;el.dataset.fallback='';enqueue(el);
  }
}
function enqueue(el){
  const key=el.dataset.cover;
  if(!key)return;
  if(urls.has(key)){display(el,urls.get(key));return}
  queue.push(el);pump();
}
function pump(){
  while(active<3&&queue.length){
    const el=queue.shift(),id=el.dataset.cover;
    if(!el.isConnected)continue;
    if(urls.has(id)){display(el,urls.get(id));continue}
    if(inflight.has(id)){inflight.get(id).push(el);continue}
    const stamp=generation,items=[el];inflight.set(id,items);active++;
    post('/library',saved.key,{id},8000).then(r=>r.ok?r.blob():null).then(blob=>{
      if(stamp!==generation)return;
      const url=blob?URL.createObjectURL(blob):'';
      urls.set(id,url);
      items.forEach(item=>display(item,url));
    }).catch(()=>{}).finally(()=>{
      if(stamp===generation)inflight.delete(id);
      active--;pump();
    });
  }
}
const observer=window.IntersectionObserver?new IntersectionObserver(entries=>{
  for(const entry of entries)if(entry.isIntersecting){
    observer.unobserve(entry.target);enqueue(entry.target);
  }
},{rootMargin:'140px'}):null;
function covers(){
  observer?.disconnect();
  queue=[];
  shell.querySelectorAll('[data-cover]').forEach(el=>observer&&!urls.has(el.dataset.cover)?observer.observe(el):enqueue(el));
}
async function load(revision){
  const stamp=generation;
  fetching=true;
  try{
    const reply=await post('/library',saved.key,{id:''});
    if(!reply.ok)throw Error();
    const data=await reply.json();
    if(stamp!==generation)return;
    const disc=returnTo?.disc??discs[state.disc]?.[1],focus=returnTo?.focus??games[state.focus]?.[4];
    systems=Object.fromEntries(Object.entries(data.systems).map(([k,v])=>[k,escape(v)]));
    filters.clear();
    games=data.games.map(([t,k,d,y,id,board])=>{
      if(board){
        if(!filters.has(k))filters.set(k,new Map());
        const counts=filters.get(k);
        counts.set(board,(counts.get(board)||0)+1);
      }
      return [escape(t),k,escape(d),escape(y),id,board];
    });
    discs=data.discs.map(([t,id])=>[escape(t),id]);
    tracks=data.tracks.map(([t,a,d,i,id])=>[escape(t),escape(a||data.discs[i][0]),d,i,id]);
    keys=[...new Set(games.map(g=>g[1]))];all=games.map((_,i)=>i);
    gameMap=new Map(games.map((g,i)=>[g[4],i]));trackMap=new Map(tracks.map((t,i)=>[t[4],i]));
    if(returnTo){
      const {page,sys,from,query,aquery}=returnTo;
      Object.assign(state,{page,sys,from,query,aquery});
      returnTo=null;
    }
    state.disc=discs.findIndex(d=>d[1]===disc);
    if(!discs.length&&state.page==='songs')state.page='albums';
    if(!systems[state.sys]&&state.page==='system')state.page='systems';
    if(!gameMap.has(pendingFocus))pendingFocus='';
    state.focus=gameMap.get(focus)??gameMap.get(host.focus)??gameMap.get(host.recents?.[0])??0;
    for(const [id,url] of urls){
      if(!url||artRevision!==host.artRevision||discs.some(d=>d[1]===id)){
        if(url)URL.revokeObjectURL(url);
        urls.delete(id);
      }
    }
    artRevision=host.artRevision;
    rev=revision;failed=false;
    sync(host,true);
  }catch{
    if(stamp===generation){failed=true;retryAt=Date.now()+2500;render()}
  }finally{if(stamp===generation)fetching=false}
}
const icons={
  music:"M9 18V6l12-3v12M9 9l12-3M9 18a3.5 2.7 0 1 1-7 0 3.5 2.7 0 1 1 7 0M21 15a3.5 2.7 0 1 1-7 0 3.5 2.7 0 1 1 7 0",
  albums:"M3 9Q3 7 5 7H19Q21 7 21 9V19Q21 21 19 21H5Q3 21 3 19ZM6 3H18",
  songs:"M4 5H20M4 11H12M4 17H9M18 18V10l4 1M18 18a3 2.5 0 1 1-6 0 3 2.5 0 1 1 6 0",
  phone:"M7 2H17Q19 2 19 4V20Q19 22 17 22H7Q5 22 5 20V4Q5 2 7 2M10 19H14",
  pause:"M6 4H9V20H6ZM15 4H18V20H15Z",
  skip:"M5 5L16 12L5 19ZM19 5V19",
  shuffle:"M3 6H5Q8 6 12 12T19 18H21M18 15L21 18L18 21M3 18H5Q7 18 9 15M15 8Q16 6 19 6H21M18 3L21 6L18 9",
  repeat:"M4 11V8Q4 6 7 6H21M18 3L21 6L18 9M20 13V16Q20 18 17 18H3M6 15L3 18L6 21",
  cast:"M3 9V5a1 1 0 0 1 1-1h16q1 0 1 1v13q0 1-1 1h-6M3 13q6 0 7 7M3 17q2 0 3 3M3 20h.1",
  search:"M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6",
  next:"M9 5l7 7-7 7",back:"M20 12H4m7-7-7 7 7 7",
  library:"M4 4v16M9 4v16m5-15 6 14",
  star:"M12 2 15 8.6 22 9.5 17 14.6 18.2 22 12 18.4 5.8 22 7 14.6 2 9.5 9 8.6Z",
  pad:"M7 6h10q3 0 4 5l1 6q.4 4-3 2l-3-3H8l-3 3q-3.4 2-3-2l1-6q1-5 4-5Zm-2 5h5m-2.5-2.5v5M16 12h.2M18 10h.2",
  monitor:"M4 3.5h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2v-10q0-2 2-2M12 18v3m-5 0h10",
  play:"M6 4Q6 2 8 3L21 11Q22 12 21 13L8 21Q6 22 6 20Z",
  menu:"M4 6h16M4 12h16M4 18h16",
  volume:"M3 9h4l5-4v14l-5-4H3ZM16 9q3 3 0 6M19 6q6 6 0 12",
  mute:"M3 9h4l5-4v14l-5-4H3ZM16 9l6 6m-6 0 6-6",
  close:"M5 5l14 14m0-14L5 19",
  clock:"M3 12a9 9 0 1 0 9-9Q6 3 3 8M3 3v5h5m4-1v6l4 2",
  remote:"M12 2a10 10 0 1 0 .1 0M12 10a2 2 0 1 0 .1 0M12 5v1m0 12v1M5 12h1m12 0h1"
};
function icon(k,angle=0){return '<svg aria-hidden="true" viewBox="0 0 24 24" style="transform:rotate('+angle+'deg)"><path d="'+icons[k]+'" '+(k==='play'?'fill="currentColor"':'')+'/></svg>'}
function btn(action,cls,inside,label='',attr=''){return '<button type="button" class="'+cls+'" data-act="'+action+'" '+(label?'aria-label="'+label+'"':'')+' '+attr+'>'+inside+'</button>'}
const logo='<div class="word"><svg viewBox="0 0 30 32" aria-hidden="true"><path fill="#4388de" d="M2 3h7v25H2z"/><path fill="#8884f8" d="M2 24 22 13l7 4L6 31Z"/><path fill="var(--ice)" d="m6 1 23 13-4 6L2 7Z"/></svg><span>AES <em>Oxide</em></span></div>';
const routes=['Phone only','Both','PC only'];
const isMusic=p=>['music','albums','songs','findsong'].includes(p);
const clock=t=>Math.floor(t/60)+':'+String(Math.floor(t%60)).padStart(2,'0');
function albumPic(n,track){
 const id=discs[n]?.[1]||'';
 return '<span class="album-cover">'+image(track||id,track?id:'')+'</span>';
}
function outputPanel(pop=false){
 const r=state.route;
 const choices=routes.map((label,i)=>btn('route-'+i,'',i===1?'<span class="duo">'+icon('monitor')+icon('phone')+'</span>'+label:icon(i===0?'phone':'monitor')+label,label,'aria-pressed="'+(i===r)+'"')).join('');
 const rows=(r===1?[0,1]:[r===0?0:1]).map(i=>{
   const name=i===0?'Phone':'PC',v=state.levels[i];
   return '<label class="level">'+icon(i===0?'phone':'monitor')+name+'<input type="range" min="0" max="100" aria-label="'+name+' playback volume" data-level="'+i+'" value="'+v+'"><output>'+v+'%</output></label>';
 }).join('');
 const box='<div class="route-box glass"><div class="route-title">Audio output<small>'+['Phone speaker','Separate volumes','PC speakers'][r]+'</small>'+(pop?btn('output','',icon('close'),'Close audio output'):'')+'</div><div class="outputs">'+choices+'</div>'+rows+(pop?'<div class="sheet-actions">'+btn('disconnect','',icon('cast')+'Disconnect')+'</div>':'')+'</div>';
 return pop?'<div class="pop">'+box+'</div>':box;
}
function selectedTrack(){
 return tracks[state.track]||tracks.find(t=>t[3]===state.disc);
}
function music(){
 const s=state,t=selectedTrack();
 if(!t)return '<div class="audio-view"><div class="aud-head">'+btn('albums','',icon('albums')+'Albums')+btn('songs','',icon('songs')+'Songs')+'</div><div class="notice">'+(discs.length?'No tracks in this album.':'No tracks in your AES library yet.')+'</div>'+outputPanel()+'</div>';
 const current=t[3],list=('<span>'+'<i></i>'.repeat(16)+'</span>').repeat(2),wave='<i></i>'.repeat(80);
 const duration=s.track<0?t[2]:host.duration||t[2];
 const title=s.track>=0&&host.title?escape(host.title):t[0],artist=s.track>=0&&host.artist?escape(host.artist):t[1];
 return '<div class="audio-view"><div class="aud-head">'+btn('albums','',icon('albums')+'Albums')+'<strong>Now playing</strong>'+btn('songs','',icon('songs')+'Songs')+'</div>'+
 '<div class="art-stage"><div class="visualizer" aria-hidden="true">'+list+'</div>'+btn('album-'+current,'',albumPic(current,t[4]),'Browse '+discs[current][0])+'</div>'+
 '<div class="trackname">'+title+'</div><div class="artist">'+artist+' &nbsp;·&nbsp; '+(s.track<0?'Ready':s.loading?'Buffering…':s.audible?['On phone','Phone + PC','On PC'][s.route]:'Paused')+'</div>'+
 '<div class="wave">'+wave+'<input aria-label="Seek" type="range" min="0" step="0.1" max="'+duration+'" value="'+s.position+'"></div><div class="times"><span>'+clock(s.position)+'</span><span>'+clock(duration)+'</span></div>'+
 '<div class="transport">'+btn('shuffle',s.shuffle?'highlight':'',icon('shuffle'),'Shuffle','aria-pressed="'+s.shuffle+'"')+btn('prev','skip',icon('skip',180),'Previous song')+btn('toggleMusic','big glass',icon(s.audible?'pause':'play'),s.audible?'Pause':'Play')+btn('next','skip',icon('skip'),'Next song')+btn('repeat',s.repeat?'highlight':'',icon('repeat')+(s.repeat===2?'<sup class="repeat-one">1</sup>':''),'Repeat '+['off','all','one'][s.repeat],'aria-pressed="'+!!s.repeat+'"')+'</div>'+outputPanel()+'</div>';
}
function songList(){
 const s=state;
 return tracks.map(([title,artist,duration,album],i)=>{
    if(s.page==='songs'&&album!==s.disc||s.page==='findsong'&&!(title+' '+artist+' '+discs[album][0]).toLowerCase().includes(escape(s.aquery).toLowerCase()))return '';
    return btn('song-'+i,'song '+(i===s.track?'highlight':''),albumPic(album,tracks[i][4])+'<span>'+title+'<small>'+artist+'</small></span><span class="stamp">'+(duration?clock(duration):'')+'</span>');
 }).join('')||'<div class="notice">'+(s.page==='findsong'?'No matching songs':'No tracks in this album.')+'</div>';
}
function albumList(){
 const s=state,p=s.page;
 const fromAlbums=p==='songs'&&s.from==='albums';
 const title=p==='albums'?'Albums':p==='findsong'?'Search audio':discs[s.disc]?.[0]||'Songs';
 const cards=p!=='albums'?'':discs.map(([title],i)=>btn('album-'+i,'album',albumPic(i)+title)).join('')||'<div class="notice">No albums yet</div>';
 return '<div class="page aud-index"><div class="between">'+btn(fromAlbums?'albums':'music','round',icon('back'),'Back')+'<div class="heading">'+title+'</div>'+(fromAlbums?btn('music','more',icon('music'),'Now playing'):btn(p==='albums'?'songs':'albums','more',p==='albums'?'Songs':'Albums'))+'</div>'+
 (p==='findsong'?'<input type="search" class="find track-query" placeholder="Song, artist or album" aria-label="Search audio">':'')+
 (p==='albums'?'<div class="songgrid">'+cards+'</div>':'<div class="songs">'+songList()+'</div>')+'</div>';
}
function musicBar(){
 const s=state,t=tracks[s.track];
 return btn('music','mini glass nowrow',albumPic(t[3])+'<span class="song-id"><small>'+(s.audible?routes[s.route]:'Paused')+'</small>'+t[0]+'</span>'+icon('music'),'Now playing, '+t[0]);
}
function subscribe(){
 const want=!!columns.length&&!sleeping&&!document.hidden&&!stream;
 if(want!==subscribed&&command('spectrum','',Number(want)))subscribed=want;
}
function spectrum(frame){
 if(!state.audible)frame=null;
 meter=frame;
 // Both shoulders use the same AES frequency bands, bass at the outside.
 columns.forEach((column,i)=>{
   const j=2*(i%16);
   column.style.setProperty('--level',Math.max(3,frame?.[j]||0)+'%');
   column.style.setProperty('--peak',Math.min(96,frame?.[j+1]||0)+'%');
 });
}
function paintTime(){
 const input=shell.querySelector('.wave input');
 if(!input)return;
 if(!input.matches(':active')&&Date.now()>holdUntil)input.value=state.position;
 const fraction=+input.max>0?+input.value/+input.max:0;
 shell.querySelector('.times span').textContent=clock(+input.value);
 shell.querySelectorAll('.wave i').forEach((el,i)=>{
   const height=Math.max(9,host.wave?.[i]||0)+'%';
   if(el.style.height!==height)el.style.height=height;
   const played=i/80<fraction;
   if(played!==el.classList.contains('played')){
     el.classList.toggle('played',played);
     el.style.background=played?'color-mix(in srgb,var(--ice),#5af0bb '+i+'%)':'';
   }
 });
}
function tile(i){
 const g=games[i];
 return btn('game-'+i,'tile',image(g[4])+'<span>'+g[0]+'</span><small>'+systems[g[1]]+'</small>',g[0]);
}
function consoleTile(k){return btn('sys-'+k,'tile',image(k)+'<span>'+systems[k]+'</span>')}
function header(){
  const expand=canGoFull?btn('fullscreen','round full',''):'';
  return '<div class="bar">'+logo+btn('output','connected',icon('cast')+'Connected','Audio output, '+routes[state.route])+btn(isMusic(state.page)?'findsong':'search','round',icon('search'),isMusic(state.page)?'Search audio':'Search games')+expand+'</div>';
}
function tabs(){
  const s=state;
  return '<div class="tabs">'+[['library','library','Games'],['music','music','Audio'],['favorites','star','Favorites'],['remote','remote','PC remote']].map(([key,i,label])=>btn(key,(s.page===key||key==='music'&&isMusic(s.page)||key==='library'&&!isMusic(s.page)&&!['favorites','remote'].includes(s.page))?'on':'',icon(i)+label)).join('')+'</div>';
}
function shelf(label,action,content,cls=''){
  return '<div class="shelf '+cls+'"><div class="between"><div class="heading">'+label+'</div>'+btn(action,'more','See all'+icon('next'),'See all '+label.toLowerCase())+'</div><div class="strip">'+content+'</div></div>';
}
function home(){
 const s=state,i=s.focus,g=games[i],fav=s.favs.includes(i);
 if(!g)return '<div class="notice">Add a game in AES to play here.</div>';
 const recent=s.recents.filter(n=>n!==i).slice(0,5).map(n=>btn('game-'+n,'tile',image(games[n][4]),games[n][0])).join('');
 return '<div class="hero"><div class="art" data-cover="'+g[4]+'"></div>'+
 (s.from?btn('return','round glass',icon('back'),'Back','style="position:absolute;top:76px;left:16px"'):'')+
 '<div class="meta">'+icon('pad')+'<b>'+systems[g[1]]+'</b>'+[g[3],g[2]].filter(Boolean).map(v=>'<span>·</span>'+v).join('')+'</div><div class="title">'+g[0]+'</div>'+
 '<div class="actions">'+btn('launch','launch',icon('play')+(i===s.run?'Resume':'Play on phone'))+btn('pc','glass tv',icon('monitor')+'<span><span class="verbose">Play on </span>PC</span>','Play on PC')+btn('fav','glass round '+(fav?'chosen':''),icon('star'),fav?'Remove favorite':'Add favorite','aria-pressed="'+fav+'"')+'</div></div>'+
 (recent?shelf('Recently played','recent',recent):shelf('All games','all',all.slice(0,6).map(n=>btn('game-'+n,'tile',image(games[n][4]),games[n][0])).join('')))+shelf('Systems','systems',keys.map(consoleTile).join(''),'systems');
}
function list(){
 const s=state,heading={system:systems[s.sys],systems:'Systems',recent:'Recently played',favorites:'Favorites',search:'Search games',all:'All games'}[s.page];
 const boards=s.page==='system'&&filters.get(s.sys);
 const active=boards&&boards.has(s.board)?s.board:'';
 const items=s.page==='favorites'?s.favs:s.page==='system'?all.filter(i=>games[i][1]===s.sys):s.page==='recent'?s.recents:all;
 const matches=active?items.filter(i=>games[i][5]===active):items;
 let picker='';
 if(boards){
   const options=[...boards].sort(([a],[b])=>a==='Other'?1:b==='Other'?-1:a.localeCompare(b));
   options.unshift(['',items.length]);
   picker='<label class="boards glass">'+icon('pad')+'<select aria-label="Arcade system">'+
     options.map(([name,count])=>'<option value="'+escape(name)+'"'+(name===active?' selected':'')+'>'+escape(name||'All systems')+' ('+count+')</option>').join('')+
     '</select>'+icon('next',90)+'</label>';
 }
 return '<div class="page"><div class="between">'+btn(s.page==='system'?'systems':'library','round',icon('back'),'Back')+'<div class="heading">'+heading+'</div></div>'+picker+
 (s.page==='search'?'<input type="search" class="find" aria-label="Search games" placeholder="Title or system">':'')+
 (s.page==='systems'?btn('all','tv glass','All games '+icon('next'))+'<div class="grid systems">'+keys.map(consoleTile).join('')+'</div>':
 (matches.length?'<div class="grid">'+matches.map(tile).join('')+'</div>':'<div class="notice">'+(s.page==='favorites'?'Star a game to keep it here.':'No games here yet.')+'</div>'))+'</div>';
}
function remote(){
 const s=state,g=games[s.run>=0?s.run:s.focus],t=tracks[s.track],audio=host.view==='Audio'&&!host.running;
 const direction=(a,n)=>btn(a,'',icon('next',n),a);
 const title=host.running?g?.[0]||'Game running':audio?escape(host.title)||t?.[0]||'Audio':host.view==='Games'?g?.[0]||'Games':host.view==='Home'?escape(host.home):host.view||'AES';
 const picture=audio&&t?albumPic(t[3],t[4]):g&&(host.view==='Games'||host.running)?image(g[4]):icon('monitor');
 const action=host.running?btn('close','glass',icon('close')+'Close game'):audio?btn('toggleMusic','glass',icon(s.audible?'pause':'play')+(s.audible?'Pause':'Play')):g?btn('pc','glass',icon('play')+'Play on PC'):'';
 return '<div class="page center"><div class="meta" style="justify-content:center">'+icon('monitor')+'AES on PC</div><div class="remote-cover">'+picture+'</div><div class="remote-name">'+title+'</div><div class="remote-label">'+(host.running?'Playing on PC':escape(host.view)||'Connected')+'</div>'+
 '<div class="disc glass"><div></div>'+direction('Up',-90)+'<div></div>'+direction('Left',180)+btn('ok','ok',host.running&&!host.menu?'Menu':'OK')+direction('Right',0)+'<div></div>'+direction('Down',90)+'</div><div class="pair">'+btn('back','glass',icon('back')+'Back')+action+'</div>'+
 (host.running?btn('resume','launch',icon('pad')+'Switch to phone','', 'style="margin-top:14px;width:91%"'):'')+'</div>';
}
function menu(){
 return '<div class="overlay"><div class="menu glass"><strong>'+(games[state.run]?.[0]||'Remote Play')+'</strong>'+btn('menu','',icon('play')+'Resume')+btn('game-output','',icon('volume')+'Audio output<small>'+routes[state.route]+'</small>')+btn('library','',icon('library')+'Browse library')+btn('remote','',icon('monitor')+'PC remote')+btn('close','',icon('close')+'Close game')+'</div></div>';
}
let rendered='',lastPage='',notice='',noticeTimer;
function notify(msg){
  notice=msg;clearTimeout(noticeTimer);render();
  noticeTimer=setTimeout(()=>{notice='';if(!closed)render()},3600);
}
function key(){
 const s=state;
 return JSON.stringify([rev,s.page,s.sys,s.board,s.disc,s.track,s.run,s.focus,s.route,s.audible,s.loading,s.shuffle,s.repeat,
  host.title,host.artist,host.duration,host.home,host.view,host.running,host.menu,s.favs,s.recents,waiting,stream,s.pop,notice]);
}
function paint(){
 paintTime();
 shell.querySelectorAll('[data-level]').forEach(input=>{
   if(!input.matches(':active')&&Date.now()>holdUntil){
     input.value=state.levels[+input.dataset.level];
     input.nextElementSibling.textContent=input.value+'%';
   }
 });
}
function render(){
 const s=state;
 rememberPosition();
 const pageId=stream||!rev?'':pageKey(s);
 const savedPosition=positions.get(pageId);
 const typing=document.activeElement?.classList.contains('find');
 const cursor=typing?document.activeElement.selectionStart:0;
 rendered=key();lastPage=pageId;
 root.classList.toggle('overlay-only',stream);
 root.hidden=stream&&!s.pop;
 if(stream){
   shell.innerHTML=s.pop==='menu'?menu():'';
 }else{
   let mini=s.page==='music'||!tracks[s.track]||(!s.audible&&!isMusic(s.page))?'':musicBar();
   if(host.running&&s.page!=='remote')mini=btn('resume','mini glass',image(games[s.run]?.[4]||'')+'<span><small>Now playing</small>'+(games[s.run]?.[0]||'Remote Play')+'</span>'+icon('pad'));
   const main=s.page==='remote'?remote():!rev?'<div class="notice">'+(failed?'Library unavailable. Retrying…':'Loading your library…')+'</div>':s.page==='music'?music():isMusic(s.page)?albumList():s.page==='library'?home():list();
   const status=waiting?'Starting Remote Play…':notice;
   shell.innerHTML='<div class="scroll">'+header()+main+'</div>'+(status?'<div class="status" role="status">'+status+'</div>':'')+mini+tabs();
   if(canGoFull)paintFullscreen(shell.querySelector('.full'));
 }
 if(s.pop==='output'||s.pop==='game-output')shell.insertAdjacentHTML('beforeend',outputPanel(true));
 shell.querySelectorAll('[data-level]').forEach(input=>{
   let last=0;
   input.oninput=()=>{
     holdUntil=Date.now()+600;
     s.levels[+input.dataset.level]=+input.value;
     input.nextElementSibling.textContent=input.value+'%';
     if(Date.now()-last>60){last=Date.now();input.onchange()}
   };
   input.onchange=()=>command(+input.dataset.level?'pcVolume':'phoneVolume','',+input.value/100);
 });
 const seek=shell.querySelector('.wave input');
 if(seek){
    seek.disabled=s.track<0||!+seek.max;
    seek.oninput=()=>{holdUntil=Date.now()+700;paintTime()};
    seek.onchange=()=>command('seek','',+seek.value/+seek.max);
 }
 const picker=shell.querySelector('.boards select');
 if(picker)picker.onchange=()=>{
   s.board=picker.value;
   pendingBoard=command('board',s.board)?s.board:null;
   render();
 };
 const search=shell.querySelector('.find');
 if(search){
   const audio=search.classList.contains('track-query');
   search.value=audio?s.aquery:s.query;
   search.oninput=()=>{
     if(audio){s.aquery=search.value;shell.querySelector('.songs').innerHTML=songList()}
     else {
       s.query=search.value;
       const found=all.filter(i=>(games[i][0]+' '+systems[games[i][1]]).toLowerCase().includes(escape(s.query).toLowerCase()));
       shell.querySelector('.grid').innerHTML=found.length?found.map(tile).join(''):'<div style="grid-column:1/-1" class="notice">No matching games</div>';
     }
     covers();
   };
   if(!audio)search.oninput();
   if(typing){search.focus({preventScroll:true});search.setSelectionRange(cursor,cursor)}
 }
 if(savedPosition){
   shell.querySelector('.scroll').scrollTop=savedPosition.y;
   shell.querySelectorAll('.strip').forEach((el,i)=>el.scrollLeft=savedPosition.strips[i]||0);
 }
 columns=Array.from(shell.querySelectorAll('.visualizer i'));
 subscribe();
 if(columns.length)spectrum(s.audible?meter:null);
 covers();paint();
}
function viewGame(on){
 stream=on;waiting='';state.pop='';
 restoreStream=on;
 try{sessionStorage.setItem('aes-stream',on?'1':'0')}catch{}
 if(!on){
   release();
   if(state.page==='library'&&state.from){
     state.page=state.from;state.from='';
   }
 }
 syncGameOrientation();
 render();update();
}
function sync(info,force=false){
 const s=state,now=Date.now();
 const first=!host.view,previous=host;
 host=info;
 if(pendingBoard===host.board)pendingBoard=null;
 if(pendingBoard===null)s.board=host.board||'';
 if(first&&restoreStream&&host.running){waiting='resume';waitUntil=now+20000}
 if(first&&!host.running&&host.audible)s.page='music';
 if(host.rev&&rev!==host.rev&&!fetching&&now>=retryAt)load(host.rev);
 s.run=gameMap.get(host.game)??-1;
 // Ignore older snapshots until AES acknowledges the latest tap. Repeated
 // status updates must not undo a phone-only selection during audio playback.
 if(host.focus===pendingFocus||host.running)pendingFocus='';
 if(!pendingFocus&&!host.running&&host.view==='Games'&&gameMap.has(host.focus)
    &&(host.focus!==previous.focus||previous.view!=='Games'||previous.running)){
   s.focus=gameMap.get(host.focus);
 }
 s.favs=host.favs.map(k=>gameMap.get(k)).filter(Number.isInteger);
 s.recents=host.recents.map(k=>gameMap.get(k)).filter(Number.isInteger);
 s.track=trackMap.get(host.track)??-1;
 // A local album pick survives ordinary playback updates and catalog reordering.
 // Follow AES again when the open album or playing album actually changes.
 const playingDisc=tracks[s.track]?.[3];
 const desktopDisc=discs.findIndex(d=>d[1]===host.album);
 if(host.album!==previous.album&&desktopDisc>=0)s.disc=desktopDisc;
 else if(host.track!==previous.track&&playingDisc!=null&&playingDisc!==tracks[trackMap.get(previous.track)]?.[3])s.disc=playingDisc;
 if(s.disc<0&&discs.length)s.disc=playingDisc??(desktopDisc>=0?desktopDisc:(tracks[0]?.[3]??0));
 if(host.track!==previous.track||!host.audible)meter=null;
 for(const k of ['audible','loading','shuffle','position','repeat'])s[k]=host[k];
 if(now>routeUntil)s.route=host.route;
 if(now>holdUntil)s.levels=host.levels;
 const speaker=document.querySelector('#oxide-link .sound');
 speaker.setAttribute('aria-label','Audio output, '+routes[s.route]);
 speaker.querySelector('span').textContent=routes[s.route];
 sound.muted=s.route===2;
 if(sound.muted||!wantsSound())unlock.hidden=true;
 else if(sound.paused)unlock.hidden=false;
 if(waiting&&host.running&&live&&host.video&&(waiting==='resume'||waiting===host.game))return viewGame(true);
 if(waiting&&now>waitUntil){waiting='';notify('No video yet. Check the game in AES or try Switch to phone.')}
 if(stream&&!host.running)return viewGame(false);
 if(stream&&!s.pop)return;
 if(force||rendered!==key()){
   if(!shell.querySelector('input[type=range]:active'))render();
 }else paint();
}
function wantsSound(){return state.route!==2&&(host.running||state.audible||!!waiting)}
function overlay(which){
 enableAudio();release();state.pop=which;render();
}
function act(key){
 const s=state;
 if(key==='fullscreen')return toggleFullscreen();
 enableAudio();
 if(ctl?.readyState!=='open'&&key!=='disconnect'){notify('Connecting to AES…');return}
 if(key==='disconnect'){restoreStream=false;try{sessionStorage.removeItem('aes-stream')}catch{}end('Disconnected');return}
 if(key==='game-output')s.pop='game-output';
 else if(key==='output'||key==='menu')s.pop=s.pop==='game-output'?'menu':s.pop?'':key;
 else if(key.startsWith('route-')){
   s.route=+key.slice(6);sound.muted=s.route===2;routeUntil=Date.now()+450;
   command('route','',s.route);send();
 }else if(key.startsWith('album-')){s.from=s.page;s.disc=+key.slice(6);s.page='songs'}
 else if(key.startsWith('song-')||['toggleMusic','next','prev','shuffle','repeat'].includes(key)){
   if(host.running){notify('Close the running game to play music.');return}
   if(key.startsWith('song-')||(s.track<0&&key==='toggleMusic')){
     const t=key.startsWith('song-')?tracks[+key.slice(5)]:selectedTrack();
     if(t){s.disc=t[3];command('song',t[4]);s.page='music'}
   }else command(key);
 }else if(key.startsWith('game-')){
   if(s.page!=='library')s.from=s.page;
   s.focus=+key.slice(5);s.page='library';
   const id=games[s.focus][4];
   pendingFocus=!host.running&&!s.audible&&command('select',id)?id:'';
 }else if(key.startsWith('sys-')){s.sys=key.slice(4);s.page='system'}
 else if(key==='return'){s.page=s.from||'library';s.from=''}
 else if(key==='fav')command('fav',games[s.focus][4]);
 else if(key==='launch'||key==='resume'){
   waiting=key==='launch'?games[s.focus][4]:'resume';waitUntil=Date.now()+30000;
   if(key==='launch')command('launch',waiting);else command('video','',1);
   if(live&&host.running&&host.video&&(waiting==='resume'||waiting===host.game))return viewGame(true);
 }else if(key==='pc'){
   waiting='';restoreStream=false;command('pc',games[s.focus][4]);s.page='remote';
   try{sessionStorage.setItem('aes-stream','0')}catch{}
 }else if(key==='close'){
   command('close');return viewGame(false);
 }else if(['Left','Right','Up','Down','back','ok'].includes(key)){
   pendingFocus='';command(key);
 }
 else {
   if(!stream||key!=='library')s.from=key==='songs'?s.page:'';
   s.page=key;s.pop='';
   if(key==='search')s.query='';
   if(key==='findsong')s.aquery='';
   waiting='';
   if(stream){command('video','',0);return viewGame(false)}
 }
 render();
 if(key==='search'||key==='findsong')shell.querySelector('.find')?.focus();
}
shell.addEventListener('click',e=>{
 const b=e.target.closest('button[data-act]');
 if(b)act(b.dataset.act);
 else if(e.target.classList.contains('pop')||e.target.classList.contains('overlay'))act('output');
});
let touch;
shell.addEventListener('touchstart',e=>{touch=e.target.closest('.hero')&&!e.target.closest('button')?e.touches[0]:null},{passive:true});
shell.addEventListener('touchend',e=>{
 if(!touch||!games.length)return;
 const dx=touch.clientX-e.changedTouches[0].clientX,dy=touch.clientY-e.changedTouches[0].clientY;
 if(Math.abs(dx)>Math.max(44,Math.abs(dy)))act('game-'+((state.focus+games.length+(dx>0?1:-1))%games.length));
 touch=null;
},{passive:true});
reset();
return {sync,reset,overlay,subscribe,spectrum,wantsSound,notify,streaming:()=>stream,accent:color=>root.style.setProperty('--ice',color),
 hide:()=>root.hidden=true,show:()=>{root.hidden=false;if(!shell.children.length)render()}};
})();

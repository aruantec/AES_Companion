'use strict';
// HTTPS has separate storage. Pair from inside the installed app so the
// home-screen entry works even when it cannot read the browser's storage.
const companionApp=(()=>{
  if(location.protocol!=='https:')return null;
  const byId=id=>document.getElementById(id);
  const setup=byId('app-setup'),form=byId('app-pin'),code=byId('app-code');
  const install=byId('install-app'),browser=byId('pair-browser'),help=byId('app-help');
  const apple=/iPhone|iPad|iPod/.test(navigator.userAgent)||
    (navigator.platform==='MacIntel'&&navigator.maxTouchPoints>1);
  let promptEvent,pin,installed=false,manual=immersiveLaunch;
  function warning(text){
    const label=byId('app-warning');
    label.textContent=text;label.hidden=!text;
  }
  function paint(){
    if(setup.hidden)return;
    const offer=!manual&&!installed;
    install.hidden=!offer||!promptEvent;
    browser.hidden=!offer;
    form.hidden=!manual;
    byId('message').textContent=manual?'Enter the 8-digit code shown in Remote Play on your PC.':
      installed?'Open AES Companion from your home screen.':'Install AES Companion, then open it from your home screen to pair.';
    help.textContent=manual?'In AES, tap the cast icon and choose Install app to get a new code.':
      installed?'Use the code from your PC to finish pairing.':
      apple?'In Safari, tap Share → Add to Home Screen. Turn on Open as Web App if shown, then tap Add.':
      promptEvent?'':'In Chrome, open the menu and choose Add to Home screen → Install.';
    help.hidden=!help.textContent;
  }
  window.addEventListener('beforeinstallprompt',event=>{
    event.preventDefault();promptEvent=event;paint();
  });
  window.addEventListener('appinstalled',()=>{installed=true;promptEvent=null;paint()});
  install.onclick=async()=>{
    const event=promptEvent;
    if(!event)return;
    promptEvent=null;
    try{await event.prompt()}catch{/* The browser menu remains available. */}
    paint();
  };
  browser.onclick=()=>{manual=true;paint();code.focus()};
  form.onsubmit=event=>{
    event.preventDefault();
    if(!closed||saved||!/^\d{8}$/.test(code.value))return;
    pin=code.value;code.value='';code.blur();start(false);
  };
  if(window.isSecureContext&&'serviceWorker' in navigator){
    navigator.serviceWorker.register('/sw.js',{scope:'/',updateViaCache:'none'}).catch(()=>{
      if(navigator.onLine)warning('App caching unavailable. Check certificate trust and reopen in your browser.');
    });
  }else{
    warning('Check that your phone trusts this PC’s certificate and open the link in Safari or Chrome.');
  }
  return {
    takePin(){const value=pin;pin=null;return value},
    show(visible,title){
      setup.hidden=!visible;
      document.querySelector('.wait').classList.toggle('setup',visible);
      if(!visible)return;
      if(title==='Pair your phone'&&!manual)byId('headline').textContent='AES Companion';
      paint();
    }
  };
})();

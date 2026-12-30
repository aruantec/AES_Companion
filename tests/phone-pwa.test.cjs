const {test}=require('node:test');
const assert=require('node:assert/strict');
const {readFileSync}=require('node:fs');
const {join}=require('node:path');
const vm=require('node:vm');

const source=name=>readFileSync(join(__dirname,'../web',name+'.js'),'utf8');
const origin='https://192.168.1.12:47112';

test('only same-origin public shell files use the offline fallback',async()=>{
  const events={},cached=[],requests=[];
  const self={location:{origin},addEventListener:(name,fn)=>events[name]=fn};
  const caches={match:async path=>{cached.push(path);return 'shell'}};
  const fetch=async request=>{requests.push(request.url);throw Error('offline')};
  vm.runInNewContext(source('sw'),{self,caches,fetch,URL,AbortController,setTimeout,clearTimeout});
  const run=async (path,options)=>{
    let reply;
    events.fetch({request:new Request(new URL(path,origin),options),respondWith:value=>reply=value});
    return reply;
  };
  for(const path of ['/pair','/forget','/library','/resume','/claim','/hello','/home','/sw.js',
    '/?pair=private','/icon.png?key=private','https://other.invalid/']){
    assert.equal(await run(path),undefined);
  }
  assert.equal(await run('/',{method:'POST'}),undefined);
  assert.equal(await run('/',{headers:{authorization:'Bearer secret'}}),undefined);
  assert.equal(await run('/icon.png',{headers:{range:'bytes=0-4'}}),undefined);
  assert.equal(requests.length,0);
  assert.equal(await run('/'),'shell');
  assert.equal(await run('/icon.png'),'shell');
  assert.deepEqual(cached,['/','/icon.png']);
});

test('app registration is HTTPS only, and the installed app pairs with a single-use code',()=>{
  function open(secure,immersiveLaunch){
    const nodes={},worker=[];
    const getElementById=id=>nodes[id]??={hidden:true,blur(){},classList:{toggle(){}}};
    const window=Object.assign(new EventTarget(),{isSecureContext:secure});
    const context={
      window,immersiveLaunch,location:{protocol:secure?'https:':'http:'},
      navigator:{userAgent:'Android',serviceWorker:{register:async url=>worker.push(url)}},
      document:{getElementById,querySelector:getElementById},closed:true,saved:null,
      start(){context.started=true}
    };
    vm.runInNewContext(source('pwa.js')+'\nthis.app=companionApp;',context);
    return {context,worker,nodes};
  }
  assert.deepEqual(open(false,false).worker,[]);
  const {context,worker,nodes}=open(true,true);
  assert.deepEqual(worker,['/sw.js']);
  context.app.show(true,'Pair your phone');
  assert.equal(nodes['install-app'].hidden,true);
  assert.equal(nodes['app-pin'].hidden,false);
  nodes['app-code'].value='01234567';
  nodes['app-pin'].onsubmit({preventDefault(){}});
  assert.equal(context.started,true);
  assert.equal(context.app.takePin(),'01234567');
  assert.equal(context.app.takePin(),null);
  const browser=open(true,false);
  browser.context.app.show(true,'Pair your phone');
  assert.equal(browser.nodes['app-pin'].hidden,true);
  browser.context.window.dispatchEvent(new Event('beforeinstallprompt'));
  assert.equal(browser.nodes['install-app'].hidden,false);
  browser.context.window.dispatchEvent(new Event('appinstalled'));
  assert.equal(browser.nodes['install-app'].hidden,true);
});

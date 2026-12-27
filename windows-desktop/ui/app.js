'use strict';
const $ = id => document.getElementById(id);
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const win = window.__TAURI__.window.getCurrentWindow();
const paths = {
  send: 'M21 3 3 10.5l7.8 2.7L13.5 21 21 3Zm-10.2 10.2L21 3',
  receive: 'M12 3v12m-5-5 5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4',
  history: 'M3 5v5h5M3 10a9 9 0 1 1 1 7M12 7v5l3 2',
  settings: 'M10 2h4l.7 2.4 2.1 1.2 2.5-.6 2 3.5-1.8 1.9v3.2l1.8 1.9-2 3.5-2.5-.6-2.1 1.2L14 22h-4l-.7-2.4-2.1-1.2-2.5.6-2-3.5 1.8-1.9v-3.2L2.7 8.5l2-3.5 2.5.6 2.1-1.2L10 2ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0',
  min: 'M4 12h16', max: 'M4.5 4.5h15v15h-15z', restore:'M8 8V4h12v12h-4M4 8h12v12H4z',
  close: 'M5 5l14 14M19 5 5 19', plus:'M12 4v16M4 12h16',
  shield:'M12 2 4 5v6q0 7 8 11 8-4 8-11V5l-8-3ZM8.5 12l2.4 2.4L16 9',
  bolt:'M14 2 4 14h7l-1 8 10-12h-7z',
  cloud:'M7 18a5 5 0 0 1-1-10 6 6 0 0 1 11.5 1 4.5 4.5 0 1 1 0 9M12 21V11m-3 3 3-3 3 3',
  right:'M4 12h16m-6-6 6 6-6 6',
  folder:'M3 7V5a1 1 0 0 1 1-1h6l2 3h8a1 1 0 0 1 1 1v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7ZM3 10h18',
  copy:'M9 9h12v12H9zM5 15H3V3h12v2',
  link:'M10 14l4-4M8 11l-4 4a3.5 3.5 0 0 0 5 5l4-4M11 8l4-4a3.5 3.5 0 0 1 5 5l-4 4',
  file:'M5 3h9l5 5v13H5zM14 3v6h5M9 13h6M9 17h4'
};
function icon(key) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
  for (const [attr,value] of Object.entries({viewBox:'0 0 24 24',fill:'none',stroke:'currentColor',
    'stroke-width':1.8,'stroke-linecap':'round','stroke-linejoin':'round','aria-hidden':true})) svg.setAttribute(attr,value);
  const path = document.createElementNS(svg.namespaceURI,'path');
  path.setAttribute('d',paths[key]);
  svg.append(path);
  return svg;
}
document.querySelectorAll('[data-icon]').forEach(el=>el.replaceWith(icon(el.dataset.icon)));
function el(tag, text, cls='') {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = cls;
  return node;
}
function size(n) {
  const unit = Math.min(4,Math.floor(Math.log2(Math.max(1,n))/10));
  return Number((n/1024**unit).toFixed(unit ? 1 : 0))+' '+['B','KB','MB','GB','TB'][unit];
}
let timer;
function toast(message) {
  clearTimeout(timer);
  $('toast').textContent = message;
  $('toast').hidden = false;
  timer = setTimeout(()=>$('toast').hidden=true,2700);
}
function click(id,fn) {
  $(id).onclick = async () => {
    try { await fn(); } catch(error) { toast(String(error)); }
  };
}

click('min',()=>win.minimize());
click('max',()=>win.toggleMaximize());
click('close',()=>win.close());
async function updateMax() {
  const full = await win.isMaximized();
  $('max').title = full ? '还原' : '最大化';
  $('max').setAttribute('aria-label',$('max').title);
  $('max').replaceChildren(icon(full ? 'restore' : 'max'));
}
win.onResized(updateMax);
updateMax();

let prefs, page='send', relay=false, job=null, exiting=false;
const selected = new Map(), records=[];
const nav = [...document.querySelectorAll('nav button')];
function show(next) {
  if (job && next!=='task') return toast('请先结束当前任务');
  page = next;
  for (const section of document.querySelectorAll('section')) section.hidden=section.id!==page;
  for (const btn of nav) btn.classList.toggle('active',btn.dataset.page===(job?.mode||page));
  if (page==='receive') $('code').focus();
  if (page==='history') renderRecords();
  updateActions();
}
nav.forEach(btn=>btn.onclick=()=>show(btn.dataset.page));
function updateActions() {
  const setup = !prefs?.base;
  $('begin').disabled = !setup && !selected.size;
  $('fetch').disabled = !setup && $('code').value.length!==6;
  $('begin').replaceChildren(setup?'设置服务器':'开始发送',icon('right'));
  $('fetch').replaceChildren(setup?'设置服务器':'接收文件',icon(setup?'right':'receive'));
  $('warning').hidden = page==='history'||!prefs?.base.startsWith('http://');
  $('settings').disabled=!!job;
  for(const btn of nav) btn.disabled=!!job && btn.dataset.page!==job.mode;
}
function configure(data) {
  prefs=data;
  $('host').textContent = data.base ? new URL(data.base).host : '尚未配置';
  $('settings').title = data.base||'设置服务器地址';
  $('folder').value = $('folder').title = data.folder;
  $('applyFolder').hidden=true;
  $('folder').scrollLeft=$('folder').scrollWidth;
  folderNote(data.fallback?'当前使用应用内的 Downloads 文件夹，可更改目录。':'');
  updateActions();
}
function folderNote(text, error=false) {
  $('folderNote').textContent=text;
  $('folderNote').hidden=!text;
  $('folderNote').classList.toggle('bad',error);
}
function note(text,cls='') {
  $('check').textContent=text;
  $('check').className=cls;
}
function editServer() {
  if(job) return;
  $('base').value=prefs?.base||'';
  note('建议使用 HTTPS');
  $('config').showModal();
  $('base').focus();
  $('base').select();
}
click('settings',editServer);
click('dismiss',()=>$('config').close());
$('base').oninput=()=>note($('base').value.startsWith('http://')?'HTTP 仅适合可信网络':'建议使用 HTTPS');
click('test',async()=>{
  const value=$('base').value;
  $('test').disabled=true;
  note('正在连接…');
  try {
    await invoke('test_server',{value});
    if ($('base').value===value) note('连接成功','ok');
  } catch(e) {
    if ($('base').value===value) note(String(e),'bad');
  } finally { $('test').disabled=false; }
});
$('serverForm').onsubmit=async e=>{
  e.preventDefault();
  try {
    configure(await invoke('set_server',{value:$('base').value}));
    $('config').close();
    toast('已保存服务器地址');
  } catch(e) { note(String(e),'bad'); }
};
let choosing=false;
function folderEdited() {
  $('applyFolder').hidden=$('folder').value===prefs?.folder;
  folderNote($('applyFolder').hidden?'':'按 Enter 或点击“应用”保存目录。');
}
$('folder').oninput=folderEdited;
$('folder').onkeydown=e=>{
  if(e.key==='Enter') $('applyFolder').click();
  if(e.key==='Escape') configure(prefs);
};
async function selectFolder(browse) {
  if(choosing||job) return false;
  const typed=browse?null:$('folder').value.trim().replace(/^"(.*)"$/,'$1');
  choosing=true;
  $('folder').readOnly=true;
  $('change').disabled=$('applyFolder').disabled=true;
  folderNote('');
  try {
    const result=await invoke('choose_folder',{typed});
    if(!result) {folderEdited();return false;}
    configure(result);
    folderNote('已设置保存目录');
    return true;
  } catch(e) {folderNote(String(e),true);return false;}
  finally {
    choosing=false;
    $('folder').readOnly=false;
    $('change').disabled=$('applyFolder').disabled=false;
  }
}
click('change',()=>selectFolder(true));
click('applyFolder',()=>selectFolder(false));

function fileRow(name, detail, symbol='file') {
  const row=el('div','','row file');
  const title=el('span',name,'filename');
  title.title=name;
  title.dir='auto';
  row.append(icon(symbol),title,el('small',detail));
  return row;
}
function renderFiles() {
  $('empty').hidden=!!selected.size;
  $('selection').hidden=!selected.size;
  $('drop').classList.toggle('filled',!!selected.size);
  const list=document.createDocumentFragment();
  let total=0;
  for (const [key,item] of selected) {
    total+=item.size;
    const row=fileRow(item.name,size(item.size));
    row.title=item.path;
    const remove=el('button','');
    remove.append(icon('close'));
    remove.title='移除 '+item.name;
    remove.onclick=()=>{selected.delete(key);renderFiles();};
    row.append(remove);
    list.append(row);
  }
  $('files').replaceChildren(list);
  $('count').textContent=selected.size?'已选 '+selected.size+' 个文件  ·  '+size(total):'尚未选择文件';
  updateActions();
}
function addFiles(items) {
  if(!items.length || job || document.querySelector('dialog[open]')) return;
  if (page!=='send') show('send');
  for(const item of items) selected.set(item.path,item);
  renderFiles();
}
for(const id of ['pick','add']) click(id,async()=>addFiles(await invoke('choose_files')));
click('clear',()=>{selected.clear();renderFiles();});
listen('added-files',e=>addFiles(e.payload));
listen('file-error',e=>toast(e.payload));
listen('hover-files',e=>$('drop').classList.toggle('hover',e.payload));
for (const id of ['relay','direct']) click(id,()=>{
  relay=id==='relay';
  $('relay').setAttribute('aria-pressed',relay);
  $('direct').setAttribute('aria-pressed',!relay);
});

function digits() {
  const code=$('code');
  code.value=code.value.replace(/\D/g,'').slice(0,6);
  Array.from(document.querySelectorAll('#digits b')).forEach((box,i)=>{
    box.textContent=code.value[i]||'';
    box.classList.toggle('caret',i===Math.min(5,code.selectionStart));
  });
  updateActions();
}
$('code').oninput=digits;
$('code').onfocus=digits;
$('code').onkeyup=digits;
$('code').onclick=e=>{
  const boxes=[...document.querySelectorAll('#digits b')];
  const hit=boxes.findIndex(box=>box.getBoundingClientRect().right>=e.clientX);
  const pos=hit<0?6:hit;
  $('code').setSelectionRange(pos,pos+1);
  digits();
};
$('code').onpaste=e=>{
  e.preventDefault();
  const text=e.clipboardData.getData('text').trim();
  const match=text.match(/[?&]c=(\d{6})(?!\d)/) || text.replace(/[\s-]/g,'').match(/^(\d{6})$/);
  if (!match) return toast('未找到六位取件码');
  $('code').value=match[1];
  digits();
};
$('code').onkeydown=e=>{if(e.key==='Enter') $('fetch').click();};
document.addEventListener('keydown',e=>{
  if (document.querySelector('dialog[open]')) return;
  if (e.key==='F5'||(e.ctrlKey && e.key.toLowerCase()==='r')) e.preventDefault();
  if (e.ctrlKey && e.key.toLowerCase()==='o' && !job) {
    e.preventDefault();
    $('pick').click();
  }
});
document.addEventListener('contextmenu',e=>{
  if (!e.target.matches('input,#number,#message')) e.preventDefault();
});

function renderRecords() {
  $('erase').hidden=!records.length;
  $('records').replaceChildren();
  if (!records.length) {
    const blank=el('div','','blank');
    blank.append(icon('history'),el('span','暂无传输记录'));
    $('records').append(blank);
  }
  for (const item of records) {
    const row=fileRow(item.title,item.time+'  ·  '+size(item.total),item.mode);
    row.append(el('small',item.result,item.failed?'bad':'ok'));
    $('records').append(row);
  }
}
click('erase',()=>{records.length=0;renderRecords();});

async function begin(mode) {
  if(job||choosing) return;
  if(!prefs?.base) return editServer();
  const sending=mode==='send';
  if(!sending && $('folder').value!==prefs.folder) {
    const requested=$('folder').value.trim().replace(/^"(.*)"$/,'$1');
    if(!await selectFolder(false)) return;
    if(requested!==prefs.folder) {
      folderNote('已更换目录，请确认位置后再开始接收');
      return;
    }
  }
  const request={paths:sending?[...selected.keys()]:[],code:sending?null:$('code').value,relay:sending && relay};
  job={mode, sending,folder:prefs.folder};
  $('change').disabled=true;
  try {
    if(!await invoke('start',request)) {
      job=null;
      if(await selectFolder(true)) folderNote('已选择目录，请确认位置后再开始接收');
      return;
    }
  }
  catch(e) {
    job=null;
    if (sending) throw e;
    folderNote(String(e),true);
    return;
  } finally { $('change').disabled=false; }
  show('task');
  $('stop').hidden=false;
  $('stop').disabled=false;
  $('finish').hidden=$('open').hidden=$('destination').hidden=true;
  $('manifest').replaceChildren();
  $('jobtitle').textContent=sending?'发送文件':'接收文件';
  $('message').className='';
  document.querySelector('.ticket').hidden=true;
  poll();
}
click('begin',()=>begin('send'));
click('fetch',()=>begin('receive'));
async function poll() {
  try {
    const p=await invoke('status');
    if (!p) throw Error('无法获取任务状态');
    job.state=p;
    draw(p);
    if (p.done) {
      if ($('confirm').open) $('confirm').close();
      if(exiting) {await win.close();return;}
      const title=p.names.length?(p.names[0]+(p.names.length>1?' 等 '+p.names.length+' 个文件':'')):'传输任务';
      const result=p.failed?(p.message==='已停止传输'?'已停止':'失败'):(job.sending&&p.relayed?'已上传':'已完成');
      records.unshift({title,result,mode:job.mode,total:p.total,failed:p.failed,
        time:new Date().toLocaleTimeString('zh-CN',{hour:'2-digit',minute:'2-digit',hour12:false})});
      records.splice(30);
      return;
    }
  } catch(error) {toast(String(error));}
  setTimeout(poll,180);
}
function draw(p) {
  const send=job.sending, ok=p.done&&!p.failed;
  const percent=ok?100:p.total?Math.min(100,Math.floor(100*p.transferred/p.total)):0;
  $('message').textContent=p.message;
  $('message').className=p.failed?'bad':ok?'ok':'';
  $('transport').textContent=p.relayed?'服务器中转':send&&relay?'先上传到服务器':'直连优先';
  $('percent').textContent=percent+'%';
  $('track').firstElementChild.style.width=percent+'%';
  $('bytes').textContent=size(ok?p.total:p.transferred)+' / '+size(p.total);
  $('speed').textContent=p.speed>0?size(p.speed)+'/s':'';
  document.querySelector('.ticket').hidden=!send||!p.code||p.failed||(ok&&!p.relayed);
  $('number').textContent=p.code;
  const manifest=JSON.stringify(p.names);
  if(job.manifest!==manifest) {
    $('manifest').replaceChildren(...p.names.map(name=>fileRow(name,'')));
    job.manifest=manifest;
  }
  $('stop').hidden=p.done;
  $('finish').hidden=!p.done;
  $('finish').textContent=p.failed?'返回':'完成';
  $('destination').hidden=$('open').hidden=send||!ok;
  if(!send&&ok) $('savedPath').textContent=job.folder;
}
for (const id of ['copy','share']) click(id,async()=>{
  const code=job.state.code;
  await navigator.clipboard.writeText(id==='copy'?code:prefs.base+'/#/receive?c='+code);
  toast(id==='copy'?'已复制取件码':'已复制分享链接');
});
click('copyPath',async()=>{
  await navigator.clipboard.writeText(job.folder);
  toast('已复制保存路径');
});
click('open',async()=>{
  $('open').disabled=true;
  try {await invoke('open_folder');}
  finally {$('open').disabled=false;}
});
click('finish',()=>{
  const {mode,state}=job;
  if (!state.done) return;
  if (!state.failed && job.sending) {selected.clear();renderFiles();}
  if (!state.failed && !job.sending) {$('code').value='';digits();}
  job=null;
  show(mode);
});
function confirmStop(close) {
  if ($('confirm').open) $('confirm').close();
  $('question').textContent=close?'停止传输并退出？':'停止传输？';
  $('abort').textContent=close?'停止并退出':'停止传输';
  $('confirm').showModal();
  $('keep').focus();
  $('abort').onclick=async()=>{
    $('confirm').close();
    exiting=close;
    $('stop').disabled=true;
    await invoke('cancel');
    if(close && job?.state?.done) await win.close();
  };
}
click('keep',()=>$('confirm').close());
click('stop',()=>confirmStop(false));
listen('confirm-exit',()=>confirmStop(true));
invoke('settings').then(configure).catch(e=>toast(String(e)));

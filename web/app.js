'use strict';
(() => {
  const $ = id => document.getElementById(id);
  const ids = ['status','status-label','total','count','scope','since','all-time','theme','total-download','session-label','percent','elapsed','target','progress','remaining','session-state','stop','notice','saved','run-mode'];
  const ui = Object.fromEntries(ids.map(id => [id, $(id)]));
  const hourFormat = new Intl.NumberFormat('en-US', {minimumFractionDigits:2, maximumFractionDigits:2});
  const dateFormat = new Intl.DateTimeFormat('en-US', {month:'short', day:'numeric', year:'numeric'});
  const themeNames = new Set(['studio','porcelain','obsidian','editorial','glass','blueprint','atelier']);
  const names = {starting:'Starting',running:'In progress',stopping:'Stopping',completed:'Completed',interrupted:'Stopped',failed:'Ended early'};
  let state = null, online = false, busy = false, pendingError = '', selectedDate = '';
  let generation = 0, pollPromise = null, frontDepth = 120;
  const panels = [];
  const storage = {
    get(key) {try {return localStorage.getItem(key);} catch {return null;}},
    set(key, value) {try {localStorage.setItem(key, value);} catch {/* Storage may be disabled. */}}
  };
  function hours(seconds) {return hourFormat.format(Math.max(0, Number(seconds) || 0) / 3600);}
  function hms(seconds) {
    const n = Number.isFinite(Number(seconds)) ? Math.max(0, Math.floor(Number(seconds))) : 0;
    const pad = x => String(x).padStart(2, '0');
    return `${pad(Math.floor(n/3600))}:${pad(Math.floor(n/60)%60)}:${pad(n%60)}`;
  }
  function localToday() {
    const d = new Date(), pad = n => String(n).padStart(2,'0');
    return `${d.getFullYear()}-${pad(d.getMonth()+1)}-${pad(d.getDate())}`;
  }
  function since() {return selectedDate ? new Date(`${selectedDate}T00:00:00`).toISOString() : null;}
  function scoped(path) {const value = since();return value ? `${path}?since=${encodeURIComponent(value)}` : path;}
  function applyTheme(value) {
    const theme = themeNames.has(value) ? value : 'studio';
    document.documentElement.dataset.theme = theme; ui.theme.value = theme;
    storage.set('sessions.theme.v2', theme);
  }
  applyTheme(storage.get('sessions.theme.v2'));
  ui.theme.addEventListener('change', () => applyTheme(ui.theme.value));
  ui['run-mode'].value = storage.get('sessions.mode') === 'max' ? 'max' : 'friendly';
  ui['run-mode'].addEventListener('change', () => storage.set('sessions.mode',ui['run-mode'].value));
  ui.since.max = localToday();
  function chooseRange(value) {
    selectedDate = value; ui.since.value = value;
    ui.since.closest('.range').classList.toggle('has-date', Boolean(value));
    ui['all-time'].setAttribute('aria-pressed',String(!value));
    ui['total-download'].href = scoped('/total.txt');
    generation++;render();void poll();
  }
  ui.since.addEventListener('change', () => {
    ui.since.max = localToday();
    const value = ui.since.value;
    if (!value || (ui.since.validity.valid && value <= localToday() && Number.isFinite(new Date(`${value}T00:00:00`).getTime()))) chooseRange(value);
    else {ui.since.reportValidity();ui.since.value = selectedDate;}
  });
  ui['all-time'].addEventListener('click', () => chooseRange(''));

  function render() {
    const active = state?.session, last = state?.last, session = active || last;
    $('simulation-label').hidden = !state?.demo;
    const mode = !online ? 'offline' : active ? active.status : !state?.available ? 'failed' : 'idle';
    ui.status.className = `status ${mode}`;
    ui['status-label'].textContent = !online ? (state ? 'Disconnected' : 'Connecting') : active ? (names[active.status] || 'Working') : !state.available ? 'Setup needed' : 'Ready';
    // Some servers normalize RFC3339 offsets/precision. Compare instants, not strings.
    const matched = state && (since() ? Date.parse(state.scope_since) === Date.parse(since()) : state.scope_since == null);
    const total = matched ? (state.scope_total ?? state.total) : null;
    const count = matched ? (state.scope_count ?? state.count) : null;
    const formatted = matched ? hours(total) : '—';
    ui.total.textContent = formatted;
    ui.total.parentElement.classList.toggle('compact-number',formatted.length > 10);
    ui.count.textContent = matched ? `${count} ${count === 1 ? 'session' : 'sessions'}` : (state ? 'Updating range…' : 'Connecting…');
    ui.scope.textContent = selectedDate ? `Since ${dateFormat.format(new Date(`${selectedDate}T00:00:00`))}` : 'All time';
    ui['session-label'].textContent = active || !last ? 'Current session' : 'Last session';
    ui.elapsed.textContent = hms(session?.elapsed);
    ui.target.textContent = session ? hms(session.target) : '--:--:--';
    const ratio = session?.target > 0 ? Math.min(100, Math.max(0, session.elapsed / session.target * 100)) : 0;
    ui.progress.value = session?.status === 'completed' ? 100 : ratio;
    ui.percent.textContent = `${session?.status === 'completed' ? 100 : Math.floor(ratio)}%`;
    ui.remaining.textContent = active ? (active.status === 'stopping' ? 'Finishing stop request…' : active.status === 'starting' ? 'Preparing session…' : `${hms(Math.max(0, Math.ceil(active.target-active.elapsed)))} remaining`) : last ? 'Session saved' : 'Ready when you are.';
    ui['session-state'].textContent = session ? names[session.status] || session.status : '';
    updateProfileButtons();
    ui.stop.disabled = busy || !online || !active || active.status === 'stopping';
    ui['run-mode'].disabled = busy || !!active;
    let message = pendingError;
    if (!message && !online) message = state ? 'Connection lost. Reopen the local service; the session may still be running.' : '';
    if (!message && online && !state.available && !active) message = 'Engine unavailable. See the local diagnostics for setup.';
    if (!message && online && !active && last?.status === 'failed') message = 'Session ended early. Details are saved in the local logs.';
    ui.notice.textContent = message;ui.notice.classList.toggle('error',Boolean(message));
    ui.saved.textContent = online ? 'Saved locally' : 'Local history';
    $('command-connection').textContent = online ? (active ? 'SESSION ACTIVE' : 'CONNECTED') : 'DISCONNECTED';
    $('command-send').disabled = busy || commandBusy;
  }
  async function request(path, body) {
    const controller = new AbortController(), timeout = setTimeout(() => controller.abort(), 12000);
    try {
      const options = {cache:'no-store',signal:controller.signal};
      if (body !== undefined) Object.assign(options,{method:'POST',headers:{'Content-Type':'application/json','X-Session-Token':state?.token || ''},body:JSON.stringify(body)});
      const response = await fetch(scoped(path),options);
      let result;
      try {result = await response.json();} catch {throw new Error('The local service returned an unreadable response.');}
      if (!response.ok) throw new Error(result.error || `Local request failed (${response.status}).`);
      return result;
    } finally {clearTimeout(timeout);}
  }
  async function poll() {
    if (busy) return;
    if (pollPromise) return pollPromise;
    const version = generation;
    pollPromise = (async () => {
      try {const next = await request('/api/status');if (!busy && version === generation) {state=next;online=true;}}
      catch {if (!busy && version === generation) online=false;}
      finally {pollPromise=null;render();if (version !== generation && !busy) void poll();}
    })();
    return pollPromise;
  }
  async function action(path, body) {
    if (busy) throw new Error('Another request is in progress. Try again.');
    if (!online || !state) throw new Error('The local service is not connected.');
    generation++;busy=true;pendingError='';render();
    try {state=await request(path,body);online=true;return state;}
    catch (error) {
      pendingError = error.name === 'AbortError' ? 'Request timed out. Checking the current session; do not resend yet.' : error.message;
      throw new Error(pendingError);
    } finally {busy=false;render();void poll();}
  }
  async function start(seconds) {
    if (!state?.available) throw new Error('The engine is not available. See local diagnostics.');
    if (state.session) throw new Error('A session is already active. Stop it before starting another.');
    return action('/api/start',{seconds,mode:ui['run-mode'].value});
  }
  async function stop() {
    const session=state?.session;
    if (!session) throw new Error('There is no active session.');
    if (session.status==='stopping') throw new Error('A stop request is already in progress.');
    return action('/api/stop',{id:session.id});
  }
  // Duration profiles are presentation preferences, independent of the session DB.
  const PROFILE_KEY='sessions.profiles.v1', MAX_PROFILES=12, MAX_MINUTES=720*60;
  const defaults=()=>[{id:'start5',name:'',minutes:300},{id:'start12',name:'',minutes:720}];
  const cleanName=value=>typeof value==='string'&&value.length<=40&&!/[\u0000-\u001f\u007f]/.test(value);
  function validProfiles(value) {
    return Array.isArray(value)&&value.length>=1&&value.length<=MAX_PROFILES&&
      value.every(p=>p&&typeof p==='object'&&typeof p.id==='string'&&/^(start5|start12|profile-[a-zA-Z0-9-]{1,64})$/.test(p.id)&&
        cleanName(p.name)&&p.name===p.name.trim()&&Number.isInteger(p.minutes)&&p.minutes>=1&&p.minutes<=MAX_MINUTES)&&
      new Set(value.map(p=>p.id)).size===value.length;
  }
  function readProfiles(raw) {
    try {const parsed=JSON.parse(raw);if(validProfiles(parsed))return parsed.map(({id,name,minutes})=>({id,name,minutes}));}
    catch {/* Recover from malformed or unavailable browser preferences. */}
    return defaults();
  }
  let profiles=readProfiles(storage.get(PROFILE_KEY)), draft=[], profileConflict=false;
  const editor=$('profile-editor'), rows=$('profile-rows'), editorError=$('profile-error');
  const durationLabel=minutes=>{
    const h=Math.floor(minutes/60),m=minutes%60;
    if(!m)return h===1?'1 hour':h+' hours';
    if(!h)return m===1?'1 minute':m+' minutes';
    return h+' h '+m+' min';
  };
  function updateProfileButtons() {
    const disabled=busy||!online||!state?.available||!!state?.session||commandBusy;
    $('profiles').querySelectorAll('.preset').forEach(button=>{button.disabled=disabled;});
  }
  function drawProfiles() {
    const fragment=document.createDocumentFragment();
    for(const profile of profiles){
      const button=$('profile-button-template').content.firstElementChild.cloneNode(true);
      button.id=profile.id;button.dataset.profile=profile.id;
      const duration=durationLabel(profile.minutes);
      button.querySelector('.profile-name').textContent=profile.name||duration;
      const detail=button.querySelector('.profile-duration');
      detail.hidden=!profile.name;detail.textContent=duration;
      button.setAttribute('aria-label','Start '+(profile.name?profile.name+' ('+duration+')':duration));
      button.addEventListener('click',()=>{void start(profile.minutes*60).catch(()=>{});});
      fragment.append(button);
    }
    $('profiles').replaceChildren(fragment);
  }
  function asDraft(list) {
    return list.map(p=>({id:p.id,name:p.name,hours:String(Math.floor(p.minutes/60)),minutes:String(p.minutes%60)}));
  }
  function profileError(message='') {
    editorError.textContent=message;editorError.hidden=!message;
  }
  function makeButton(text,label,action,disabled=false) {
    const button=document.createElement('button');button.type='button';button.className='profile-icon';
    button.textContent=text;button.setAttribute('aria-label',label);button.title=label;
    button.dataset.action=action;button.disabled=disabled;return button;
  }
  function draftField(item,index,key,title,type) {
    const label=document.createElement('label');label.className='profile-field';
    const caption=document.createElement('span');caption.textContent=title;
    const input=document.createElement('input');input.type=type;input.value=item[key];
    input.dataset.field=key;input.setAttribute('aria-label','Profile '+(index+1)+' '+title.toLowerCase());
    if(type==='number'){input.min='0';input.max=key==='hours'?'720':'59';input.step='1';input.inputMode='numeric';}
    else {input.maxLength=40;input.placeholder='Auto';input.autocomplete='off';}
    input.addEventListener('input',()=>{item[key]=input.value;if(!profileConflict)profileError();});
    label.append(caption,input);return label;
  }
  function drawDraft(focusIndex,focusAction) {
    const fragment=document.createDocumentFragment();
    draft.forEach((item,index)=>{
      const row=document.createElement('div');row.className='profile-row';row.dataset.profileIndex=String(index);
      const heading=document.createElement('div');heading.className='profile-row-head';
      const number=document.createElement('span');number.className='profile-row-number';number.textContent='Profile '+(index+1);
      const buttons=document.createElement('div');buttons.className='profile-row-actions';
      const up=makeButton('↑','Move profile '+(index+1)+' up','up',index===0);
      const down=makeButton('↓','Move profile '+(index+1)+' down','down',index===draft.length-1);
      const remove=makeButton('×','Remove profile '+(index+1),'remove',draft.length===1);
      function move(to,action) {
        [draft[index],draft[to]]=[draft[to],draft[index]];drawDraft(to,action);
      }
      up.addEventListener('click',()=>move(index-1,'up'));
      down.addEventListener('click',()=>move(index+1,'down'));
      remove.addEventListener('click',()=>{draft.splice(index,1);drawDraft(Math.min(index,draft.length-1),'name');});
      buttons.append(up,down,remove);heading.append(number,buttons);
      const fields=document.createElement('div');fields.className='profile-fields';
      fields.append(draftField(item,index,'name','Name','text'),draftField(item,index,'hours','Hours','number'),draftField(item,index,'minutes','Minutes','number'));
      row.append(heading,fields);fragment.append(row);
    });
    rows.replaceChildren(fragment);
    $('profile-count').textContent=draft.length+' / '+MAX_PROFILES;
    $('profile-add').disabled=draft.length>=MAX_PROFILES;
    if(!profileConflict)profileError();
    if(focusIndex!==undefined){
      const row=rows.children[focusIndex],control=row?.querySelector('[data-action="'+focusAction+'"]')||row?.querySelector('[data-field="name"]');
      if(control?.disabled)row.querySelector('[data-field="name"]').focus();else control?.focus();
    }
  }
  function openProfiles() {
    draft=asDraft(profiles);profileConflict=false;$('profile-save').disabled=false;profileError();drawDraft();
    editor.showModal();rows.querySelector('[data-field="name"]')?.focus();
  }
  $('manage-profiles').addEventListener('click',openProfiles);
  $('profile-close').addEventListener('click',()=>editor.close());
  $('profile-cancel').addEventListener('click',()=>editor.close());
  editor.addEventListener('close',()=>{draft=[];profileConflict=false;$('manage-profiles').focus({preventScroll:true});});
  $('profile-add').addEventListener('click',()=>{
    if(draft.length>=MAX_PROFILES)return;
    draft.push({id:'profile-'+crypto.randomUUID(),name:'',hours:'1',minutes:'0'});drawDraft(draft.length-1,'name');
  });
  $('profile-reset').addEventListener('click',()=>{draft=asDraft(defaults());drawDraft(0,'name');});
  $('profile-form').addEventListener('submit',e=>{
    e.preventDefault();
    if(profileConflict){profileError('Profiles changed in another tab. Close and reopen the editor before saving.');return;}
    const next=[];
    for(const [index,item] of draft.entries()){
      const name=item.name.trim(),h=Number(item.hours),m=Number(item.minutes);
      const fail=(message,key)=>{profileError('Profile '+(index+1)+': '+message);rows.children[index].querySelector('[data-field="'+key+'"]').focus();};
      if(!cleanName(name)){fail('Use a name of up to 40 characters without control characters.','name');return;}
      if(!/^\d+$/.test(item.hours)||!Number.isInteger(h)||h<0||h>720){fail('Hours must be a whole number from 0 to 720.','hours');return;}
      if(!/^\d+$/.test(item.minutes)||!Number.isInteger(m)||m<0||m>59){fail('Minutes must be a whole number from 0 to 59.','minutes');return;}
      const minutes=h*60+m;
      if(minutes<1||minutes>MAX_MINUTES){fail('Choose a duration from 1 minute to 720 hours.','hours');return;}
      next.push({id:item.id,name,minutes});
    }
    if(!validProfiles(next)){profileError('The profile list is invalid. Restore defaults or reopen the editor.');return;}
    const notice=$('profile-storage-notice');
    try {localStorage.setItem(PROFILE_KEY,JSON.stringify(next));notice.hidden=true;notice.textContent='';}
    catch {notice.textContent='Profiles applied for this page only. Browser storage is unavailable.';notice.hidden=false;}
    profiles=next;drawProfiles();render();editor.close();
  });
  window.addEventListener('storage',e=>{
    if(e.key!==PROFILE_KEY&&e.key!==null)return;
    profiles=readProfiles(e.key===null?null:e.newValue);drawProfiles();render();
    if(editor.open){profileConflict=true;$('profile-save').disabled=true;profileError('Profiles changed in another tab. Close and reopen the editor before saving.');}
  });
  drawProfiles();
  ui.stop.addEventListener('click', () => {void stop().catch(() => {});});

  // Floating surfaces are non-modal: the dashboard remains usable beside them.
  function floating(id, launcherId, defaultSize) {
    const panel=$(id), launcher=$(launcherId), header=panel.querySelector('.floating-head');
    const handle=panel.querySelector('.window-resize'), reset=panel.querySelector('.reset-window');
    let initialized=false, frame=null;
    const clamp=(v,min,max)=>Math.max(min,Math.min(v,Math.max(min,max)));
    function apply(rect) {
      const vw=document.documentElement.clientWidth,vh=window.innerHeight;
      const minH=350;
      const w=clamp(rect.width,Math.min(290,vw-16),vw-16),h=clamp(rect.height,Math.min(minH,vh-16),vh-16);
      const x=clamp(rect.left,8,vw-w-8),y=clamp(rect.top,8,vh-h-8);
      Object.assign(panel.style,{left:`${x}px`,top:`${y}px`,width:`${w}px`,height:`${h}px`,right:'auto',bottom:'auto'});
      initialized=true;
    }
    function initial() {
      const w=Math.min(defaultSize[0],document.documentElement.clientWidth-24),h=Math.min(defaultSize[1],window.innerHeight-100);
      apply({left:document.documentElement.clientWidth-w-18,top:Math.max(12,window.innerHeight-h-80),width:w,height:h});
    }
    function raise() {panel.style.zIndex=String(++frontDepth);}
    function open(value) {
      if (value===!panel.hidden) return;
      panel.hidden=!value;launcher.setAttribute('aria-expanded',String(value));
      if (value) {if(!initialized)initial();else apply(panel.getBoundingClientRect());raise();$('command-input').focus({preventScroll:true});}
      else if (panel.contains(document.activeElement)) launcher.focus({preventScroll:true});
    }
    launcher.addEventListener('click',()=>open(panel.hidden));
    panel.querySelector('.close-window').addEventListener('click',()=>open(false));
    reset.addEventListener('click',initial);
    panel.addEventListener('pointerdown',raise);
    window.addEventListener('resize',()=>{if(!panel.hidden)apply(panel.getBoundingClientRect());});
    function track(element,resize) {
      element.addEventListener('pointerdown', e=>{
        if(e.button!==0 || (!resize&&e.target.closest('button,select,input,a')))return;
        const rect=panel.getBoundingClientRect(),sx=e.clientX,sy=e.clientY;
        element.setPointerCapture(e.pointerId);e.preventDefault();
        const move=ev=>{
          if(ev.pointerId!==e.pointerId)return;
          const dx=ev.clientX-sx,dy=ev.clientY-sy;
          const next=resize?{left:rect.left,top:rect.top,width:Math.min(rect.width+dx,document.documentElement.clientWidth-rect.left-8),height:Math.min(rect.height+dy,window.innerHeight-rect.top-8)}:{left:rect.left+dx,top:rect.top+dy,width:rect.width,height:rect.height};
          if(frame!==null)cancelAnimationFrame(frame);
          frame=requestAnimationFrame(()=>{frame=null;apply(next);});
        };
        const end=()=>element.removeEventListener('pointermove',move);
        element.addEventListener('pointermove',move);element.addEventListener('lostpointercapture',end,{once:true});
      });
      element.addEventListener('keydown', e=>{
        if(e.target!==element || !['ArrowUp','ArrowDown','ArrowLeft','ArrowRight'].includes(e.key))return;
        e.preventDefault();const n=e.shiftKey?32:8,dx=e.key==='ArrowLeft'?-n:e.key==='ArrowRight'?n:0,dy=e.key==='ArrowUp'?-n:e.key==='ArrowDown'?n:0;
        const r=panel.getBoundingClientRect();apply({left:r.left+(resize?0:dx),top:r.top+(resize?0:dy),width:r.width+(resize?dx:0),height:r.height+(resize?dy:0)});
      });
    }
    track(header,false);track(handle,true);panels.push({panel,open});
    return {open};
  }
  document.addEventListener('keydown',e=>{
    if(e.key!=='Escape'||editor.open)return;
    const open=panels.filter(x=>!x.panel.hidden).sort((a,b)=>Number(b.panel.style.zIndex)-Number(a.panel.style.zIndex));
    if(open.length){e.preventDefault();open[0].open(false);}
  });

  const log=$('command-log'),input=$('command-input');
  let commandBusy=false,commandHistory=[],historyIndex=0;
  function say(text,role='system') {
    const row=document.createElement('div');row.className=`command-message ${role}`;
    const tag=document.createElement('div');tag.className='command-tag';tag.textContent=role==='user'?'YOU':role==='error'?'NOTICE':'SESSIONS';
    const body=document.createElement('div');body.textContent=text;row.append(tag,body);log.append(row);
    while(log.children.length>80)log.firstElementChild.remove();log.scrollTop=log.scrollHeight;
  }
  say('Ready when you are. Try start 24, stop, or status. Type help for the full command list.');
  floating('command-panel','command-launcher',[410,510]);
  $('command-form').addEventListener('submit',async e=>{
    e.preventDefault();const raw=input.value.trim();if(!raw||commandBusy)return;
    input.value='';say(raw,'user');commandHistory.push(raw);if(commandHistory.length>30)commandHistory.shift();historyIndex=commandHistory.length;
    const command=raw.toLowerCase();
    if(command==='clear'){log.replaceChildren();say('Chat cleared. Your saved session history is unchanged.');return;}
    if(command==='help'){say('start <hours> — begin a session, e.g. start 24 or start 2.5\nstop — stop the active session\nstatus — current session and total hours\nclear — clear this chat only\n\nDuration: 1 minute to 720 hours. The selected session mode also applies here.');return;}
    if(!/^start\s+(\d+(?:\.\d+)?|\.\d+)$/.test(command)&&command!=='stop'&&command!=='status'){say('Unknown command. Type help.','error');return;}
    commandBusy=true;render();
    try {
      await poll();
      if(!online||!state)throw new Error('The local service is not connected.');
      if(command==='status') {
        const s=state.session;say((s?`${(names[s.status]||s.status).toUpperCase()} · ${hms(s.elapsed)} / ${hms(s.target)}`:'IDLE · No active session.')+`\nAll-time total: ${hours(state.total)} h`);
      } else if(command==='stop') {
        await stop();say('Stop requested. Waiting for the session to finish.');
      } else {
        const value=Number(command.split(/\s+/)[1]),seconds=Math.round(value*3600);
        if(!Number.isFinite(value)||seconds<60||seconds>2592000)throw new Error('Choose a duration from 1 minute to 720 hours.');
        await start(seconds);say(`Start accepted · ${hms(seconds)} target.\n${ui['run-mode'].value==='friendly'?'Desktop friendly':'Maximum'} mode.`);
      }
    } catch(error) {say(error.message||'Command failed.','error');}
    finally {commandBusy=false;render();if(!$('command-panel').hidden)input.focus({preventScroll:true});}
  });
  document.querySelectorAll('[data-command]').forEach(button=>button.addEventListener('click',()=>{input.value=button.dataset.command;input.focus();}));
  input.addEventListener('keydown',e=>{
    if(e.isComposing)return;
    if(e.key==='ArrowUp'){e.preventDefault();historyIndex=Math.max(0,historyIndex-1);input.value=commandHistory[historyIndex]||'';}
    if(e.key==='ArrowDown'){e.preventDefault();historyIndex=Math.min(commandHistory.length,historyIndex+1);input.value=commandHistory[historyIndex]||'';}
  });

  function focus(){ui.since.max=localToday();void poll();}
  window.addEventListener('focus',focus);
  document.addEventListener('visibilitychange',()=>{if(!document.hidden)focus();});
  chooseRange('');
  setInterval(()=>{if(!document.hidden){ui.since.max=localToday();void poll();}},1000);
})();

import { knob, icon, node } from '../home-dom.ts';
import { assets, license } from 'virtual:bridge-companion';
import { petStage, petThumb } from './petstage.js';
import {
  people, team, defaultSet, costume, furniture, storageKey, readChoices, initialSeat,
  petKeys, animalTypes, petModes, petDefault,
  type Choice, type Piece, type Seat,
} from './clothes.ts';
import { createStage, paintPortrait } from './stage.js';
import { attachFeedback } from './controls.js';
import './portrait.css';

interface Places {
  root: HTMLElement; art: HTMLElement; dock: HTMLElement; name: HTMLElement; persona: HTMLElement; tools: HTMLElement;
}

export function mountPortrait({root,art,dock,name,persona,tools}: Places) {
  let raw = null;
  try { raw = localStorage.getItem(storageKey); } catch { /* 临时偏好 */ }
  let saved = readChoices(raw);
  let fitting: Choice | null = null;
  let timer = 0;
  const pick = () => fitting ?? saved;
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const enabled = () => pick().motion === 'live' || (pick().motion === 'system' && !reduced.matches);
  const hasPets=!!assets['animals.k2d'];
  const pet = hasPets ? petStage(node('button','vb-pet'),enabled) : null;
  const note = node('span','vb-greeting');
  note.setAttribute('role','status');
  const status = node('small','vb-backend');
  const dialog = node('dialog','vb-dress');
  dialog.setAttribute('aria-labelledby','vb-dress-title');
  const stage = createStage(pick, mode => {
    root.dataset.renderer = mode;
    status.textContent = ({webgpu:'WebGPU',webgl2:'WebGL 2',loading:'加载中',still:'静态',fallback:'图形不可用，已改用静态画面'} as Record<string,string>)[mode];
  });
  const choose = knob('换同伴','',()=>open(false));
  choose.prepend(icon('M15 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M3 21v-1a8 8 0 0 1 15-4m-1 5 1-3 4-4 1 1-4 5-2 1',15));
  const wave = knob('','vb-wave',()=>greet());
  wave.setAttribute('aria-label','打招呼');
  wave.title = '打招呼';
  wave.append(icon('M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0M8 14q4 6 8 0M9 9v1m6-1v1',17));
  persona.append(choose,wave);
  persona.before(note);
  const motion = knob('动效','',()=>open(true));
  motion.prepend(icon('M2 12c3-9 7-9 10 0s7 9 10 0M3 5l2 2m12 10 3 2',15));
  tools.insertBefore(motion,tools.lastElementChild);

  const dockImage = node('span','vb-mini-art');
  const miniName = node('span');
  const dockButton = knob('','vb-mini',()=>open(false));
  dockButton.append(dockImage,miniName);
  const fold = knob('','vb-fold',()=>{
    saved.dock = saved.dock === 'show' ? 'hide' : 'show';
    save();
    seat();
  });
  dock.append(dockButton,fold);

  const preview = node('section','vb-fitting');
  const previewImage = node('div','vb-fitting-art');
  const who = node('strong');
  const intro = node('p');
  const greetTry = knob('打招呼','',()=>greet());
  const caption = node('div','vb-fitting-caption');
  caption.append(who,intro,greetTry);
  preview.append(previewImage,caption);
  const board = node('section','vb-wardrobe');
  const head = node('header');
  const title = node('h2','','选择同伴');
  title.id = 'vb-dress-title';
  function close() {
    dialog.close();
    finish();
  }
  function finish() {
    if (dialog.open || !fitting) return;
    fitting=null;
    refreshControls?.(); seat(); stage.cue('nod');
  }
  const exit = knob('','vb-close',close);
  exit.setAttribute('aria-label','关闭选择同伴');
  exit.append(icon('M5 5l14 14M5 19L19 5'));
  head.append(title,status,exit);
  const cast = node('div','vb-people');
  const portraits = people.map(id=>{
    const thumb = node('span','vb-thumb');
    thumb.dataset.role='thumb';
    const option = knob('','',()=>{ if (fitting) { fitting.id=id; update(); } });
    option.append(thumb,node('span','',team[id].name));
    option.dataset.person=id;
    cast.append(option);
    return { id,thumb,option };
  });
  const tabs = node('div','vb-dress-tabs');
  tabs.setAttribute('role','tablist');
  tabs.setAttribute('aria-label','同伴设置');
  const clothes = node('section','vb-outfit');
  const room = node('section','vb-outfit');
  const controls: {key:Piece|Seat; value:string; item:HTMLButtonElement}[] = [];
  function group(target: HTMLElement, key: Piece|Seat, field: {name:string; values:Record<string,string>}) {
    const row=node('div','vb-decision');
    row.setAttribute('role','group');
    row.setAttribute('aria-label',field.name);
    row.append(node('span','',field.name));
    const choices=node('div');
    for (const [value,label] of Object.entries(field.values)) {
      const item = knob(label,'',()=>{
        if (!fitting) return;
        if (Object.hasOwn(costume,key)) fitting.clothes[fitting.id][key as Piece]=value;
        else fitting[key as Seat]=value;
        update();
      });
      item.dataset.setting=key;
      item.dataset.value=value;
      choices.append(item);
      controls.push({key,value,item});
    }
    row.append(choices);
    target.append(row);
  }
  for (const key of ['frames','ear','pin'] as const) group(clothes,key,costume[key]);
  group(room,'scene',costume.scene);
  for (const key of Object.keys(furniture) as Seat[]) group(room,key,furniture[key]);
  const pets=node('section','vb-outfit');
  const grid=node('div','vb-pet-grid');
  const aboutPet=node('p','vb-keep');
  const options=petKeys.map(key=>{
    const type=animalTypes[key];
    const tile=knob('','',()=>{
      if (!fitting) return;
      fitting.pet=key;
      if (fitting.petMode==='off') fitting.petMode='active';
      update();
    });
    tile.dataset.pet=key;
    const thumb=node('canvas');
    thumb.width=thumb.height=146;
    thumb.setAttribute('aria-hidden','true');
    tile.append(thumb,node('strong','',type.name),node('small','',type.breed));
    grid.append(tile);
    return {key,tile,thumb};
  });
  const modeRow=node('div','vb-decision');
  modeRow.setAttribute('role','group');
  modeRow.setAttribute('aria-label','小伙伴状态');
  const modes=node('div');
  modeRow.append(node('span','',petModes.name),modes);
  for (const [value,label] of Object.entries(petModes.values)) {
    const item=knob(label,'',()=>{
      if (fitting) { fitting.petMode=value; update(); }
    });
    item.dataset.setting='petMode';
    item.dataset.value=value;
    modes.append(item);
  }
  pets.append(grid,modeRow,aboutPet);
  const panels = hasPets ? [clothes,room,pets] : [clothes,room];
  let drawn=false;
  const labels = ['配饰','座位、窗景与动效','小伙伴'].slice(0,panels.length).map((text,index)=>{
    const item=knob(text,'',()=>switchTab(index));
    item.id='vb-dress-tab-'+index;
    item.setAttribute('role','tab');
    const panel=panels[index];
    panel.id='vb-outfit-'+index;
    panel.setAttribute('role','tabpanel');
    panel.setAttribute('aria-labelledby',item.id);
    item.setAttribute('aria-controls',panel.id);
    tabs.append(item);
    return item;
  });
  function switchTab(index: number) {
    if (index===2 && !drawn) {
      drawn=true;
      for (const {key,thumb} of options) void petThumb(thumb,key);
    }
    panels.forEach((panel,i)=>{
      panel.hidden=index!==i;
      labels[i].setAttribute('aria-selected',String(index===i));
      labels[i].tabIndex=index===i?0:-1;
    });
  }
  tabs.onkeydown=e=>{
    if (!['ArrowLeft','ArrowRight','End','Home'].includes(e.key)) return;
    e.preventDefault();
    const current=panels.findIndex(p=>!p.hidden);
    const n=panels.length;
    const i=e.key==='Home'?0:e.key==='End'?n-1:(current+(e.key==='ArrowLeft'?-1:1)+n)%n;
    switchTab(i); labels[i].focus();
  };
  const hint=node('p','vb-keep','每位同伴分别记住配饰和窗景，只保存在本机。不会更改账号或执行器。');
  const about=node('details','vb-license');
  about.append(node('summary','','播放器许可 · live2d-forge'),node('pre','',license));
  clothes.append(hint,about);
  const demo=node('div','vb-demo');
  for (const [gesture,label] of [['blink','眨眼'],['nod','点头'],['speak','回应']]) {
    demo.append(knob(label,'',()=>stage.cue(gesture)));
  }
  room.append(demo);
  const foot=node('footer');
  const restore=knob('恢复这套','',()=>{
    if (!fitting) return;
    if (!clothes.hidden) fitting.clothes[fitting.id]=defaultSet(fitting.id);
    else if (hasPets && !pets.hidden) Object.assign(fitting,petDefault);
    else {
      fitting.clothes[fitting.id].scene=team[fitting.id].scene;
      Object.assign(fitting,initialSeat);
    }
    update();
  });
  foot.append(restore,knob('取消','',close),knob('选用','vb-primary',()=>{
    if (!fitting) return;
    saved=fitting;
    save();
    close();
  }));
  const body=node('div','vb-options');
  body.append(cast,tabs,...panels);
  board.append(head,body,foot);
  dialog.append(preview,board);
  root.parentElement!.append(dialog);
  let refreshControls: (() => void) | undefined;
  void attachFeedback(root,dialog,enabled).then(sync=>{ refreshControls=sync; }).catch(()=>{});
  art.dataset.role='art';
  previewImage.dataset.role='crewStage';
  function save() {
    try { localStorage.setItem(storageKey,JSON.stringify(saved)); }
    catch { notify('已选用。当前窗口无法保存外观。'); }
  }
  function notify(text:string) {
    window.clearTimeout(timer);
    note.textContent=text;
    timer=window.setTimeout(()=>{note.textContent='';},3500);
  }
  function greet() {
    const text=team[pick().id].intro;
    if (fitting) intro.textContent=text;
    else notify(text);
    stage.cue('hello'); pet?.greet();
  }
  function open(settings:boolean) {
    if (dialog.open) return;
    fitting=structuredClone(saved);
    dialog.dataset.theme=root.dataset.theme;
    switchTab(settings ? 1 : 0);
    dialog.showModal();
    update();
    if (settings) labels[1].focus(); else portraits.find(p=>p.id===pick().id)?.option.focus();
  }
  function update() {
    const value=pick();
    who.textContent=team[value.id].name;
    intro.textContent=team[value.id].intro;
    for (const {id,thumb,option} of portraits) {
      option.setAttribute('aria-pressed',String(value.id===id));
      paintPortrait(thumb,{...value,id});
    }
    for (const {key,value:choice,item} of controls) {
      const selected=Object.hasOwn(costume,key) ? value.clothes[value.id][key as Piece] : value[key as Seat];
      item.setAttribute('aria-pressed',String(selected===choice));
    }
    for (const {key,tile} of options) tile.setAttribute('aria-pressed',String(value.pet===key));
    modes.querySelectorAll('button').forEach(b=>b.setAttribute('aria-pressed',String(b.dataset.value===value.petMode)));
    aboutPet.textContent=animalTypes[value.pet].note;
    demo.querySelectorAll('button').forEach(b=>{ b.disabled=!enabled(); });
    refreshControls?.();
    seat();
  }
  function seat() {
    const person=team[saved.id];
    name.textContent=person.name;
    miniName.textContent=person.name;
    root.dataset.seat=saved.seat;
    dock.dataset.size=saved.dock;
    dockButton.setAttribute('aria-label','更换同伴 · '+person.name);
    const small = saved.dock==='hide';
    dockImage.dataset.role=small?'avatar':'miniActor';
    fold.textContent=small?'展开':'收起';
    fold.setAttribute('aria-expanded',String(!small));
    const host=dialog.open?previewImage:art.clientWidth?art:dockImage.clientWidth?dockImage:null;
    stage.seat(host,enabled());
    pet?.seat(dialog.open?preview:host===art?art.parentElement:null,pick());
    if (dialog.open) {
      const base=art.clientWidth?art:dockImage;
      if (base.clientWidth) paintPortrait(base,saved);
    }
  }
  // Esc 的 close 事件是异步的，不能清掉随即打开的新一轮试穿。
  dialog.addEventListener('close',finish);
  reduced.addEventListener('change',update);
  const watch=new ResizeObserver(()=>{ if (dialog.open) update(); else seat(); });
  for (const box of [art,dockImage,previewImage]) watch.observe(box);
  seat();
  return { seat, cue:stage.cue };
}

// 衣饰和窗景按角色保存，共用座位和取景。与账号、项目、任务各自独立。
export const team={
 lin:{name:'林澈',intro:'灯亮了，一起看下一步吧。',mood:'守灯人',scene:'rain',frames:'none',ear:'drop',pin:'none',tempo:.94,angle:.65,depth:.64,
  anchors:{near:[1206,447],far:[1397,487],bridge:[1326,480],earTop:[965,484],earMid:[962,526],lobe:[986,588],pin:[759,1143]}},
 nan:{name:'南枝',intro:'慢慢来，我在这儿。',mood:'旅行档案师',scene:'room',frames:'gold',ear:'pearl',pin:'none',tempo:1.05,angle:.40,depth:.59,
  anchors:{near:[1185,684],far:[1318,720],bridge:[1278,710],earTop:[927,628],earMid:[930,664],lobe:[939,721],pin:[753,1283]}},
 lu:{name:'陆屿',intro:'从刚才停下的地方继续。',mood:'轨道工程师',scene:'harbor',frames:'ink',ear:'comms',pin:'none',tempo:.87,angle:1.3,depth:.55,
  anchors:{near:[1198,425],far:[1320,454],bridge:[1280,445],earTop:[964,384],earMid:[945,435],lobe:[973,480],pin:[766,1182]}},
 su:{name:'苏禾',intro:'留点空隙，想好再动手。',mood:'星图绘师',scene:'dusk',frames:'none',ear:'pearl',pin:'orbit',tempo:.80,angle:.65,depth:.60,
  anchors:{near:[1186,524],far:[1348,496],bridge:[1290,513],earTop:[902,491],earMid:[929,527],lobe:[948,575],pin:[869,1377]}}
}
export const costume={
 frames:{name:'镜框',values:{none:'不戴',gold:'香槟金',ink:'墨黑'}},
 ear:{name:'耳饰',values:{none:'不戴',pearl:'珍珠',drop:'水滴',comms:'耳机'}},
 pin:{name:'胸针',values:{none:'不戴',sail:'风帆',leaf:'枝叶',orbit:'星轨'}},
 scene:{name:'窗景',values:{rain:'雨夜',room:'晴窗',harbor:'海港',dusk:'暮色'}}
}
export const furniture={
 seat:{name:'座位',values:{left:'坐左边',right:'坐右边'}},
 crop:{name:'距离',values:{desk:'同桌',near:'近景'}},
 attention:{name:'视线',values:{work:'看任务',read:'低头阅读'}},
 motion:{name:'动效',values:{system:'跟随系统',live:'开启',still:'静止'}},
 dock:{name:'工作时',values:{show:'留在侧栏',hide:'仅头像'}}
}

export const animalTypes={
 tabby:{name:'栗子',breed:'狸花猫',kind:'cat',note:'喜欢坐在键盘旁，看到指针会歪头。'},
 ink:{name:'墨点',breed:'黑猫',kind:'cat',note:'夜里陪你看稿，等久了会打个盹。'},
 shiba:{name:'麦麦',breed:'柴犬',kind:'dog',note:'一听到招呼，卷尾巴就开始摇。'},
 goldie:{name:'布丁',breed:'金毛',kind:'dog',note:'见到你回来，两只软耳朵会跟着跳。'},
 samoyed:{name:'雪团',breed:'萨摩耶',kind:'dog',note:'尾巴摇得慢悠悠，一打招呼就笑弯了眼。'},
 collie:{name:'小满',breed:'边牧',kind:'dog',note:'歪着脑袋跟着光标走，偶尔朝你眨一只眼。'}
}

export const petModes = { name:'状态', values:{active:'陪着我',rest:'打个盹',off:'不显示'} };
export const petKeys = Object.keys(animalTypes) as (keyof typeof animalTypes)[];
type Pet = keyof typeof animalTypes;
export const petDefault = {pet: 'tabby' as Pet, petMode: 'active'};
export const people = Object.keys(team) as (keyof typeof team)[];
export type Piece = keyof typeof costume;
export type Seat = keyof typeof furniture;
export type Person = keyof typeof team;
export type Clothes = Record<Piece,string>;
export type Choice = Record<Seat,string> & typeof petDefault & { id: Person; clothes: Record<Person,Clothes> };
export const initialSeat = { seat:'left', crop:'desk', attention:'work', dock:'show', motion:'system' };
export const storageKey = 'bridge.companion.v1';

export function defaultSet(id: Person): Clothes {
  const { scene, frames, ear, pin } = team[id];
  return { scene, frames, ear, pin };
}

// 逐项取已知值。旧形状、损坏的存储和其他字段均不进入偏好或资源路径。
export function readChoices(raw: string | null): Choice {
  let saved: Choice | undefined;
  try { saved = JSON.parse(raw || '{}'); } catch { /* 使用默认穿搭 */ }
  const result: Choice = { ...initialSeat, ...petDefault, id: saved && people.includes(saved.id) ? saved.id : 'lin',
    clothes: { lin:defaultSet('lin'), nan:defaultSet('nan'), lu:defaultSet('lu'), su:defaultSet('su') } };
  for (const key of Object.keys(furniture) as Seat[]) {
    const value = saved?.[key];
    if (typeof value === 'string' && Object.hasOwn(furniture[key].values,value)) result[key] = value;
  }
  if (saved && petKeys.includes(saved.pet)) result.pet = saved.pet;
  if (typeof saved?.petMode === 'string' && Object.hasOwn(petModes.values,saved.petMode)) result.petMode = saved.petMode;
  for (const person of people) {
    for (const key of Object.keys(costume) as Piece[]) {
      const value = saved?.clothes?.[person]?.[key];
      if (typeof value === 'string' && Object.hasOwn(costume[key].values,value)) result.clothes[person][key] = value;
    }
  }
  return result;
}

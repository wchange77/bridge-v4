// 衣饰和窗景按角色保存，共用座位和取景。与账号、项目、任务各自独立。
export const team={
 lin:{name:'林澈',intro:'一起看下一步。',scene:'rain',frames:'none',ear:'drop',pin:'sail',tempo:.94,angle:1.2,depth:.65,
  anchors:{near:[1260,637],far:[1430,673],bridge:[1369,665],earTop:[927,571],earMid:[922,621],lobe:[953,697],pin:[849,1310]}},
 nan:{name:'南枝',intro:'慢慢来，我在这儿。',scene:'room',frames:'gold',ear:'pearl',pin:'leaf',tempo:1.05,angle:.5,depth:.58,
  anchors:{near:[1204,705],far:[1388,649],bridge:[1321,679],earTop:[965,707],earMid:[947,744],lobe:[971,800],pin:[832,1210]}},
 lu:{name:'陆屿',intro:'从刚才停下的地方继续。',scene:'harbor',frames:'ink',ear:'comms',pin:'none',tempo:.87,angle:1.3,depth:.55,
  anchors:{near:[1230,524],far:[1374,492],bridge:[1322,507],earTop:[972,486],earMid:[951,541],lobe:[974,602],pin:[780,1321]}},
 su:{name:'苏禾',intro:'留点空隙，想好再动手。',scene:'dusk',frames:'none',ear:'pearl',pin:'orbit',tempo:.80,angle:.8,depth:.52,
  anchors:{near:[1120,583],far:[1290,538],bridge:[1232,557],earTop:[835,535],earMid:[802,581],lobe:[836,655],pin:[720,1220]}}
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

export const people = Object.keys(team) as (keyof typeof team)[];
export type Piece = keyof typeof costume;
export type Seat = keyof typeof furniture;
export type Person = keyof typeof team;
export type Clothes = Record<Piece,string>;
export type Choice = Record<Seat,string> & { id: Person; clothes: Record<Person,Clothes> };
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
  const result: Choice = { ...initialSeat, id: saved && people.includes(saved.id) ? saved.id : 'lin',
    clothes: { lin:defaultSet('lin'), nan:defaultSet('nan'), lu:defaultSet('lu'), su:defaultSet('su') } };
  for (const key of Object.keys(furniture) as Seat[]) {
    const value = saved?.[key];
    if (typeof value === 'string' && Object.hasOwn(furniture[key].values,value)) result[key] = value;
  }
  for (const person of people) {
    for (const key of Object.keys(costume) as Piece[]) {
      const value = saved?.clothes?.[person]?.[key];
      if (typeof value === 'string' && Object.hasOwn(costume[key].values,value)) result.clothes[person][key] = value;
    }
  }
  return result;
}

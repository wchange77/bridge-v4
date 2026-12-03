// 页面之间递东西（计划 4.4：页面不互相 import）：先放下，目标页画的时候取走。页面按需载入，放的时候目标页可能还没载入。
const box = {};
export const put = (k, v) => { box[k] = v; };
export const take = (k) => { const v = box[k]; delete box[k]; return v; };

// 舰桥前端的词表（总计划 M7；整张表见 docs/decisions/2026-11-11-词表.md）。界面上的字放这里，新结构的页面只引用；没搬的老页面先在原地改字，搬的时候换成引用。
// 规矩：标题说是什么；说明一行、说能用它做什么（实现细节收进详情 / 悬停）；按钮是动词；数字带单位或标签；时间说"几分钟前"。
export const T = {
  loading: "读取中…",
  notLoaded: "还没有读取。",
  refresh: "刷新",
  copy: "复制",
  copied: "复制了",
  copyFail: "复制不了：手动选中复制",
  confirm: (what) => `确认：${what}`,
  failed: (what, e) => `${what}没成：${e}`,
  // 一个意思全站一个说法
  urgency: "紧急程度",
  now: "现在处理",
  digest: "不急",
  watch: "先看着",
  updated: "更新于",
  asked: (n, max) => `已问 ${n} 次（上限 ${max}）`,
  online: "在线",
  offline: "离线",
  stop: "停",
  end: "结束",
  approve: "允许",
  deny: "不允许",
};

// 旧说法：static/ 里不许再出现（selftest 和 tools/text_scan.py --retired 查；注释不算）
export const RETIRED = ["现在要管", "进摘要", "分诊", "数据生成于", "调用 ${"];

export function ago(ts) {   // 秒级时间戳 → 「3 分钟前」
  if (!ts) return "—";
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 90) return Math.round(s) + " 秒前";
  if (s < 5400) return Math.round(s / 60) + " 分钟前";
  if (s < 172800) return Math.round(s / 3600) + " 小时前";
  if (s < 86400 * 60) return Math.round(s / 86400) + " 天前";
  return new Date(ts * 1000).toLocaleDateString("zh-CN");
}

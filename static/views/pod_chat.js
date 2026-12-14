const MENTION = /(?:^|[^a-z0-9_@])@bot(?:$|[^a-z0-9_-])/i;
const RECALL_RE = /\brc-[0-9a-f]{16}\b/g;
const STATUS = { offered: "待接单", accepted: "已接单", returned: "已验收" };
const WORK_ID = /^wk-\d{8}-\d{4}-[0-9a-f]{4}$/;
export const CHAT_PAGE_SIZE = 60;

export function chatPage(rows) {
  const source = Array.isArray(rows) ? rows : [];
  return { messages:source.slice(-CHAT_PAGE_SIZE), hasEarlier:source.length > CHAT_PAGE_SIZE };
}

export function publicReceipt(message) {
  const first = typeof message?.text === "string" ? message.text.slice(0,120).trimStart().split(/\s+/,1)[0] : "";
  const work = WORK_ID.test(first) ? first : "";
  return { id:Number.isSafeInteger(message?.id) ? message.id : 0, kind:"receipt",
    created_at:Number.isFinite(message?.created_at) ? message.created_at : 0,
    work, text:work ? work + " · 验收通过" : "验收通过" };
}

export function topicMatches(row, mode, cards, bots, failed) {
  if (mode === "gold") return cards.some((card) => card.thread_id === row.id);
  if (mode === "bot") return row.has_bot === true || bots.has(row.id);
  if (mode === "todo") return row.pending === true || failed.has(row.id) ||
    cards.some((card) => card.thread_id === row.id && ["offered","accepted"].includes(card.status));
  return true;
}

export function createChatDrafts() {
  return { drafts:new Map(), attempts:new Map(), failed:new Set(), pins:new Set() };
}

const PROOF_LABELS = ["提交祖先链", "验收测试", "变更范围", "独立复核"];
const OP_LABELS = { strike: "划掉", comment: "批注", insert: "新增" };
const HANDOVER_STATUS = { draft: "草稿", in_review: "审批中", finalized: "已定稿" };
const DECISION_LABELS = { pending: "待定", accepted: "已接受", rejected: "已驳回" };

const stylesheet = `
  /* 与 vessel.css 同一套黑曜石语义色（经 --vs-* 继承，独立挂载时用后备值）。
     含文字的元素只用纯色底、不设 opacity；动效只动 transform、颜色和不含文字的伪元素。 */
  :host { display:block; color-scheme:dark; color:var(--vs-text, #efedf4); font:var(--fs-md, 14px)/1.55 var(--font-body,system-ui,sans-serif); }
  * { box-sizing:border-box; }
  .pod { --ground:var(--vs-ground,#09090b); --well:var(--vs-well,#08080a); --panel:var(--vs-panel,#111115); --lifted:var(--vs-lifted,#1f1e27);
    --line:var(--vs-line,#ffffff1a); --line-strong:var(--vs-line-strong,#ffffff29); --line-hover:var(--vs-line-hover,#ffffff3d);
    --quiet:var(--vs-muted,#a29eae); --dim:var(--vs-dim,#8b8698); --light:var(--vs-light,#c9c4d2);
    --gold:var(--vs-gold,#d9cebe); --violet:var(--vs-violet,#c2b4ff); --active:var(--vs-active,#8b5cf6); --green:var(--vs-green,#a7c2ac); --coral:var(--vs-coral,#f28a85);
    --ease:cubic-bezier(.2,.8,.2,1);
    container-type:inline-size; background:var(--ground); border:1px solid var(--line-strong); border-radius:14px; overflow:hidden;
    box-shadow:inset 0 1px 0 #ffffff08, 0 1px 2px #00000080; }
  header,.bar { display:flex; align-items:center; justify-content:space-between; gap:8px 12px; flex-wrap:wrap; }
  header { padding:14px 20px; border-bottom:1px solid var(--line); background:var(--vs-dark, #000); }
  header h2 { min-width:0; overflow-wrap:anywhere; }
  [data-embedded] header { padding-block:11px; }
  h2,h3,p,ol,ul { margin:0; }
  h2 { font-size:var(--fs-lg, 17px); letter-spacing:-.02em; }
  h3 { font-size:var(--fs-md, 14px); }
  .status,.time,.meta,.keys { color:var(--quiet); font-size:var(--fs-sm, 12px); }
  .status { display:inline-flex; align-items:center; gap:7px; padding:4px 9px; border:1px solid var(--line-strong);
    border-radius:999px; background:var(--panel); white-space:nowrap; font-variant-numeric:tabular-nums; }
  .status::before { content:''; flex:none; width:8px; height:8px; background:#696476; border-radius:50%; box-shadow:0 0 0 0 #0000;
    --halo:#ffffff29; animation:breathe 1.8s ease-in-out infinite; }
  .status[data-online='true'] { color:var(--green); }
  .status[data-online='true']::before { background:var(--green); box-shadow:0 0 0 3px #a7c2ac24; animation:none; }
  .status[data-online='false'] { color:var(--coral); }
  .status[data-online='false']::before { background:var(--coral); --halo:#f28a8540; }
  .columns { display:grid; grid-template-columns:minmax(0, 1fr) minmax(245px, .47fr); }
  .talk,.queue { min-width:0; padding:16px 20px 18px; }
  .queue { border-inline-start:1px solid var(--line); background:var(--panel); }
  label { display:grid; gap:5px; min-width:0; color:var(--quiet); font-size:var(--fs-sm, 12px); }
  select,input,textarea,button { color:var(--vs-text, #efedf4); font:inherit; border:1px solid var(--line-strong); border-radius:8px;
    transition:background-color 150ms var(--ease), border-color 150ms var(--ease), color 150ms var(--ease), box-shadow 150ms var(--ease), transform 120ms var(--ease); }
  select,input,textarea { width:100%; min-height:36px; padding:7px 10px; background:var(--well); font-size:var(--fs-md, 14px); }
  :is(select,input,textarea):hover { border-color:var(--line-hover); }
  :is(select,input,textarea):focus-visible { border-color:var(--violet); }
  textarea { display:block; min-height:72px; max-height:40vh; resize:vertical; line-height:1.55; field-sizing:content; caret-color:var(--violet); }
  input::placeholder,textarea::placeholder { color:var(--quiet); opacity:1; }
  button { padding:6px 12px; min-height:36px; background:var(--panel); font-weight:550; cursor:pointer; box-shadow:inset 0 1px 0 #ffffff0a;
    -webkit-tap-highlight-color:transparent; }
  button:hover:not(:disabled) { background:var(--lifted); border-color:var(--line-hover); }
  button:active:not(:disabled) { background:#141319; box-shadow:none; transform:translateY(1px); }
  button:disabled { color:var(--dim); background:#141318; border-color:var(--line); box-shadow:none; cursor:not-allowed; }
  /* 等待中的按钮：文字前一个小转圈 */
  button[aria-busy='true']::before { content:''; display:inline-block; width:10px; height:10px; margin-inline-end:7px; border:1.5px solid #a29eae59;
    border-top-color:var(--light); border-radius:50%; vertical-align:-1px; animation:spin .8s linear infinite; }
  :focus-visible { outline:2px solid var(--violet); outline-offset:2px; }
  ::selection { color:#fff; background:#513e9c; }
  .bar { justify-content:flex-start; }
  .bar select { width:auto; max-width:100%; }
  .thread-navigation { display:grid; gap:8px; padding:10px; border:1px solid var(--line); border-radius:10px; background:var(--panel); }
  .thread-heading { justify-content:space-between; }
  .thread-search { min-width:0; }
  .thread-list { display:flex; flex-wrap:wrap; gap:5px; max-height:8.5rem; overflow:auto; padding:3px; scrollbar-width:thin; }
  .thread-list:empty { display:none; }
  .thread-list button { min-height:30px; min-width:0; max-width:100%; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; font-size:12px; }
  .thread-list button[aria-pressed='true'] { border-color:var(--active); background:#211739; color:var(--violet); }
  .thread-pick { display:flex; flex-wrap:wrap; gap:6px; align-items:center; }
  .thread-pick select { width:auto; max-width:100%; }
  .thread-pick button[aria-pressed='true'] { color:var(--gold); border-color:#af9d83; }
  .retry-send { color:var(--coral); border-color:#bc7779; }
  .threads { display:none; }
  .older-threads { justify-self:start; font-size:12px; }
  .thread-create { color:var(--light); }
  .thread-form { display:flex; gap:6px; align-items:end; flex-wrap:wrap; margin-top:7px; }
  .active-thread { margin-top:16px; color:var(--violet); overflow-wrap:anywhere; }
  .history { margin-top:6px; }
  .history button { font-size:12px; }
  .thread-form input { flex:1 1 140px; }

  /* 群聊：头像一列、正文一列；同一个人五分钟内的连续消息并成一组 */
  .feed { position:relative; margin:12px 0; border-block:1px solid var(--line); }
  .messages { list-style:none; padding:6px 4px 12px 0; min-height:180px; max-height:min(40vh, 420px);
    overflow-y:auto; overscroll-behavior:contain; scroll-padding-top:8px; scrollbar-width:thin; scrollbar-color:#4a4558 #0000; }
  .messages:focus-visible { outline-offset:-2px; border-radius:6px; }
  .messages > li { display:grid; grid-template-columns:28px minmax(0, 1fr); gap:0 10px; padding:12px 0 0; }
  .messages > li[data-continued='true'] { padding-top:3px; }
  .messages > li.meta { display:block; padding:56px 12px; text-align:center; }
  .head { display:flex; align-items:baseline; gap:8px; min-width:0; }
  .author { min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; font-weight:650; }
  .time { flex:none; font-variant-numeric:tabular-nums; }
  [data-continued='true'] .head { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%); white-space:nowrap; }
  .avatar { display:grid; place-items:center; position:relative; width:28px; height:28px; border-radius:50%; background:#2a2731; color:var(--light);
    font-size:12px; font-weight:650; line-height:1; box-shadow:inset 0 0 0 1px #ffffff14; user-select:none; }
  [data-continued='true'] .avatar { visibility:hidden; height:0; }
  [data-own='true'] .avatar { background:#33302f; color:var(--gold); }
  /* @bot：像素小机器人头像（和桌面端同一个造型）+ 靛紫底气泡，与人类成员一眼可分 */
  [data-kind='bot'] .avatar { border-radius:8px; background:#2b2350; color:#b7a7fa; }
  [data-kind='bot'] .avatar::before { content:''; width:20px; height:16px; background:currentColor;
    clip-path:polygon(4px 0, 8px 0, 8px 4px, 12px 4px, 12px 0, 16px 0, 16px 4px, 20px 4px, 20px 14px, 16px 14px, 16px 16px, 12px 16px, 12px 14px, 8px 14px, 8px 16px, 4px 16px, 4px 14px, 0 14px, 0 4px, 4px 4px); }
  [data-kind='bot'] .avatar::after { content:''; position:absolute; left:10px; top:12px; width:2px; height:4px; background:#1a1626; box-shadow:6px 0 #1a1626; }
  [data-kind='bot'] .author { color:var(--violet); }
  [data-kind='bot'] .body { padding:8px 12px 10px; border:1px solid #8b5cf647; border-radius:4px 12px 12px 12px; background:#161226; }
  /* 交回回执：鼠尾草绿的系统条 */
  [data-kind='receipt'] .avatar { border-radius:8px; background:#1a261d; }
  [data-kind='receipt'] .avatar::before { content:''; width:6px; height:11px; margin-top:-3px; border:solid var(--green); border-width:0 2px 2px 0; transform:rotate(45deg); }
  [data-kind='receipt'] .author { color:var(--green); }
  [data-kind='receipt'] .body { padding:6px 12px 8px; border:1px solid #a7c2ac33; border-radius:10px; background:#101712; }
  .body { min-width:0; }
  .copy, .bot-reply { white-space:pre-wrap; overflow-wrap:anywhere; max-width:72ch; }
  .bot-reply { display:grid; gap:9px; margin-top:5px; min-width:0; }
  .bot-reply :is(ol,ul) { padding-inline-start:1.45em; }
  .bot-reply li + li { margin-top:2px; }
  .bot-reply blockquote { margin:0; padding:4px 10px; border-inline-start:1px solid var(--active); color:var(--light); background:var(--ground); }
  .bot-reply pre { margin:0; max-width:100%; overflow:auto; padding:10px; white-space:pre; background:var(--well);
    border:1px solid var(--line-strong); border-radius:7px; font:12px/1.55 var(--vs-mono, ui-monospace, monospace); scrollbar-width:thin; }
  .bot-reply :not(pre) > code { padding-inline:3px; border-radius:4px; background:var(--lifted); color:var(--violet); }
  .bot-reply a { color:var(--violet); text-underline-offset:3px; }
  .md-table-wrap { max-width:100%; overflow:auto; }
  .md-table-wrap table { border-collapse:collapse; min-width:100%; text-align:start; }
  .md-table-wrap :is(th,td) { padding:5px 8px; border:1px solid var(--line-strong); }
  .md-table-wrap th { background:var(--lifted); }
  .bot-reply .copy-code { justify-self:start; min-height:28px; font-size:12px; color:var(--violet); }
  .code-language { color:var(--violet); font:600 10px/1.3 var(--vs-mono, ui-monospace, monospace); text-transform:uppercase; }
  .messages .bar { margin-top:8px; gap:6px; }
  .messages .bar button { min-height:30px; padding:3px 10px; font-size:var(--fs-sm, 12px); }
  /* 正在翻旧消息时来了新消息：不抢滚动位置，只在底部浮一颗提示 */
  .jump { position:absolute; left:50%; bottom:12px; transform:translateX(-50%); min-height:32px; padding:4px 14px; border-color:#8b5cf680; border-radius:999px;
    background:#231b3d; color:#e6deff; font-size:var(--fs-sm, 12px); font-weight:600; white-space:nowrap; font-variant-numeric:tabular-nums;
    box-shadow:0 8px 24px #000000a6, inset 0 1px 0 #ffffff14; animation:jump-in 160ms var(--ease); }
  .jump:hover:not(:disabled) { background:#2d2350; border-color:var(--active); }
  .jump:active:not(:disabled) { background:#1c1531; transform:translate(-50%, 1px); }

  .compose { display:grid; gap:8px; padding:10px; border:1px solid var(--line); border-radius:12px; background:var(--panel);
    transition:border-color 150ms var(--ease), box-shadow 150ms var(--ease); }
  .compose:focus-within { border-color:#8b5cf6a6; box-shadow:0 0 0 3px #8b5cf61f; }
  .mention { border-color:#8b5cf65d; background:#221a35; color:var(--violet); font:600 12px/1.4 var(--vs-mono, ui-monospace, monospace); }
  .mention:hover:not(:disabled) { background:#2b2145; border-color:var(--active); }
  .keys { margin-inline-start:auto; white-space:nowrap; }
  kbd { display:inline-block; padding:1px 5px; border:1px solid var(--line-strong); border-bottom-width:2px; border-radius:4px; background:var(--vs-raised, #18171e);
    color:var(--light); font:600 10px/1.3 var(--vs-mono, ui-monospace, monospace); }
  /* 浅色实心按钮（发送、金卡操作）停用时明暗反转：不过渡底色和字色，悬停 / 按下只叠一层内阴影 */
  .send,.card button { font-weight:650; transition-property:box-shadow, transform; box-shadow:inset 0 1px 0 #ffffff59, inset 0 0 0 3rem #ffffff00; }
  :is(.send,.card button):hover:not(:disabled) { box-shadow:inset 0 1px 0 #ffffff59, inset 0 0 0 3rem #ffffff38; }
  :is(.send,.card button):active:not(:disabled) { box-shadow:inset 0 1px 2px #00000059, inset 0 0 0 3rem #0000001f; }
  .send { margin-inline-start:auto; }
  .send,.send:hover:not(:disabled),.send:active:not(:disabled) { background:var(--green); color:#14201a; border-color:var(--green); }

  /* 帮忙金卡：左侧一道香槟金，暖色底 */
  .cards { display:grid; gap:10px; margin-block:12px; }
  .cards>.meta { padding:14px 12px; border:1px dashed var(--line-strong); border-radius:10px; text-align:center; }
  .card { overflow-wrap:anywhere; display:grid; gap:7px; padding:12px 13px 13px 15px; background:#1f1a16;
    border:1px solid #d9cebe4d; border-radius:12px; box-shadow:inset 1px 0 0 var(--gold), inset 0 1px 0 #ffffff0a; }
  .card:focus { outline:2px solid var(--gold); outline-offset:2px; }
  .help-progress { display:grid; gap:8px; padding-block:6px; }
  .help-timeline,.card .proof-lamps { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:4px; list-style:none; padding:0; }
  .help-timeline li,.proof-lamps li { padding:3px 6px; border:1px solid var(--line); border-radius:5px; color:var(--quiet); font-size:11px; }
  .help-timeline [data-done] { color:var(--green); }
  .help-timeline [aria-current='step'] { color:var(--gold); border-color:#d9cebe66; background:#30261d; }
  .card:has([data-status='returned']) .help-timeline [aria-current='step'], .proof-lamps [data-passed='true'] {
    color:var(--green); border-color:#a7c2ac55; background:#151c17;
  }
  .proof-lamps li { display:flex; align-items:center; gap:5px; }
  .proof-lamps li::before { content:''; flex:none; width:6px; height:6px; border:1px solid currentColor; border-radius:2px; }
  .proof-lamps [data-passed='true']::before { background:var(--green); }
  .card .receipt-jump { font-size:12px; }
  .card h3 { min-width:0; color:var(--gold); }
  .card .bar { justify-content:space-between; align-items:flex-start; flex-wrap:nowrap; }
  .card strong { flex:none; padding:1px 8px; border:1px solid #d9cebe48; border-radius:999px; background:#261f19; color:var(--gold); font-weight:600; white-space:nowrap; }
  .card strong[data-status='accepted'] { border-color:#8b5cf66d; background:#211739; color:var(--violet); }
  .card strong[data-status='returned'] { border-color:#a7c2ac4d; background:#151c17; color:var(--green); }
  .card .meta { color:#c8bdae; }
  .card ul { padding-inline-start:18px; }
  .card button,.card button:hover:not(:disabled),.card button:active:not(:disabled) { justify-self:start; background:var(--gold); color:#181410; border-color:var(--gold); }
  .card button:disabled { background:#2a2622; border-color:#d9cebe26; color:#a39b8e; box-shadow:none; }
  .card button[aria-busy='true']::before { border-color:#a39b8e59; border-top-color:#a39b8e; }
  details>summary { display:flex; align-items:baseline; gap:7px; list-style:none; border-radius:5px; cursor:pointer; }
  details>summary::-webkit-details-marker { display:none; }
  details>summary::before { content:'›'; flex:none; display:inline-block; color:var(--violet); transition:transform 180ms var(--ease); }
  details[open]>summary::before { transform:rotate(90deg); }
  .offer,.drafts { margin-top:16px; }
  .drafts>div>details { padding:10px 0; border-bottom:1px solid var(--line); }
  .drafts .copy { margin:6px 0 0 14px; color:var(--light); }
  .offer form { display:grid; gap:10px; margin-top:10px; }
  .offer form button { justify-self:start; }
  .recall-box { display:grid; gap:6px; margin-top:8px; padding-top:8px; border-top:1px solid var(--line); }
  .recall-pre { margin:0; padding:8px 10px; max-height:200px; overflow:auto; white-space:pre-wrap; overflow-wrap:anywhere; border:1px solid var(--line); border-radius:8px; background:var(--well); color:var(--light); font:12px/1.55 var(--vs-mono, ui-monospace, monospace); }
  .handover-box { margin-top:16px; padding-top:12px; border-top:1px solid var(--line); }
  .handover-body { display:grid; gap:10px; margin-top:10px; }
  .handover-lines { list-style:none; margin:0; padding:6px 0; max-height:180px; overflow:auto; border:1px solid var(--line); border-radius:8px; background:var(--well); font:12px/1.55 var(--vs-mono, ui-monospace, monospace); }
  .handover-line { display:grid; grid-template-columns:34px minmax(0, 1fr); gap:6px; padding:2px 8px 2px 4px; background:var(--well); }
  .handover-line[data-mark='strike'] { background:#26181a; }
  .handover-line[data-mark='strike'] span { color:var(--coral); text-decoration:line-through; }
  .handover-line[data-mark='comment'] { background:#1b172c; }
  .handover-lineno { min-height:0; padding:0 4px; border:0; background:transparent; box-shadow:none; color:var(--quiet); text-align:right; font:600 11px/1.55 var(--vs-mono, ui-monospace, monospace); }
  .handover-ann { display:grid; gap:6px; padding:8px 10px; border:1px solid var(--line); border-radius:8px; background:var(--ground); }
  .pill { display:inline-flex; align-items:center; padding:1px 8px; border:1px solid var(--line-strong); border-radius:999px; background:#18171e; color:var(--light); font:600 11px/1.4 var(--vs-mono, ui-monospace, monospace); }
  .pill[data-tone='ok'] { background:#151c17; border-color:#a7c2ac4d; color:var(--green); }
  .pill[data-tone='warn'] { background:#261f19; border-color:#d9cebe4d; color:var(--gold); }
  .pill[data-tone='danger'] { background:#26181a; border-color:#f28a8552; color:var(--coral); }
  .pill[data-tone='info'] { background:#211739; border-color:#8b5cf66d; color:var(--violet); }
  .gold-btn, .gold-btn:hover:not(:disabled), .gold-btn:active:not(:disabled) { background:var(--gold); color:#181410; border-color:var(--gold); font-weight:650; }
  .guard-dialog { width:min(440px, calc(100% - 24px)); padding:18px; border:1px solid #d9cebe73; border-radius:14px; background:#1a1714; color:var(--vs-text, #efedf4); }
  .guard-dialog::backdrop { background:#000000b8; }
  .guard-dialog form { display:grid; gap:10px; }
  .guard-dialog h3 { color:var(--gold); }
  .guard-dialog p { color:var(--coral); }
  .guard-dialog ul { padding-inline-start:18px; color:var(--gold); }
  .guard-dialog footer { display:flex; justify-content:flex-end; gap:8px; }
  .note { color:var(--coral); min-height:1.5em; margin-top:10px; font-size:var(--fs-sm, 12px); }
  [hidden] { display:none !important; }
  @keyframes breathe { 50% { box-shadow:0 0 0 4px var(--halo); } }
  @keyframes spin { to { transform:rotate(1turn); } }
  @keyframes jump-in { from { transform:translate(-50%, 8px); } }
  @container (max-width: 660px) { .columns { grid-template-columns:minmax(0,1fr); }
    .queue { border-inline-start:0; border-top:1px solid var(--line); }
    header,.talk,.queue { padding-inline:14px; }
    .messages { max-height:56vh; }
    .threads { display:grid; }
    .thread-list { display:none; }
    .thread-navigation { gap:7px; }
    select,input,button { min-height:42px; }
    .messages .bar button { min-height:36px; } }
  @container (max-width: 430px) { .keys { display:none; } }
  @media (pointer:coarse) { .keys { display:none; } }
  @media (prefers-reduced-motion: reduce) { *, *::before, *::after { transition:none !important; animation:none !important; } }
`;

function elt(tag, text, className, attrs) {
  const el = document.createElement(tag);
  if (text != null) el.textContent = text;
  if (className) el.className = className;
  for (const [name, value] of Object.entries(attrs ?? {})) el.setAttribute(name, value);
  return el;
}

function chatScaffold() {
  const add = (parent, ...args) => {
    const element = elt(...args);
    parent.append(element);
    return element;
  };
  const pod = elt("section", null, "pod", { "aria-label":"项目群聊" });
  const header = add(pod, "header");
  add(header, "h2");
  add(header, "span", "连接中", "status", { role:"status" });
  const columns = add(pod, "div", null, "columns");
  const talk = add(columns, "div", null, "talk");
  const threads = add(talk, "nav", null, "thread-navigation", { "aria-label":"话题导航" });
  const threadHeading = add(threads, "div", null, "bar thread-heading");
  add(threadHeading, "h3", "话题");
  add(threadHeading, "span", "", "meta thread-count", { role:"status" });
  const search = add(threads, "input", null, "thread-search", {
    type:"search", "aria-label":"筛选话题", placeholder:"按名称筛选话题", maxlength:"80", autocomplete:"off",
  });
  search.disabled = true;
  const filters = add(threads, "div", null, "thread-pick");
  const filter = add(filters, "select", null, "thread-filter", { "aria-label":"话题状态" });
  for (const [value,label] of [["","全部"],["gold","含金卡"],["bot","含 @bot"],["todo","待处理"]]) filter.add(new Option(label,value));
  add(filters, "button", "置顶当前话题", "pin-thread", { type:"button","aria-pressed":"false" });
  add(threads, "div", null, "thread-list");
  const label = add(threads, "label", "切换话题", "threads");
  add(label, "select", null, null, { disabled:"" });
  add(threads, "button", "查看更早话题", "older-threads", { type:"button", hidden:"" });
  const newThread = add(threads, "details", null, "thread-create");
  add(newThread, "summary", "新建话题");
  const threadForm = add(newThread, "form", null, "thread-form");
  add(threadForm, "input", null, null, { name:"title", "aria-label":"新话题名称", placeholder:"新话题名称", maxlength:"80", required:"" });
  add(threadForm, "button", "新建");
  add(talk, "h3", "当前没有话题", "active-thread");
  const history = add(talk, "div", null, "bar history", { hidden:"", "aria-label":"消息历史" });
  add(history, "button", "更早消息", "history-older", { type:"button" });
  add(history, "button", "后一页", "history-next", { type:"button" });
  add(history, "button", "返回最新", "history-latest", { type:"button" });
  const feed = add(talk, "div", null, "feed");
  add(feed, "ol", null, "messages", { "aria-label":"群聊记录", role:"log", "aria-live":"polite", tabindex:"0" });
  add(feed, "button", null, "jump", { type:"button", hidden:"" });
  const compose = add(talk, "form", null, "compose");
  const message = add(compose, "label", "消息");
  add(message, "textarea", null, null, { name:"message", placeholder:"输入消息，或 @bot 请它参与讨论",
    maxlength:"2500", required:"", "aria-keyshortcuts":"Control+Enter Meta+Enter" });
  const composer = add(compose, "div", null, "bar");
  add(composer, "button", "@bot", "mention", { type:"button" });
  const provider = add(composer, "select", null, "provider", { "aria-label":"@bot 模型" });
  provider.append(new Option("局域网小模型", "karpo"), new Option("DeepSeek", "deepseek"));
  add(composer, "button", "重试 @bot", "retry", { type:"button", hidden:"" });
  add(composer, "button", "重发保留草稿", "retry-send", { type:"button", hidden:"" });
  add(composer, "span", "Ctrl / ⌘ + Enter 发送", "keys");
  add(composer, "button", "发送", "send");
  const drafts = add(talk, "details", null, "drafts", { hidden:"" });
  add(drafts, "summary", "ADR 与任务草稿");
  add(drafts, "div");
  add(talk, "p", null, "note", { role:"status" });

  const queue = add(columns, "aside", null, "queue", { "aria-label":"帮忙金卡" });
  add(queue, "h3", "帮忙金卡");
  add(queue, "div", null, "cards");
  const offer = add(queue, "details", null, "offer");
  add(offer, "summary", "发起帮忙金卡");
  const offerForm = add(offer, "form");
  for (const [name, text, maxlength, placeholder] of [
    ["to_member", "接单成员", "80"], ["repo", "仓库", "160", "团队/仓库"], ["branch", "分支", "160"],
    ["goal", "目标", "200"], ["prompt", "给接单人的说明", "2400"], ["criteria", "验收条件（每行一项）", "1500"],
  ]) {
    const field = add(offerForm, "label", text);
    add(field, name === "prompt" || name === "criteria" ? "textarea" : "input", null, null,
      { name, maxlength, required:"", ...(placeholder ? { placeholder } : {}) });
  }
  add(offerForm, "button", "发金卡");
  const handover = add(queue, "details", null, "handover-box");
  add(handover, "summary", "交接单 · 三动作审批");
  const handoverBody = add(handover, "div", null, "handover-body");
  const handoverBar = add(handoverBody, "div", null, "bar");
  add(handoverBar, "select", null, "handover-select", { "aria-label":"选择群聊交接单" });
  add(handoverBar, "button", "刷新", "handover-refresh", { type:"button" });
  add(handoverBody, "p", null, "handover-note meta", { role:"status" });
  add(handoverBody, "div", null, "handover-view");

  const dialog = add(pod, "dialog", null, "guard-dialog", { "aria-labelledby":"chat-guard-title", "aria-modal":"true", "aria-describedby":"chat-guard-detail" });
  const check = add(dialog, "form", null, null, { method:"dialog" });
  add(check, "h3", "多步越界风险确认", null, { id:"chat-guard-title" });
  add(check, "p", null, "guard-detail", { id:"chat-guard-detail" });
  add(check, "ul", null, "guard-flags");
  const footer = add(check, "footer");
  add(footer, "button", "取消", null, { value:"cancel", autofocus:"" });
  add(footer, "button", "确认继续提交", "gold-btn", { value:"confirm" });
  return [elt("style", stylesheet), pod];
}

const listLine = /^( {0,24})(?:(\d{1,6})[.)]|[-*+])[ \t]+(.+)$/;
const quoteLine = /^ {0,3}>\s?(.*)$/;
const fenceLine = /^ {0,3}(`{3,})(.*)$/;
const textControls = /[\u0000\u202a-\u202e\u2066-\u2069]/g;
const credential = /^(?:(?:(?:access|refresh|oauth|session)[_-]?)?token|api[_-]?key|auth(?:orization)?|credential|key|pass(?:word|wd|phrase)?|(?:client[_-]?)?secret|session[_-]?id|jwt|sig(?:nature)?|x-(?:amz|goog)-(?:credential|signature|security-token))$/i;

export function safePublicUrl(raw) {
  if (typeof raw !== "string" || raw.length > 2048 || !/^https:\/\//i.test(raw) || /^https:\/\/[^/?#]*@/i.test(raw) ||
      /[\s\\\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(raw)) return null;
  try {
    const value = new URL(raw);
    const host = value.hostname.replace(/\.+$/,"");
    if (value.protocol !== "https:" || value.username || value.password || !host.includes(".") ||
        /^[\d.]+$/.test(host) || /(?:^|\.)(?:local|localhost|internal|lan|home|home\.arpa|test|ts\.net|corp|intranet|localdomain)$/.test(host) ||
        [...value.searchParams.keys(), ...new URLSearchParams(value.hash.slice(1).replace(/[?#]/g,"&")).keys()]
          .some((key) => key.split(/[.\[\]]+/).some((part) => credential.test(part)))
    ) return null;
    return value.href;
  } catch { return null; }
}

function inline(parent, value) {
  const tokens = /`([^`\r\n]{1,2048})`|\[([^\[\]\r\n]{1,256})\]\(([^()\r\n]{1,2048})\)/g;
  let start = 0;
  for (const token of value.matchAll(tokens)) {
    if (token.index > start) parent.append(document.createTextNode(value.slice(start,token.index)));
    if (token[1]) parent.append(elt("code",token[1]));
    else {
      const href = safePublicUrl(token[3]);
      parent.append(href ? elt("a",token[2],null,{ href,target:"_blank",rel:"noopener noreferrer" }) : document.createTextNode(token[2]));
    }
    start = token.index + token[0].length;
  }
  if (!start) parent.textContent = value;
  else if (start < value.length) parent.append(document.createTextNode(value.slice(start)));
  return parent;
}

function cells(line) {
  return line?.includes("|") ? line.trim().replace(/^\||\|$/g,"").split("|",17).map((cell) => cell.trim()) : [];
}

function tableAt(lines, at) {
  const titles = cells(lines[at]), separators = cells(lines[at+1]);
  return titles.length >= 2 && titles.length <= 16 && titles.length === separators.length &&
    separators.every((rule) => /^:?-{3,}:?$/.test(rule)) ? titles : null;
}

function fenceAt(line) {
  const match = fenceLine.exec(line);
  if (!match) return null;
  const language = match[2].trim();
  return /^[a-z0-9_+-]{0,24}$/i.test(language) ? { length:match[1].length,language } : null;
}

export function renderBotReply(text) {
  const rich = elt("div", null, "bot-reply");
  // shortcut: preview at most 32 Ki UTF-16 units / 640 lines; expandable Recall covers bodies stored by the backend.
  const lines = typeof text === "string" ? text.slice(0,32768).replace(textControls,"").split(/\r?\n/,641) : [];
  const truncated = lines.length > 640 || (typeof text === "string" && text.length > 32768);
  if (lines.length > 640) lines.pop();
  let i = 0;
  while (i < lines.length) {
    const line = lines[i++];
    if (!line.trim()) continue;
    const fence = fenceAt(line);
    const bullet = listLine.exec(line);
    const titles = tableAt(lines,i-1);
    if (fence) {
      const codeLines = [];
      while (i < lines.length) {
        const close = fenceAt(lines[i]);
        if (close && !close.language && close.length >= fence.length) { i += 1; break; }
        codeLines.push(lines[i++]);
      }
      const pre = elt("pre", null, null, { tabindex:"0", "aria-label":fence.language ? fence.language + " 代码块" : "代码块" });
      const code = codeLines.join("\n");
      pre.append(elt("code", code));
      if (fence.language) rich.append(elt("small", fence.language, "code-language"));
      const copy = elt("button","复制代码","copy-code",{ type:"button" });
      const notice = elt("span","","meta",{ role:"status" });
      copy.addEventListener("click", async () => {
        try { await navigator.clipboard.writeText(code); notice.textContent = "已复制代码"; }
        catch { notice.textContent = "无法使用剪贴板，请选中代码后复制。"; }
      });
      rich.append(pre,copy,notice);
    } else if (titles) {
      i += 1;
      const scroll = elt("div",null,"md-table-wrap",{ role:"region","aria-label":"表格",tabindex:"0" });
      const table = elt("table"), head = elt("thead"), row = elt("tr"), body = elt("tbody");
      for (const title of titles) row.append(inline(elt("th",null,null,{ scope:"col" }),title));
      head.append(row);
      for (let values; i < lines.length && (values = cells(lines[i])).length === titles.length; i += 1) {
        const tr = elt("tr");
        for (const value of values) tr.append(inline(elt("td"),value));
        body.append(tr);
      }
      table.append(head,body);
      scroll.append(table);
      rich.append(scroll);
    } else if (bullet) {
      const stack = [];
      for (let item=bullet; item; ) {
        const indent = Math.min(8,item[1].length), ordered = Boolean(item[2]);
        while (stack.length && stack.at(-1).indent > indent) stack.pop();
        if (stack.at(-1)?.indent === indent && stack.at(-1).ordered !== ordered) stack.pop();
        let top = stack.at(-1);
        if (!top || top.indent < indent) {
          const list = elt(ordered ? "ol" : "ul");
          if (ordered && item[2] !== "1") list.start = Number(item[2]);
          (top?.item ?? rich).append(list);
          top = { indent,ordered,list,item:null };
          stack.push(top);
        }
        top.item = inline(elt("li"),item[3]);
        top.list.append(top.item);
        item = listLine.exec(lines[i] ?? "");
        if (item) i += 1;
      }
    } else if (quoteLine.test(line)) {
      const quote = [quoteLine.exec(line)[1]];
      for (let entry; i < lines.length && (entry = quoteLine.exec(lines[i])); i += 1) quote.push(entry[1]);
      rich.append(inline(elt("blockquote"), quote.join("\n")));
    } else {
      const paragraph = [line];
      while (i < lines.length && lines[i].trim() && !fenceAt(lines[i]) && !listLine.test(lines[i]) && !quoteLine.test(lines[i]) && !tableAt(lines,i)) {
        paragraph.push(lines[i++]);
      }
      rich.append(inline(elt("p"), paragraph.join("\n")));
    }
  }
  if (truncated) rich.append(elt("p","长回复已截断；有 Recall 编号时可展开全文。","meta"));
  return rich;
}

function makeWorkId() {
  const stamp = new Date().toISOString().slice(0, 16).replace(/[-:]/g, "").replace("T", "-");
  const random = crypto.getRandomValues(new Uint16Array(1))[0].toString(16).padStart(4, "0");
  return `wk-${stamp}-${random}`;
}

function wait(ms, signal) {
  if (signal.aborted) return Promise.resolve();
  return new Promise((done) => {
    const finish = () => {
      clearTimeout(timer);
      signal.removeEventListener("abort", finish);
      window.removeEventListener("online", finish);
      done();
    };
    const timer = setTimeout(finish, ms);
    signal.addEventListener("abort", finish, { once:true });
    window.addEventListener("online", finish, { once:true });
  });
}

/** Desktop callbacks receive the confirmed card and its project scope. */
export function mountPodChat(host, { projectId, projectTitle = projectId, memberId, request, onAcceptLocally, collectProof,
  canWrite = true, embedded = false, draftState = createChatDrafts() }) {
  if (!/^[a-z0-9][a-z0-9._-]{0,79}$/i.test(projectId) || projectId.includes("..") || typeof request !== "function") throw new TypeError("projectId and request required");
  const shadow = host.shadowRoot || host.attachShadow({ mode:"open" });
  shadow.replaceChildren(...chatScaffold());
  const $ = (selector) => shadow.querySelector(selector);
  const signal = new AbortController();
  const prefix = `/v1/projects/${encodeURIComponent(projectId)}`;
  const io = (path, body, extraHeaders, requestSignal = signal.signal) => request(`${prefix}${path}`, {
    method:body === undefined ? "GET" : "POST", body, signal:requestSignal, cache:"no-store",
    headers:body === undefined ? extraHeaders : { "X-Bridge":"1", ...extraHeaders },
  });
  const guardDialog = $(".guard-dialog");
  signal.signal.addEventListener("abort", () => { if (guardDialog.open) guardDialog.close(); }, { once:true });
  function askGuardConfirm(payload) {
    if (guardDialog.open) return Promise.resolve(false);
    $(".guard-detail").textContent = payload?.detail || "门卫检测到多步组合风险，需要人工二次确认。";
    const list = $(".guard-flags");
    const flags = Array.isArray(payload?.risk_flags) ? payload.risk_flags : [];
    list.replaceChildren(...flags.map((flag) => elt("li", `风险标记：${flag}`)));
    guardDialog.returnValue = "";
    return new Promise((resolve) => {
      guardDialog.addEventListener("close", () => resolve(guardDialog.returnValue === "confirm"), { once:true });
      guardDialog.showModal();
    });
  }
  async function ioWithConfirm(path, body) {
    try { return await io(path, body); }
    catch (cause) {
      if (cause?.status === 409 && cause?.data?.needs_confirm === true) {
        const ok = await askGuardConfirm(cause.data);
        if (!ok) { const err = new Error("已取消多步确认提交"); err.cancelled = true; throw err; }
        return io(path, body, { "X-Bridge-Confirm":"1" });
      }
      throw cause;
    }
  }
  function extractRecallIds(obj, text = "") {
    const found = new Set();
    if (typeof obj?.recall_id === "string" && /^rc-[0-9a-f]{16}$/.test(obj.recall_id)) found.add(obj.recall_id);
    if (Array.isArray(obj?.recall_ids)) {
      for (const id of obj.recall_ids) if (typeof id === "string" && /^rc-[0-9a-f]{16}$/.test(id)) found.add(id);
    }
    if (typeof text === "string") {
      for (const match of text.matchAll(RECALL_RE)) found.add(match[0]);
    }
    return [...found];
  }
  function recallBox(recallId) {
    const box = elt("div", null, "recall-box");
    const bar = elt("div", null, "bar");
    const tag = elt("span", recallId, "meta");
    const meta = elt("p", "", "meta");
    meta.hidden = true;
    const pre = elt("pre", "", "recall-pre");
    pre.hidden = true;
    let loaded = false, open = false, busyFlag = false, full = "", nextOffset = 0;
    async function loadSlice(offset) {
      if (busyFlag) return;
      busyFlag = true;
      toggle.disabled = true;
      more.disabled = true;
      meta.hidden = false;
      meta.textContent = "正在按需召回全文…";
      try {
        const slice = await io(`/recall/${encodeURIComponent(recallId)}?offset=${offset}&limit=16384`);
        if (signal.signal.aborted) return;
        full += slice.content || "";
        const returned = Number.isFinite(slice.returned_bytes) ? slice.returned_bytes : new TextEncoder().encode(slice.content || "").length;
        const total = Number.isFinite(slice.byte_len) ? slice.byte_len : offset + returned;
        const hasMore = slice.truncated === true && Number.isFinite(slice.next_offset);
        nextOffset = hasMore ? slice.next_offset : null;
        loaded = true;
        open = true;
        pre.textContent = full;
        pre.hidden = false;
        toggle.textContent = "收起全文";
        more.hidden = !hasMore;
        meta.textContent = `已召回 ${(slice.offset || 0) + returned} / ${total} B${hasMore ? " · 可继续加载" : " · 已读完"} · SHA-256 ${(slice.sha256 || "").slice(0, 12)}`;
      } catch (cause) {
        if (!signal.signal.aborted) meta.textContent = cause?.status === 403 ? "无权召回此片段。" : "召回失败，请重试。";
      } finally {
        busyFlag = false;
        toggle.disabled = false;
        more.disabled = false;
      }
    }
    const toggle = elt("button", "按需召回全文");
    toggle.type = "button";
    toggle.addEventListener("click", () => {
      if (!loaded) { void loadSlice(0); return; }
      open = !open;
      pre.hidden = !open;
      meta.hidden = !open;
      more.hidden = !open || nextOffset === null;
      toggle.textContent = open ? "收起全文" : "展开全文";
    });
    const more = elt("button", "加载下一段");
    more.type = "button";
    more.hidden = true;
    more.addEventListener("click", () => { if (nextOffset !== null) void loadSlice(nextOffset); });
    bar.append(tag, toggle, more);
    box.append(bar, meta, pre);
    return box;
  }
  const status = $(".status");
  const notes = $(".note");
  const topics = $(".threads select");
  const retry = $(".retry");
  const retrySend = $(".retry-send");
  const feed = $(".messages");
  const historyBar = $(".history");
  const previousPage = $(".history-older");
  const nextPage = $(".history-next");
  const latestPage = $(".history-latest");
  const compose = $(".compose");
  const provider = $(".provider");
  const offer = $(".offer");
  const jump = $(".jump");
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const olderButton = $(".older-threads");
  const threadSearch = $(".thread-search");
  const threadList = $(".thread-list");
  const threadStatus = $(".thread-filter");
  const pinThread = $(".pin-thread");
  const { drafts:threadDrafts, attempts:messageAttempts, failed:failedSend, pins } = draftState;
  const pendingBot = new Map();
  const bots = new Set();
  let helpCards = [];
  let focusWork;
  let thread = 0, cursor = 0, loadId = 0, snapshotId = 0, rendered = "", cardsKey = "";
  let recentThreads = [], olderThreads = [], beforeThread = null, navigationKey = "";
  let shownThread = 0, newestId = 0, unread = 0, stick = false;
  const history = [];
  let oldestId = 0, draftsKey = "";
  let threadRead, snapshotRead, pollRead, filterRead, wake, visible = true, resync = true;
  let messageNodes = new Map();
  signal.signal.addEventListener("abort", () => {
    threadRead?.abort();
    snapshotRead?.abort();
    pollRead?.abort();
    filterRead?.abort();
    wake?.();
    messageNodes.clear();
  }, { once:true });
  $(".pod").toggleAttribute("data-embedded", embedded);
  $("h2").textContent = embedded ? "项目群聊" : `${projectTitle} · 项目群聊`;
  $(".thread-create").hidden = !canWrite;
  compose.hidden = !canWrite;
  offer.hidden = !canWrite;

  function online(ok) {
    if (status.dataset.online === String(ok)) return;
    status.dataset.online = String(ok);
    status.textContent = ok ? "已连接" : "连接中断，正在重连";
  }

  window.addEventListener("offline", () => {
    online(false);
    resync = true;
    pollRead?.abort();
    filterRead?.abort();
  }, { signal:signal.signal });
  window.addEventListener("online", () => {
    if (failedSend.has(thread)) notes.textContent = "已恢复连接；可以重发保留的草稿。";
    if (visible) scanBotTopics();
  }, { signal:signal.signal });

  function error(cause, fallback) {
    notes.textContent = cause?.status === 403 ? "权限不足，或内容触发了隐私拦截。" : fallback;
  }

  async function action(button, fallback, task) {
    if (button.disabled) return;
    button.disabled = true;
    button.setAttribute("aria-busy", "true");
    notes.textContent = "";
    try { await task(); } catch (cause) { if (!signal.signal.aborted) error(cause, fallback); }
    finally { button.disabled = false; button.removeAttribute("aria-busy"); }
  }

  const atBottom = () => feed.scrollHeight - feed.scrollTop - feed.clientHeight < 40;

  function hideJump() {
    unread = 0;
    if (jump.hidden) return;
    // 若提示按钮正获焦，先交还焦点给消息列表再隐藏，避免键盘焦点落空。
    if (shadow.activeElement === jump) feed.focus({ preventScroll:true });
    jump.hidden = true;
  }

  function toBottom(smooth) {
    feed.scrollTo({ top:feed.scrollHeight, behavior:smooth && !calm.matches ? "smooth" : "instant" });
    hideJump();
  }

  function button(text, fallback, task) {
    const el = elt("button", text);
    el.type = "button";
    el.addEventListener("click", () => action(el, fallback, task));
    return el;
  }

  function lines(source, id) {
    const seen = new Set();
    const messages = (Array.isArray(source) ? source : []).flatMap((msg) => {
      if (msg?.kind !== "receipt") return msg ? [msg] : [];
      const receipt = publicReceipt(msg);
      const key = receipt.work || receipt.id;
      if (seen.has(key)) return [];
      seen.add(key);
      // 广播回执只显示工作编号和验收结果，不展示旧记录里可能附带的证明细节。
      return [receipt];
    });
    const fingerprint = JSON.stringify([id, messages]);
    if (rendered === fingerprint) return;
    rendered = fingerprint;
    // 跟随到底：刚发完自己的消息、换了话题，或本来就停在底部；否则保住阅读位置，只提示有新消息。
    const follow = stick || id !== shownThread || atBottom();
    const fresh = !history.length && id === shownThread && newestId
      ? messages.filter((message) => message.id > newestId).length : 0;
    const latestNodes = new Map();
    const focused = shadow.activeElement;
    const oldScroll = feed.scrollTop;
    const nodes = messages.map((msg, index) => {
      const previous = messages[index - 1];
      const continued = Boolean(previous) && previous.kind === msg.kind && previous.author === msg.author
        && msg.created_at - previous.created_at < 300;
      const key = JSON.stringify([msg,continued]);
      const existing = messageNodes.get(key);
      if (existing) { latestNodes.set(key, existing); return existing; }
      const item = elt("li");
      latestNodes.set(key, item);
      item.dataset.kind = msg.kind;
      if (msg.kind === "receipt" && WORK_ID.test(msg.work)) item.dataset.receipt = msg.work;
      const human = msg.kind !== "bot" && msg.kind !== "receipt";
      const who = msg.kind === "bot" ? "@bot" : msg.kind === "receipt" ? "舰艇 · 交回回执" : msg.author;
      const time = new Date(msg.created_at * 1000);
      item.dataset.own = String(human && msg.author === memberId);
      item.dataset.continued = String(continued);
      const avatar = elt("span", human ? Array.from(String(who ?? ""))[0]?.toUpperCase() ?? "" : null, "avatar");
      avatar.setAttribute("aria-hidden", "true");
      const validTime = Number.isFinite(msg.created_at) && !Number.isNaN(time.getTime());
      const stamp = elt("time", validTime ? time.toLocaleTimeString([], { hour:"2-digit", minute:"2-digit" }) : "—", "time");
      if (validTime) stamp.dateTime = time.toISOString();
      const head = elt("div", null, "head");
      head.append(elt("span", who, "author"), stamp);
      const body = elt("div", null, "body");
      body.append(head, msg.kind === "bot" ? renderBotReply(msg.text) : elt("p", msg.text, "copy"));
      if (msg.kind !== "receipt") for (const recallId of extractRecallIds(msg, msg.text)) body.append(recallBox(recallId));
      item.append(avatar, body);
      if (msg.kind === "bot" && canWrite) {
        const bar = elt("div", null, "bar");
        for (const [kind, label, title] of [["adr", "存为 ADR 草稿", "架构讨论"], ["task", "存为任务卡", "跟进建议"]]) {
          bar.append(button(label, "保存失败，请重试。", async () => {
            await io(`/threads/${id}/artifacts`, { message_id:msg.id, kind, title:`${title} #${msg.id}` });
            await refreshThread();
            $(".drafts").open = true;
          }));
        }
        body.append(bar);
      }
      return item;
    });
    const restore = focused && feed.contains(focused);
    feed.replaceChildren(...(nodes.length ? nodes : [elt("li", id ? "这条话题还没有消息。" : "先创建一条话题。", "meta")]));
    messageNodes = latestNodes;
    if (restore && feed.contains(focused)) focused.focus({ preventScroll:true });
    shownThread = id;
    newestId = messages.at(-1)?.id ?? 0;
    stick = false;
    if (follow) toBottom(false);
    else feed.scrollTop = oldScroll;
    if (!follow && fresh) {
      unread += fresh;
      jump.textContent = `↓ ${unread} 条新消息`;
      jump.hidden = false;
    }
  }

  feed.addEventListener("scroll", () => { if (atBottom()) hideJump(); }, { passive:true });
  jump.addEventListener("click", () => {
    feed.focus({ preventScroll:true });
    toBottom(true);
  });

  async function refreshThread() {
    const id = thread;
    const token = ++loadId;
    threadRead?.abort();
    const reader = new AbortController();
    threadRead = reader;
    const before = history.at(-1);
    compose.hidden = !id || !canWrite;
    offer.hidden = !id || !canWrite;
    try {
      const path = '/threads/' + id;
      const [raw, drafts] = id ? await Promise.all([
        io(path + '/messages' + (before ? '?before=' + before : ''), undefined, undefined, reader.signal),
        io(path + '/artifacts', undefined, undefined, reader.signal),
      ]) : [[], []];
      if (token !== loadId || signal.signal.aborted) return;
      const { messages, hasEarlier } = chatPage(raw);
      if (id && messages.some((row) => row?.kind === "bot" || MENTION.test(typeof row?.text === "string" ? row.text : ""))) {
        bots.add(id);
        if (threadStatus.value === "bot") renderThreads();
      }
      oldestId = messages[0]?.id ?? 0;
      historyBar.hidden = !hasEarlier && !history.length;
      previousPage.disabled = !hasEarlier || !oldestId;
      nextPage.disabled = latestPage.disabled = !history.length;
      lines(messages, id);
      paintDrafts(Array.isArray(drafts) ? drafts : []);
    } catch (cause) {
      if (!reader.signal.aborted) throw cause;
    } finally {
      if (threadRead === reader) threadRead = undefined;
      if (token === loadId) feed.removeAttribute("aria-busy");
    }
  }

  function hop(update) {
    const old = history.slice();
    const id = thread;
    update();
    rendered = "";
    stick = true;
    void refreshThread().catch((cause) => {
      if (thread !== id) return;
      history.splice(0, history.length, ...old);
      error(cause, "历史消息未载入，请重试。");
    });
  }
  previousPage.onclick = () => { if (oldestId) hop(() => history.push(oldestId)); };
  nextPage.onclick = () => hop(() => history.pop());
  latestPage.onclick = () => hop(() => { history.length = 0; });

  function paintDrafts(drafts) {
    const key = JSON.stringify(drafts);
    if (draftsKey === key) return;
    draftsKey = key;
    const list = $(".drafts");
    list.hidden = !drafts.length;
    list.querySelector("div").replaceChildren(...drafts.map((row) => {
      const block = elt("details");
      block.append(elt("summary", row.title), elt("p", row.body, "copy"));
      for (const recallId of extractRecallIds(row, row.body)) block.append(recallBox(recallId));
      return block;
    }));
  }

  const validThread = (row) => Number.isSafeInteger(row?.id) && row.id > 0;
  const allThreads = () => [...new Map([...olderThreads, ...recentThreads].map((row) => [row.id, row])).values()]
    .sort((a, b) => Number(pins.has(b.id)) - Number(pins.has(a.id)) || b.id - a.id);

  function renderThreads() {
    const records = allThreads();
    const active = records.find((row) => row.id === thread);
    const mode = threadStatus.value;
    const query = threadSearch.value.trim().toLocaleLowerCase();
    const matching = records.filter((row) => String(row.title ?? "").toLocaleLowerCase().includes(query) &&
      topicMatches(row,mode,helpCards,bots,failedSend));
    const focused = shadow.activeElement?.dataset.thread;
    const displayed = active && !matching.includes(active) ? [active, ...matching] : matching;
    const fingerprint = JSON.stringify([thread, query, mode, beforeThread, displayed, records.length, matching.length, [...pins]]);
    if (navigationKey === fingerprint) return;
    navigationKey = fingerprint;
    const label = (row) => (pins.has(row.id) ? "置顶 · " : "") + (row.title || "未命名话题");
    threadList.replaceChildren(...displayed.map((row) => {
      const control = elt("button", label(row), null, {
        type:"button", "aria-pressed":String(row.id === thread), "data-thread":String(row.id),
      });
      control.addEventListener("click", () => { void selectThread(row.id, true); });
      return control;
    }));
    if (focused) [...threadList.children].find((node) => node.dataset.thread === focused)?.focus({ preventScroll:true });
    topics.replaceChildren(...displayed.map((row) => new Option(label(row), row.id)));
    topics.disabled = !displayed.length;
    topics.value = thread || "";
    threadSearch.disabled = records.length === 0;
    olderButton.hidden = beforeThread === null;
    $(".thread-count").textContent = records.length ? (query || mode ? matching.length + " 条匹配" : records.length + " 条已加载") : "暂无话题";
    $(".active-thread").textContent = active?.title || "当前没有话题";
    pinThread.disabled = !active;
    pinThread.setAttribute("aria-pressed",String(pins.has(thread)));
    pinThread.textContent = pins.has(thread) ? "取消当前置顶" : "置顶当前话题";
  }

  function saveDraft() {
    if (!thread) return;
    const text = compose.elements.message.value;
    if (text) threadDrafts.set(thread,text);
    else { threadDrafts.delete(thread); failedSend.delete(thread); messageAttempts.delete(thread); }
    retrySend.hidden = !failedSend.has(thread);
  }

  function changeThread(id) {
    if (thread === id) return;
    saveDraft();
    thread = id;
    compose.elements.message.value = threadDrafts.get(id) ?? "";
    retry.hidden = !pendingBot.has(id);
    retrySend.hidden = !failedSend.has(id);
    rendered = "";
    newestId = 0;
    oldestId = 0;
    history.length = 0;
    historyBar.hidden = true;
    messageNodes.clear();
    shownThread = id;
    hideJump();
    feed.setAttribute("aria-busy", "true");
    feed.replaceChildren(elt("li", id ? "正在读取话题…" : "先创建一条话题。", "meta"));
    paintDrafts([]);
  }

  async function selectThread(id, focus = false) {
    if (!allThreads().some((row) => row.id === id) || id === thread) return;
    changeThread(id);
    renderThreads();
    try {
      await refreshThread();
      if (focus && thread === id) feed.focus({ preventScroll:true });
    } catch (cause) { if (thread === id) error(cause, "话题未载入，请重试。"); }
  }

  async function refresh() {
    if (!visible || signal.signal.aborted) return false;
    const readId = ++snapshotId;
    snapshotRead?.abort();
    const reader = new AbortController();
    snapshotRead = reader;
    try {
      const read = (path) => io(path,undefined,undefined,reader.signal);
      const [threads,cards] = await Promise.all([read("/threads"),read("/help")]);
      if (readId !== snapshotId || reader.signal.aborted) return false;
      recentThreads = (Array.isArray(threads) ? threads : []).filter(validThread);
      helpCards = (Array.isArray(cards) ? cards : []).filter(Boolean);
      if (!olderThreads.length) beforeThread = recentThreads.length === 50 ? recentThreads.at(-1).id : null;
      if (!allThreads().some((row) => row.id === thread)) changeThread(recentThreads[0]?.id || 0);
      renderThreads();
      paintCards(helpCards);
      if (!filterRead) scanBotTopics();
      await refreshThread();
      return !reader.signal.aborted;
    } catch (cause) {
      if (!reader.signal.aborted) throw cause;
      return false;
    }
    finally { if (snapshotRead === reader) snapshotRead = undefined; }
  }

  function paintCards(cards) {
    const key = JSON.stringify(cards);
    if (cardsKey === key) return;
    cardsKey = key;
    const where = $(".cards");
    const focused = shadow.activeElement?.closest(".card")?.dataset.workId;
    const expandKey = (card) => card.dataset.workId + '/' + card.querySelector("[data-status]").dataset.status;
    const expanded = new Map([...where.querySelectorAll(".card")].map((card) => [expandKey(card),card.querySelector(".proof-details").open]));
    const nodes = cards.map(renderCard);
    for (const node of nodes) {
      const open = expanded.get(expandKey(node));
      if (open !== undefined) node.querySelector(".proof-details").open = open;
    }
    where.replaceChildren(...(nodes.length ? nodes : [elt("p", "暂无分配给你或由你发出的金卡。", "meta")]));
    if (focused) nodes.find((card) => card.dataset.workId === focused)?.focus({ preventScroll:true });
    if (focusWork) focusCard(focusWork);
  }

  function focusCard(workId) {
    if (!cardsKey) { focusWork = workId; return; }
    focusWork = undefined;
    const card = [...shadow.querySelectorAll('.card')].find(node => node.dataset.workId === workId);
    if (!card) notes.textContent = '金卡列表已更新，请查看最新状态。';
    const target = card || $('.queue');
    target.tabIndex = -1;
    target.focus({ preventScroll:true });
    target.scrollIntoView({ block:'center' });
  }

  threadSearch.addEventListener("input", renderThreads);
  compose.elements.message.addEventListener("input", () => {
    saveDraft();
    if (threadStatus.value === "todo") renderThreads();
  });
  pinThread.onclick = () => {
    if (!thread) return;
    if (pins.has(thread)) pins.delete(thread); else pins.add(thread);
    renderThreads();
  };
  const probedTopics = new Set();
  function scanBotTopics() {
    filterRead?.abort();
    filterRead = undefined;
    if (threadStatus.value !== "bot" || !navigator.onLine || signal.signal.aborted || !visible) return;
    const candidates = allThreads().filter((row) => !bots.has(row.id) && !row.has_bot && !probedTopics.has(row.id));
    const scan = new AbortController();
    filterRead = scan;
    const worker = async () => {
      for (let row; !scan.signal.aborted && (row = candidates.shift());) {
        try {
          const messages = await io('/threads/' + row.id + '/messages',undefined,undefined,scan.signal);
          if (scan.signal.aborted) return;
          probedTopics.add(row.id);
          if (Array.isArray(messages) && messages.some((item) => item?.kind === "bot" || MENTION.test(typeof item?.text === "string" ? item.text : ""))) {
            bots.add(row.id);
            renderThreads();
          }
        } catch { if (scan.signal.aborted) return; }
      }
    };
    void Promise.all([worker(),worker(),worker()]).then(() => { if (filterRead === scan) filterRead = undefined; });
  }
  threadStatus.onchange = () => { renderThreads(); scanBotTopics(); };
  olderButton.addEventListener("click", () => action(olderButton, "早期话题未载入，请重试。", async () => {
    if (beforeThread === null) return;
    const cutoff = beforeThread;
    const batch = await io("/threads?before=" + cutoff);
    if (signal.signal.aborted) return;
    const older = (Array.isArray(batch) ? batch : []).filter((row) => validThread(row) && row.id < cutoff);
    olderThreads = [...olderThreads, ...older];
    beforeThread = older.length === 50 ? older.at(-1).id : null;
    renderThreads();
    scanBotTopics();
    if (olderButton.hidden) threadSearch.focus({ preventScroll:true });
  }));

  const accepted = (row, workId) => row?.work_id === workId && row.status === "accepted" && row.to_member === memberId;

  async function currentAccepted(workId) {
    const current = (await io("/help")).find((row) => accepted(row, workId));
    if (signal.signal.aborted) return null;
    if (!current) notes.textContent = "金卡状态或接单人已变化，请查看最新状态。";
    return current;
  }

  async function authorizeLaunch(path) {
    const body = { launch_key:crypto.randomUUID() };
    try { return await io(`${path}/launch`, body); }
    catch (cause) {
      if (cause?.status || signal.signal.aborted) throw cause;
      return io(`${path}/launch`, body);
    }
  }

  function cardButton(title, fallback, task) {
    return button(title, fallback, async () => {
      try { await task(); }
      finally { if (!signal.signal.aborted) await refresh(); }
    });
  }

  function renderCard(card) {
    const panel = elt("article", null, "card");
    panel.dataset.workId = card.work_id;
    panel.tabIndex = -1;
    const heading = elt("div", null, "bar");
    const state = elt("strong", Object.hasOwn(STATUS,card.status) ? STATUS[card.status] : "状态未知", "meta");
    state.dataset.status = card.status;
    heading.append(elt("h3", card.goal), state);
    panel.append(heading, elt("p", `${card.repo} · ${card.branch}`, "meta"), elt("p", `${card.from_member} → ${card.to_member}`, "meta"), elt("p", card.prompt, "copy"));
    const criteria = elt("details");
    const checkList = elt("ul");
    checkList.append(...(Array.isArray(card.criteria) ? card.criteria : []).map((step) => elt("li", step)));
    criteria.append(elt("summary", "验收条件"), checkList);
    panel.append(renderLifecycle(card), criteria);
    for (const recallId of extractRecallIds(card, card.prompt)) panel.append(recallBox(recallId));
    if (!canWrite || !memberId || card.to_member !== memberId) return panel;
    if (card.status === "accepted" && !onAcceptLocally) {
      panel.append(elt("p", "请到桌面舰桥启动任务或查看执行进度。", "meta"));
    }
    const path = `/help/${encodeURIComponent(card.work_id)}`;
    if (card.status === "offered" || (card.status === "accepted" && onAcceptLocally)) {
      const title = card.status === "accepted" ? "在本机启动" : onAcceptLocally ? "接单并在本机运行" : "接单";
      panel.append(cardButton(title, "未获本机启动授权，请查看金卡最新状态。", async () => {
        const current = card.status === "offered" ? await io(`${path}/accept`, {}) : await currentAccepted(card.work_id);
        if (!onAcceptLocally || !accepted(current, card.work_id) || signal.signal.aborted) return;
        const grant = await authorizeLaunch(path);
        if (!accepted(grant, card.work_id) || signal.signal.aborted) return;
        // A handback can arrive while the authorization reply is in transit.
        const latest = await currentAccepted(card.work_id);
        if (!latest || signal.signal.aborted) return;
        try {
          await onAcceptLocally(latest, { projectId });
        } catch {
          notes.textContent = "已登记启动，结果待本机核对。";
        }
      }));
    }
    if (card.status === "accepted" && collectProof) panel.append(cardButton("交回验真", "交回未通过。请核对金卡状态和验收凭据。", async () => {
      if (!await currentAccepted(card.work_id)) return;
      const confirmed = await io(`${path}/accept`, {});
      if (!accepted(confirmed, card.work_id) || signal.signal.aborted) return;
      const current = await currentAccepted(card.work_id);
      if (!current || signal.signal.aborted) return;
      const proof = await collectProof(current, { projectId });
      if (proof && !signal.signal.aborted) await io(`${path}/return`, proof);
    }));
    return panel;
  }

  function renderLifecycle(card) {
    const timeline = elt("ol", null, "help-timeline", { "aria-label":"金卡进度" });
    // returned 由舰艇在独立验真及发出唯一回执的同一个事务中写入。
    const verified = card.status === "returned";
    const current = verified ? 3 : card.status === "accepted" ? 1 : card.status === "offered" ? 0 : -1;
    for (const [index, label] of ["待接单", "接单确认", "PoW 验真", "唯一回帖"].entries()) {
      const step = elt("li", label);
      if (index === current) step.setAttribute("aria-current", "step");
      if (index < current) step.dataset.done = "true";
      timeline.append(step);
    }
    const result = elt("div", null, "help-progress");
    const proof = elt("ul", null, "proof-lamps", { "aria-label":"PoW 四项验真" });
    for (const label of PROOF_LABELS) {
      const lamp = elt("li", label + (verified ? " · 通过" : " · 待验"));
      lamp.dataset.passed = String(verified);
      proof.append(lamp);
    }
    const detail = elt("details",null,"proof-details");
    detail.open = verified;
    detail.append(elt("summary",verified ? "PoW 四项通过 · 查看明细" : "PoW 明细 · 待验"),proof);
    result.append(timeline,detail);
    if (verified && Number.isSafeInteger(card.thread_id) && WORK_ID.test(card.work_id)) {
      const view = button("定位唯一回帖", "回执暂未载入。", async () => {
        if (!allThreads().some((row) => row.id === card.thread_id)) {
          notes.textContent = "请先载入这张金卡所在的早期话题。";
          return;
        }
        await selectThread(card.thread_id);
        const receipt = [...feed.querySelectorAll("[data-receipt]")].find((row) => row.dataset.receipt === card.work_id);
        if (!receipt) { notes.textContent = "已交回；最近消息中未显示这条回执。"; return; }
        receipt.tabIndex = -1;
        receipt.focus({ preventScroll:true });
        receipt.scrollIntoView({ block:"nearest" });
      });
      view.className = "receipt-jump";
      result.append(view);
    }
    return result;
  }

  function formAction(form, fallback, run) {
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const fields = Object.fromEntries(new FormData(form));
      if (canWrite) void action(form.querySelector("button:last-child"), fallback, () => run(fields));
    });
  }

  let threadAttempt = null, cardAttempt = null;
  const threadForm = $(".thread-form");
  formAction(threadForm, "话题未创建，请重试。", async ({ title }) => {
    if (threadAttempt?.title !== title) threadAttempt = { title, request_id:crypto.randomUUID() };
    const row = await io("/threads", threadAttempt);
    threadAttempt = null;
    if (validThread(row)) changeThread(row.id);
    threadForm.reset();
    $(".thread-create").open = false;
    await refresh();
    if (!compose.hidden) compose.elements.message.focus();
  });
  topics.addEventListener("change", () => { void selectThread(Number(topics.value)); });
  $(".mention").addEventListener("click", () => {
    const input = compose.elements.message;
    if (!MENTION.test(input.value)) input.value = `@bot ${input.value}`;
    saveDraft();
    input.focus();
  });
  // Ctrl/⌘+Enter 走发送按钮提交（按钮禁用时拦截，避免弱网连按触发重复提交）；单按 Enter 仍是换行。
  compose.elements.message.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || !(event.ctrlKey || event.metaKey) || event.isComposing) return;
    event.preventDefault();
    const send = $(".send");
    if (!send || send.disabled) return;
    compose.requestSubmit(send);
  });
  async function askBot(topic) {
    const job = pendingBot.get(topic);
    if (!job) return;
    if (topic === thread) retry.hidden = true;
    try {
      await io('/threads/' + topic + '/bot', { message_id:job.id, provider:job.provider });
      if (pendingBot.get(topic) === job) pendingBot.delete(topic);
      if (thread === topic) await refreshThread();
    } catch (cause) {
      if (thread !== topic || signal.signal.aborted) return;
      retry.hidden = !pendingBot.has(topic);
      error(cause, "消息已发出，@bot 暂未回应。可重试同一条消息。");
    }
  }
  retry.addEventListener("click", () => action(retry, "@bot 暂未回应。", () => askBot(thread)));
  retrySend.onclick = () => { if (!$(".send").disabled) compose.requestSubmit($(".send")); };
  formAction(compose, "消息未送达；草稿已保留，连接恢复后可重发。", async ({ message }) => {
    const current = thread;
    if (!current) return;
    saveDraft();
    const chosenProvider = provider.value;
    let attempt = messageAttempts.get(current);
    if (attempt?.text !== message) {
      attempt = { text:message, request_id:crypto.randomUUID() };
      messageAttempts.set(current, attempt);
    }
    let line;
    try {
      if (!navigator.onLine) throw new Error("offline");
      line = await io('/threads/' + current + '/messages', { text:message, request_id:attempt.request_id });
    } catch (cause) {
      if (threadDrafts.get(current) === message) failedSend.add(current);
      if (!signal.signal.aborted && current === thread) retrySend.hidden = !failedSend.has(current);
      throw cause;
    }
    if (signal.signal.aborted) return;
    failedSend.delete(current);
    messageAttempts.delete(current);
    if (threadDrafts.get(current) === message) threadDrafts.delete(current);
    if (thread === current) {
      if (compose.elements.message.value === message) compose.elements.message.value = "";
      retrySend.hidden = true;
      stick = true;
    }
    if (MENTION.test(message)) pendingBot.set(current, { id:line.id, provider:chosenProvider });
    try { if (thread === current) await refreshThread(); }
    finally { if (pendingBot.get(current)?.id === line.id) await askBot(current); }
  });
  formAction(offer.querySelector("form"), "金卡未发出，请检查仓库、分支和接单人。", async (fields) => {
    const nonce = JSON.stringify([thread, fields]);
    if (cardAttempt?.nonce !== nonce) cardAttempt = { nonce, id:makeWorkId() };
    const criteria = fields.criteria.split(/\r?\n/).map((step) => step.trim()).filter(Boolean);
    await ioWithConfirm(`/threads/${thread}/help`, { ...fields, criteria, work_id:cardAttempt.id });
    cardAttempt = null;
    offer.querySelector("form").reset();
    offer.open = false;
    await refresh();
  });

  // 交接单 · 三动作审批（展开时按需拉取，不增加未展开时的额外请求）
  const handoverBox = $(".handover-box");
  const handoverSelect = $(".handover-select");
  const handoverNote = $(".handover-note");
  const handoverView = $(".handover-view");
  let activeHandover = null;
  function pill(text, tone = "") {
    const node = elt("span", text, "pill");
    if (tone) node.dataset.tone = tone;
    return node;
  }
  function renderChatHandover(doc) {
    activeHandover = doc;
    handoverView.replaceChildren();
    if (!doc) return;
    const head = elt("div", null, "bar");
    const tone = doc.status === "finalized" ? "ok" : doc.status === "in_review" ? "warn" : "";
    head.append(elt("strong", doc.title), pill(HANDOVER_STATUS[doc.status] || doc.status, tone));
    handoverView.append(head, elt("p", `${doc.work_id} · ${doc.author}`, "meta"));
    for (const recallId of extractRecallIds(doc)) handoverView.append(recallBox(recallId));
    const sourceLines = String(doc.source_markdown || "").split(/\r?\n/);
    const opSel = elt("select");
    opSel.setAttribute("aria-label", "群聊交接审批动作");
    for (const [val, label] of [["strike", "划掉 (strike)"], ["comment", "批注 (comment)"], ["insert", "新增 (insert)"]]) opSel.append(new Option(label, val));
    const startInput = elt("input");
    startInput.type = "number"; startInput.min = "1"; startInput.value = "1"; startInput.setAttribute("aria-label", "审批起始行");
    const endInput = elt("input");
    endInput.type = "number"; endInput.min = "1"; endInput.value = "1"; endInput.setAttribute("aria-label", "审批结束行");
    const textInput = elt("textarea");
    textInput.placeholder = "批注或新增正文"; textInput.maxLength = 4096; textInput.setAttribute("aria-label", "审批文本");
    const endLabel = elt("label", "结束行"); endLabel.append(endInput);
    const textLabel = elt("label", "文本"); textLabel.append(textInput);
    const syncFields = () => {
      const op = opSel.value;
      textLabel.hidden = op === "strike";
      textInput.disabled = op === "strike";
      if (op === "strike") textInput.value = "";
      endLabel.hidden = op === "insert";
      endInput.disabled = op === "insert";
      startInput.min = op === "insert" ? "0" : "1";
      endInput.min = op === "insert" ? "0" : "1";
      if (op === "insert") endInput.value = startInput.value || "0";
    };
    opSel.onchange = syncFields;
    startInput.oninput = () => { if (opSel.value === "insert") endInput.value = startInput.value; };
    syncFields();
    const linesOl = elt("ol", null, "handover-lines");
    sourceLines.forEach((text, idx) => {
      const no = idx + 1;
      const li = elt("li", null, "handover-line");
      const pick = elt("button", String(no), "handover-lineno");
      pick.type = "button";
      pick.addEventListener("click", () => { startInput.value = String(no); endInput.value = String(no); });
      li.append(pick, elt("span", text));
      linesOl.append(li);
    });
    handoverView.append(linesOl);
    if (canWrite && doc.status !== "finalized") {
      const form = elt("form", null, "handover-body");
      const opLabel = elt("label", "动作"); opLabel.append(opSel);
      const startLabel = elt("label", "起始行"); startLabel.append(startInput);
      const submit = elt("button", "提交三动作");
      form.append(opLabel, startLabel, endLabel, textLabel, submit);
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        const op = opSel.value;
        const line_start = Number(startInput.value);
        const line_end = op === "insert" ? line_start : Number(endInput.value);
        const text = textInput.value.trim();
        if (op === "strike" && (line_start < 1 || line_end < line_start || line_end > sourceLines.length || text)) { handoverNote.textContent = "划掉行号无效或带有文本。"; return; }
        if (op === "comment" && (line_start < 1 || line_end < line_start || line_end > sourceLines.length || !text)) { handoverNote.textContent = "批注须填内容和有效行号。"; return; }
        if (op === "insert" && (line_start < 0 || line_start > sourceLines.length || !text)) { handoverNote.textContent = "新增须填内容和有效锚点。"; return; }
        submit.disabled = true;
        try {
          const payload = op === "strike" ? { op, line_start, line_end } : { op, line_start, line_end, text };
          const next = await ioWithConfirm(`/handovers/${encodeURIComponent(doc.work_id)}/annotate`, payload);
          handoverNote.textContent = `已提交「${OP_LABELS[op]}」动作。`;
          renderChatHandover(next);
        } catch (cause) { handoverNote.textContent = cause?.cancelled ? "已取消提交。" : "提交失败，请重试。"; }
        finally { submit.disabled = false; }
      });
      handoverView.append(form);
    }
    for (const ann of Array.isArray(doc.annotations) ? doc.annotations : []) {
      const box = elt("article", null, "handover-ann");
      const row = elt("div", null, "bar");
      row.append(
        pill(OP_LABELS[ann.op] || ann.op, ann.op === "strike" ? "danger" : ann.op === "insert" ? "ok" : "info"),
        elt("span", ann.op === "insert" ? `L${ann.line_start} 后` : `L${ann.line_start}-L${ann.line_end}`, "meta"),
        pill(DECISION_LABELS[ann.decision] || ann.decision, ann.decision === "accepted" ? "ok" : ann.decision === "rejected" ? "danger" : "warn"),
      );
      box.append(row);
      if (ann.text) box.append(elt("p", ann.text, "copy"));
      if (canWrite && doc.status !== "finalized") {
        const actions = elt("div", null, "bar");
        for (const [decision, label] of [["accepted", "接受"], ["rejected", "驳回"]]) {
          const btn = elt("button", label);
          btn.type = "button";
          btn.disabled = ann.decision === decision;
          btn.addEventListener("click", async () => {
            btn.disabled = true;
            try {
              const next = await ioWithConfirm(`/handovers/${encodeURIComponent(doc.work_id)}/decide`, { decisions:[{ id:ann.id, decision }] });
              renderChatHandover(next);
            } catch (cause) { handoverNote.textContent = cause?.cancelled ? "已取消。" : "审批失败。"; }
            finally { btn.disabled = false; }
          });
          actions.append(btn);
        }
        box.append(actions);
      }
      handoverView.append(box);
    }
    if (canWrite && doc.status !== "finalized") {
      const fin = elt("button", "一键去标定稿", "gold-btn");
      fin.type = "button";
      fin.addEventListener("click", async () => {
        fin.disabled = true;
        try {
          const next = await ioWithConfirm(`/handovers/${encodeURIComponent(doc.work_id)}/finalize`, {});
          handoverNote.textContent = "已定稿并生成 SHA-256。";
          renderChatHandover(next);
        } catch (cause) { handoverNote.textContent = cause?.cancelled ? "已取消定稿。" : "定稿失败。"; }
        finally { fin.disabled = false; }
      });
      handoverView.append(fin);
    }
    if (doc.status === "finalized" && typeof doc.final_markdown === "string") {
      handoverView.append(elt("p", `SHA-256：${doc.final_sha256 || "—"}`, "meta"), elt("pre", doc.final_markdown, "recall-pre"));
    }
  }
  async function loadChatHandovers(prefer) {
    handoverNote.textContent = "正在加载交接单…";
    try {
      const res = await io("/handovers");
      const rows = Array.isArray(res?.handovers) ? res.handovers : [];
      handoverSelect.replaceChildren(...rows.map((r) => new Option(`${r.title} (${r.work_id})`, r.work_id)));
      handoverSelect.disabled = !rows.length;
      if (!rows.length) { handoverNote.textContent = "暂无交接单。"; renderChatHandover(null); return; }
      const target = prefer && rows.some((r) => r.work_id === prefer) ? prefer : rows[0].work_id;
      handoverSelect.value = target;
      const doc = await io(`/handovers/${encodeURIComponent(target)}`);
      handoverNote.textContent = "";
      renderChatHandover(doc);
    } catch { handoverNote.textContent = "暂时无法加载交接单。"; }
  }
  handoverBox.addEventListener("toggle", () => { if (handoverBox.open) void loadChatHandovers(activeHandover?.work_id); });
  handoverSelect.addEventListener("change", async () => {
    if (!handoverSelect.value) return;
    try { renderChatHandover(await io(`/handovers/${encodeURIComponent(handoverSelect.value)}`)); }
    catch { handoverNote.textContent = "交接单读取失败。"; }
  });
  $(".handover-refresh").addEventListener("click", () => { void loadChatHandovers(activeHandover?.work_id); });

  void (async () => {
    while (!signal.signal.aborted) {
      if (!visible) {
        await new Promise((done) => { wake = done; });
        wake = undefined;
        continue;
      }
      if (!navigator.onLine) { resync = true; online(false); await wait(1800, signal.signal); continue; }
      try {
        // A tab switch resumes the event cursor. Only startup, reconnect or a
        // canceled event refresh needs to re-read the full thread/card directory.
        if (resync) {
          if (!await refresh()) continue;
          resync = false;
        }
        if (!signal.signal.aborted && navigator.onLine) online(true);
        while (!signal.signal.aborted && visible && navigator.onLine) {
          pollRead = new AbortController();
          const events = await io('/link?after=' + cursor + '&wait=25', undefined, undefined, pollRead.signal);
          pollRead = undefined;
          const sequence = Array.isArray(events) ? events.at(-1)?.seq : null;
          if (Number.isSafeInteger(sequence) && sequence > cursor) {
            if (await refresh()) cursor = sequence;
            else { resync = true; break; }
          }
          if (!signal.signal.aborted && navigator.onLine) online(true);
        }
      } catch (cause) {
        const paused = pollRead?.signal.aborted;
        pollRead = undefined;
        if (signal.signal.aborted) break;
        if (paused || !visible) continue;
        resync = true;
        online(false);
        error(cause, "连接中断，已保留当前输入。");
        await wait(1800, signal.signal);
      }
    }
  })();
  return Object.assign(() => { signal.abort(); shadow.replaceChildren(); }, {
    focusCard,
    setVisible(on) {
      if (visible === on) return;
      visible = on;
      if (on) { wake?.(); scanBotTopics(); }
      else { focusWork = undefined; snapshotRead?.abort(); threadRead?.abort(); pollRead?.abort(); filterRead?.abort(); }
    },
  });
}

export default { id:"pod-chat", mount:mountPodChat };

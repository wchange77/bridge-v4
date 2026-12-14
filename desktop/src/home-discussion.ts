import { knob, node } from './home-dom.ts';
import { invoke } from './native.ts';
import { fleetDraft } from './home-fleet.ts';
import {
  bytes, fits, key, kinds, locate, prepare, ref,
  type Ask, type DiscussionCard, type Memo, type Page, type Read, type Reference, type Source,
} from './home-discussion-logic.ts';

type Place = { card: DiscussionCard; readOnly: boolean; modal: boolean; memo: Memo & { back?: Reference } };

function label(item: Source) {
  const when = item.at === null ? '时间未登记' : new Date(item.at * 1000).toLocaleString('zh-CN');
  return kinds[item.kind] + ' · ' + when + ' · ' + item.source_id.slice(0,10);
}

function quote(item: Source) {
  const box = node('blockquote','home-question-quote');
  box.append(node('small','',label(item)),node('p','',item.summary));
  return box;
}

export function setupDiscussion(after: HTMLElement) {
  const panel = node('details','home-question');
  const summary = node('summary','','原卡讨论与追问');
  const modal = node('dialog','home-question-dialog');
  const heading = node('header','home-form-part-head');
  modal.setAttribute('aria-label','原卡讨论');
  heading.append(node('strong','','原卡讨论'),knob('关闭讨论','home-link',close));
  const content = node('section','home-form-part home-question-content');
  const title = node('p','home-form-note');
  const notice = node('p','home-form-note');
  notice.setAttribute('role','status');
  const body = node('div','home-form-part');
  content.append(title,notice,body);
  panel.hidden = true;
  panel.append(summary);
  modal.append(heading);
  after.after(panel);
  (after.closest('.home') ?? document.body).append(modal);

  const memos = new Map<string, Place['memo']>();
  let account = '';
  let active: Place | undefined;
  let ticket = 0;
  let composing = false;

  function reset() {
    ticket++;
    composing = false;
    title.textContent = '';
    notice.textContent = '';
    body.replaceChildren();
  }

  function close() {
    active = undefined;
    reset();
    if (modal.open) modal.close();
    panel.open = false;
    panel.hidden = true;
  }

  function clear() {
    close();
    account = '';
    memos.clear();
  }

  function enter(card: DiscussionCard, readOnly: boolean, dialog: boolean) {
    if (!card.scope || !card.work_id || !card.project) return clear();
    if (account && account !== card.scope) clear();
    // 背景抽屉的同轮刷新不应抢走对话框或中断选字。
    if (modal.open && !dialog) {
      // 同一卡已降为只读时，对话框也必须立即回收输入区，不能等用户切换视图。
      if (!readOnly || !active || active.readOnly || key(card) !== key(active.card)) return;
      dialog = true;
    }
    if (active && key(card) === key(active.card) && active.modal === dialog && active.readOnly === readOnly) return;
    close();
    const { scope,project,work_id } = card;
    account = scope;
    const memo = memos.get(key(card)) ?? {};
    memos.set(key(card),memo);
    active = { card:{ scope,project,work_id },readOnly,modal:dialog,memo };
    if (dialog) {
      modal.append(content);
      modal.showModal();
      refresh(active);
    } else {
      panel.append(content);
      panel.hidden = false;
      panel.open = !!(memo.focus || memo.draft);
    }
  }

  modal.oncancel = event => {
    event.preventDefault();
    if (!composing) close();
  };
  panel.ontoggle = () => {
    if (!active || active.modal) return;
    if (panel.open) refresh(active);
    else reset();
  };

  function read(place: Place, offset: number, target?: Reference, note = '') {
    const query: Read = { op:'read',offset };
    if (place.memo.identity) query.thread_id = place.memo.identity.thread_id;
    if (target) query.source_id = target.source_id;
    void load(place,query,target,note);
  }

  function refresh(place: Place) {
    const target = place.memo.focus ?? place.memo.draft?.target;
    read(place,target?.offset ?? 0,target);
  }

  async function load(place: Place, query: Read | Ask, target?: Reference, note = '') {
    if (place !== active || composing || (query.op === 'ask' && place.readOnly)) return;
    reset();
    const tick = ticket;
    const {card,memo} = place;
    const visible = () => active === place && tick === ticket && (place.modal ? modal.open : panel.open);
    const topic = card.project + ' · ' + card.work_id;
    title.textContent = topic;
    notice.textContent = query.op === 'ask' ? '正在核对原引用和发送结果…' : '正在读取这张卡的共享摘要…';
    try {
      const page = await invoke<Page>('card_discussion',{ ...card,query });
      if (!visible()) return;
      if (!fits(card,memo.identity,page,query)) throw 'discussion_denied';
      if (target && !locate(page,target)) throw 'discussion_changed';
      memo.identity = { thread_id:page.thread_id,member_id:page.member_id };
      if (query.op === 'ask') {
        const sent = page.sources.find(item => item.source_id === page.confirmed!.source_id)!;
        memo.draft = undefined;
        memo.back = undefined;
        target = ref(sent,page.offset);
        note = query.text.startsWith('成员附记 · v') ? '复测摘要已写入原卡讨论。' : '追问已写入原卡讨论。';
      }
      memo.focus = target ? ref(locate(page,target)!,page.offset) : undefined;
      title.textContent = topic + ' · ' + page.member_id;
      notice.textContent = note;
      render(place,page,visible);
    } catch (error) {
      if (!visible()) return;
      if (error === 'discussion_denied') {
        memos.delete(key(card));
        place.memo = {};
        memos.set(key(card),place.memo);
        notice.textContent = '原卡或成员权限无法确认，已隐藏讨论。请核对连接和项目授权。';
      } else if (error === 'discussion_changed' && (target || query.op === 'ask')) {
        memo.focus = undefined;
        memo.back = undefined;
        read(place,0,undefined,'原引用或版本已变化，请先核对原卡已有追问。');
        return;
      } else {
        notice.textContent = error === 'discussion_invalid' ? '追问内容不符合共享要求，请核对原卡后另写本稿。' :
          error === 'discussion_guard' ? '当前权限需要另行确认，本次未操作。' :
          memo.draft?.request_id ? '发送结果未核实。重新读取原卡后，可用原请求号重试。' :
          '连接或授权暂时无法核实，已隐藏讨论。';
      }
      body.replaceChildren(knob('重新读取讨论','home-button small',() => { if (visible()) refresh(place); }));
    }
  }

  function render(place: Place, page: Page, alive: () => boolean) {
    const { memo, readOnly } = place;
    const toolbar = node('div','home-drawer-acts');
    const list = node('div','home-question-list');
    list.setAttribute('role','group');
    list.setAttribute('aria-label','已共享来源');
    const editor = node('div','home-form-part');
    const action = (text: string,run: () => void) =>
      knob(text,'home-link',() => { if (alive() && !composing) run(); });
    const jump = (to: Reference) => read(place,to.offset,to);
    toolbar.append(action('刷新讨论',() => refresh(place)));
    if (page.offset > 0) toolbar.append(action('较新一页',() => read(place,page.offset - 100)));
    if (page.next_offset !== null) toolbar.append(action('较早一页',() => read(place,page.next_offset!)));
    if (memo.back) toolbar.append(action('返回追问',() => {
      const to = memo.back!;
      memo.back = undefined;
      jump(to);
    }));
    const currentHead = async (head: string) => {
      try {
        const task = await invoke<{ project:string; work_id:string; task:boolean; head_sha?:string }>(
          'vessel_task_lookup',{ ...place.card });
        return task.project === place.card.project && task.work_id === place.card.work_id &&
          task.task === true && task.head_sha === head;
      } catch { return false; }
    };
    let focus: HTMLElement | undefined;
    const draft = memo.draft;
    for (const item of page.sources) {
      const row = node('article','home-question-item');
      const bar = node('div','home-drawer-acts');
      row.append(quote(item),bar);
      if (item.source_id === memo.focus?.source_id) {
        row.dataset.current = 'true';
        row.tabIndex = -1;
        focus = row;
      }
      if (item.target_id) bar.append(action('查看原问题',() => {
        memo.back = ref(item,page.offset);
        jump({ source_id:item.target_id!,offset:0 });
      }));
      if (!readOnly && !draft) bar.append(action('引用追问',() => {
        memo.focus = ref(item,page.offset);
        memo.draft = { target:memo.focus,text:'' };
        memo.back = undefined;
        notice.textContent = '';
        render(place,page,alive);
        body.querySelector('textarea')?.focus();
      }));
      if (!readOnly && !draft && item.kind === 'receipt') {
        const file = node('input','');
        file.type = 'file';
        file.hidden = true;
        file.accept = '.json';
        const attach = action('附上四机复测摘要',() => file.click());
        file.onchange = async () => {
          const picked = file.files?.[0];
          file.value = '';
          if (!picked || !alive() || !file.isConnected || memo.draft) return;
          attach.disabled = true;
          notice.textContent = '正在本机核对批号、原卡与交回版本…';
          let summary = null;
          if (picked.size <= 65536 && /^[a-f0-9]{32}\.result\.json$/.test(picked.name)) {
            summary = fleetDraft(place.card,picked.name,await picked.text().catch(() => ''));
          }
          if (!alive() || !file.isConnected || memo.draft) return;
          const matches = summary && await currentHead(summary.head);
          if (!alive() || !file.isConnected || memo.draft) return;
          attach.disabled = false;
          if (!summary || !matches) {
            notice.textContent = '请选这张卡当前交回版本的四机核验结果。尚未发送。';
            return;
          }
          memo.focus = ref(item,page.offset);
          memo.draft = { target:memo.focus,...summary };
          memo.back = undefined;
          notice.textContent = '请核对以下成员附记。只发送摘要，原文件留在本机，不改变验收状态。';
          render(place,page,alive);
          body.querySelector('textarea')?.focus();
        };
        bar.append(attach,file);
      }
      list.append(row);
    }
    if (!page.sources.length) list.append(node('p','home-form-note','本页没有可见的共享摘要。'));
    const explanation = readOnly ? '当前只读，可查看已共享的来源。' :
      '只向原卡讨论发送追问。新增范围请另开任务。';
    body.replaceChildren(node('p','home-form-note',explanation),toolbar,list,editor);
    if (focus) list.scrollTop = Math.max(0,focus.offsetTop - 6);
    if (readOnly || !draft) return;

    const source = locate(page,draft.target);
    const cancel = action(draft.request_id ? '已核对原卡，放弃重试' : '放弃本稿',() => {
      memo.draft = undefined;
      notice.textContent = '';
      render(place,page,alive);
    });
    if (!source) {
      editor.append(node('p','home-form-note','原稿引用不在本页，需核对来源后才能继续。'),
        action('回到原引用',() => jump(draft.target)),cancel);
      return;
    }
    draft.target = ref(source,page.offset);
    const labelBox = node('label','home-field',draft.batch ? '核对复测摘要' : '在原卡追问');
    const input = node('textarea','home-input');
    input.rows = 3;
    input.value = draft.text;
    input.readOnly = !!draft.request_id || !!draft.batch;
    input.placeholder = '输入要追问的内容';
    labelBox.append(input);
    const remaining = node('small','home-form-note');
    const send = knob(draft.request_id ? '用原请求号重试' : draft.batch ? '发送复测摘要' : '发送追问','home-button small',async () => {
      if (!alive() || !input.isConnected || memo.draft !== draft || send.disabled) return;
      if (draft.head) {
        send.disabled = true;
        const matches = await currentHead(draft.head);
        if (!alive() || !input.isConnected || memo.draft !== draft) return;
        if (!matches) {
          notice.textContent = '交回版本或权限无法确认，未发送复测摘要。';
          send.disabled = false;
          return;
        }
      }
      const query = prepare(page,draft,composing || readOnly);
      if (query) void load(place,query);
    });
    send.dataset.armed = 'true';
    const count = () => {
      if (!alive() || memo.draft !== draft) return;
      if (!input.readOnly) draft.text = input.value;
      const n = bytes(draft.text);
      remaining.textContent = n <= 8192 ? '还可输入 ' + (8192 - n) + ' 字节' : '超过 ' + (n - 8192) + ' 字节，请缩短。';
      send.disabled = composing || n > 8192 || !draft.text.trim();
    };
    input.oninput = count;
    input.addEventListener('compositionstart',() => { if (alive() && input.isConnected) { composing = true; count(); } });
    input.addEventListener('compositionend',() => { if (alive() && input.isConnected) { composing = false; count(); } });
    input.addEventListener('keydown',event => {
      if (event.isComposing || composing || event.key === 'Enter') event.stopPropagation();
    });
    const actions = node('div','home-drawer-acts');
    actions.append(send,cancel);
    editor.append(node('strong','','当前引用'),quote(source),labelBox,remaining,actions);
    count();
  }

  return {
    show: (card: DiscussionCard,readOnly = false) => enter(card,readOnly,false),
    open: (card: DiscussionCard,readOnly = false) => enter(card,readOnly,true),
    sync: (blocked: (project: string) => boolean) => {
      if (active?.modal) enter(active.card,blocked(active.card.project),true);
    },
    close,clear,
  };
}

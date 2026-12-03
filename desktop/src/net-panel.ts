import { invoke } from './native.ts';
import { egressHealth, latencyRank } from './panel-logic.ts';
import {
  formatDelayMs,
  needsEgressConfirm,
  proxySelectConfirmText,
  restoredFocusKey,
  validateTailscaleHealAction,
  validateTailscalePingTarget,
} from './workbench.ts';

export interface ProxyNode {
  name: string;
  type?: string | null;
  alive?: boolean | null;
  delay?: number | null;
}

export interface ProxyGroup {
  name: string;
  type: string;
  now: string | null;
  fixed: string;
  egress?: string | null;
  nodes: ProxyNode[];
}

export interface ProxyStatus {
  available: boolean;
  absent: boolean;
  port: number;
  listening: boolean;
  mode: string | null;
  version: string | null;
  connections: number | null;
  groups: ProxyGroup[];
  error: string | null;
}

export interface EgressSummary {
  ip: string | null;
  asn: number | null;
  country: string | null;
  expected_country: string | null;
  gate_ok: boolean | null;
  source: string | null;
}

export interface CurrentEgress {
  ip: string;
  asn: number;
  country: string | null;
  via_proxy: boolean;
}

export interface DerpLatency {
  code: string;
  name: string;
  ms: number;
}

export interface TailscaleNetcheck {
  udp: boolean | null;
  ipv4: boolean | null;
  ipv6: boolean | null;
  hard_nat: boolean | null;
  nearest: string | null;
  derp: DerpLatency[];
  error: string | null;
}

export interface TailscalePeer {
  name: string;
  host: string;
  dns: string;
  os: string | null;
  ip: string;
  online: boolean;
  active: boolean;
  mode: 'direct' | 'relay' | 'idle' | 'offline' | string;
  cur_addr: string;
  relay: string;
  exit_node: boolean;
  latency_ms: number | null;
}

export interface TailscaleStatus {
  installed: boolean;
  state: string | null;
  version: string | null;
  tailnet: string | null;
  suffix: string | null;
  self_name: string | null;
  self_dns: string | null;
  self_ip: string | null;
  exit_node_active: boolean;
  exit_node_id: string | null;
  exit_node_name: string | null;
  health: string[];
  netcheck: TailscaleNetcheck | null;
  peers: TailscalePeer[];
  error: string | null;
}

export interface LocalNetStatus {
  source: string;
  host: string;
  collected_at: number | null;
  proxy: ProxyStatus;
  egress: EgressSummary;
  tailscale: TailscaleStatus;
  warnings: string[];
}

interface ProxyDelayResult {
  ok: boolean;
  group: string;
  delays: Record<string, number | null>;
  error: string | null;
}

interface ProxySelectResult {
  ok: boolean;
  group: string;
  now: string | null;
  fixed: string;
  error: string | null;
}

interface TailscaleProbeResult {
  kind: string;
  target: string | null;
  ok: boolean;
  latency_ms: number | null;
  via: string | null;
  mode: string | null;
  netcheck: TailscaleNetcheck | null;
  error: string | null;
}

interface TailscaleHealResult {
  action: string;
  ok: boolean;
  message: string;
}

export interface NetPanelApi {
  native: boolean;
  present(id: string): Promise<boolean>;
  confirm(action: string, target: string, scope: string): Promise<boolean>;
  report(error: unknown): void;
  cageActive(): boolean;
}

const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (id: string) => el<HTMLButtonElement>(id);

export async function readCurrentEgress(port?: number | null): Promise<CurrentEgress> {
  return invoke<CurrentEgress>('local_net_egress', { port: port ?? null });
}

export function setupNetPanel(api: NetPanelApi) {
  let status: LocalNetStatus | undefined;
  let refreshSeq = 0;

  function renderTrigger(data?: LocalNetStatus) {
    const trigger = button('net-control');
    if (!api.native) {
      trigger.dataset.state = 'idle';
      trigger.title = '本机网络（VPS · Tailscale）· 仅桌面应用可用';
      return;
    }
    if (!data) {
      trigger.dataset.state = 'idle';
      trigger.title = '本机网络（VPS · Tailscale）';
      return;
    }
    const warn = data.warnings.length > 0 || data.tailscale.exit_node_active || (data.proxy.available && !data.proxy.listening);
    const ok = !warn && (data.proxy.listening || data.tailscale.state === 'Running');
    trigger.dataset.state = warn ? 'warn' : ok ? 'ok' : 'idle';
    const proxyHint = data.proxy.listening ? `代理 :${data.proxy.port}`
      : data.proxy.absent && !data.proxy.available ? '可选代理未启用' : '代理未监听';
    const tsHint = data.tailscale.installed ? `Tailscale ${data.tailscale.state ?? '状态未知'}` : 'Tailscale 未安装';
    trigger.title = `本机网络 · ${proxyHint} · ${tsHint}`;
  }

  function replacePreservingFocus(container: HTMLElement, children: HTMLElement[]) {
    const active = document.activeElement;
    const focused = active instanceof HTMLElement && container.contains(active)
      ? active.dataset.netKey
      : undefined;
    const selectedValues = new Map<string, string>();
    container.querySelectorAll<HTMLSelectElement>('select[data-net-key]').forEach((select) => {
      if (select.dataset.netKey) selectedValues.set(select.dataset.netKey, select.value);
    });
    container.replaceChildren(...children);
    container.querySelectorAll<HTMLSelectElement>('select[data-net-key]').forEach((select) => {
      const saved = select.dataset.netKey ? selectedValues.get(select.dataset.netKey) : undefined;
      if (saved && [...select.options].some((option) => option.value === saved)) {
        select.value = saved;
      }
    });
    const keys = [...container.querySelectorAll<HTMLElement>('[data-net-key]')].map((node) => node.dataset.netKey ?? '');
    const target = restoredFocusKey(keys, focused);
    if (target) container.querySelector<HTMLElement>(`[data-net-key="${CSS.escape(target)}"]`)?.focus();
  }

  function pill(text: string, state: 'idle' | 'ok' | 'warn' | 'bad') {
    const node = document.createElement('span');
    node.className = 'pill';
    node.dataset.state = state === 'ok' ? 'passed' : state === 'warn' ? 'waiting_approval' : state === 'bad' ? 'failed' : 'idle';
    node.textContent = text;
    return node;
  }

  function emptyNote(text: string) {
    const note = document.createElement('p');
    note.className = 'muted';
    note.textContent = text;
    return note;
  }

  function renderStatus(data?: LocalNetStatus) {
    const dialog = el<HTMLDialogElement>('net-dialog');
    button('net-refresh').disabled = !api.native;
    for (const id of ['net-ts-probe-nc', 'net-ts-clear-exit', 'net-ts-up']) button(id).disabled = !data?.tailscale.installed;

    if (!api.native) {
      el('net-meta').textContent = '浏览器预览模式 · 请在舰桥桌面应用内读取本机代理与 Tailscale';
      el('net-warnings').hidden = true;
      el('net-proxy-pill').textContent = '桌面端可用';
      el('net-proxy-pill').dataset.state = 'idle';
      el('net-ts-pill').textContent = '桌面端可用';
      el('net-ts-pill').dataset.state = 'idle';
      el('net-proxy-groups').replaceChildren(emptyNote('请在 Tauri 桌面应用内查看和切换本机代理节点。'));
      el('net-ts-peers').replaceChildren(emptyNote('请在 Tauri 桌面应用内查看 Tailscale peer 与探测延迟。'));
      return;
    }

    if (!data) {
      el('net-meta').textContent = '正在检测本机代理与 Tailscale…';
      return;
    }

    const usingAgent = data.source === 'agentd';
    el('net-meta').textContent = `${data.host} · ${usingAgent ? '数据源 kit-agentd（本机代理）' : '本机 CLI 直采 · 可选守护进程未启用'}`;

    const warningsBox = el('net-warnings');
    if (data.warnings.length) {
      warningsBox.replaceChildren(...data.warnings.map((text) => {
        const row = document.createElement('p');
        row.textContent = text;
        return row;
      }));
      warningsBox.hidden = false;
    } else {
      warningsBox.replaceChildren();
      warningsBox.hidden = true;
    }

    const proxy = data.proxy;
    const proxyAbsent = proxy.absent && !proxy.available;
    const proxyPill = el('net-proxy-pill');
    if (proxyAbsent) {
      proxyPill.textContent = '未启用';
      proxyPill.dataset.state = 'idle';
    } else if (proxy.listening) {
      proxyPill.textContent = '监听中';
      proxyPill.dataset.state = 'passed';
    } else {
      proxyPill.textContent = '未监听';
      proxyPill.dataset.state = 'failed';
    }
    el('net-proxy-listen').textContent = proxy.port > 0
      ? `127.0.0.1:${proxy.port} · ${proxy.listening ? '正常监听' : '未监听'}${proxy.connections !== null ? ` · ${proxy.connections} 连接` : ''}`
      : '—';
    el('net-proxy-mode').textContent = [proxy.mode, proxy.version].filter(Boolean).join(' · ') || '—';
    const egressParts = [
      data.egress.ip,
      data.egress.country,
      data.egress.asn ? `AS${data.egress.asn}` : null,
      data.egress.expected_country ? `期望 ${data.egress.expected_country}` : null,
    ].filter(Boolean);
    el('net-egress-info').textContent = egressParts.join(' · ') || (proxyAbsent ? '—' : '未测到（可在 Cage 弹窗点「读取当前出口」）');
    const health = proxyAbsent ? { state: 'idle', label: '固定出口待配置' } : egressHealth(proxy.listening, data.egress?.gate_ok);
    el('net-egress-health').dataset.state = health.state;
    el('net-egress-health').textContent = health.label;

    const groupCards = proxy.groups.map((group) => {
      const card = document.createElement('article');
      card.className = 'net-card';

      const head = document.createElement('div');
      head.className = 'section-head';
      const title = document.createElement('strong');
      title.textContent = group.name;
      const meta = document.createElement('div');
      meta.className = 'net-badges';
      meta.append(pill(group.type, 'idle'));
      if (group.egress) meta.append(pill(`固定出口 · ${group.egress}`, 'warn'));
      if (group.fixed) meta.append(pill(`已固定 ${group.fixed}`, 'ok'));
      head.append(title, meta);

      const nowLine = document.createElement('p');
      nowLine.className = 'muted';
      nowLine.textContent = `当前节点：${group.now ?? '—'}`;

      const controls = document.createElement('div');
      controls.className = 'net-controls';

      const select = document.createElement('select');
      select.setAttribute('aria-label', `选择 ${group.name} 节点`);
      select.dataset.netKey = `group-select:${group.name}`;
      const ranked = latencyRank(group.nodes);
      const chart = document.createElement('ul');
      chart.className = 'latency-chart';
      chart.setAttribute('aria-label', group.name + ' 按延迟排序');
      for (const node of ranked) {
        const option = new Option(`${node.name} (${formatDelayMs(node.delay)})`, node.name);
        if (node.name === group.now) option.selected = true;
        select.add(option);
        const row = document.createElement('li');
        const label = document.createElement('span');
        label.textContent = node.name;
        const stat = document.createElement('span');
        const available = node.alive !== false && typeof node.delay === 'number' && Number.isFinite(node.delay) && node.delay >= 0;
        stat.textContent = node.alive === false ? '离线' : available ? formatDelayMs(node.delay) : '未测';
        const bar = document.createElement('i');
        bar.setAttribute('aria-hidden','true');
        const delay = available && typeof node.delay === 'number' ? node.delay : 0;
        bar.style.setProperty('--latency-size', available ? Math.max(3,Math.min(delay/5,100)) + '%' : '0%');
        row.append(label,stat,bar);
        chart.append(row);
      }

      const switchBtn = document.createElement('button');
      switchBtn.type = 'button';
      switchBtn.className = 'button quiet';
      switchBtn.textContent = '切换节点';
      switchBtn.setAttribute('aria-label', `切换 ${group.name} 节点`);
      switchBtn.dataset.netKey = `group-switch:${group.name}`;
      switchBtn.disabled = !group.nodes.length;
      switchBtn.onclick = () => {
        void (async () => {
          const targetNode = select.value;
          if (!targetNode) return;
          const confirmCopy = proxySelectConfirmText(group.name, targetNode, group.egress, api.cageActive());
          const confirmed = await api.confirm(confirmCopy.action, confirmCopy.target, confirmCopy.scope);
          if (!confirmed) return;
          switchBtn.disabled = true;
          try {
            const res = await invoke<ProxySelectResult>('local_proxy_select', {
              group: group.name,
              name: targetNode,
              confirmEgress: needsEgressConfirm(group.name, group.egress),
            });
            api.report(`已切换 ${res.group} → ${res.now ?? targetNode}`);
            await refresh();
          } catch (error) {
            api.report(error);
          } finally {
            switchBtn.disabled = false;
            if (dialog.open && document.activeElement === document.body) switchBtn.focus();
          }
        })();
      };

      const delayBtn = document.createElement('button');
      delayBtn.type = 'button';
      delayBtn.className = 'button quiet';
      delayBtn.textContent = '测延迟';
      delayBtn.setAttribute('aria-label', `测 ${group.name} 延迟`);
      delayBtn.dataset.netKey = `group-delay:${group.name}`;
      delayBtn.onclick = () => {
        void (async () => {
          delayBtn.disabled = true;
          try {
            const res = await invoke<ProxyDelayResult>('local_proxy_delay', { group: group.name });
            if (status) {
              const target = status.proxy.groups.find((item) => item.name === group.name);
              if (target) {
                for (const node of target.nodes) {
                  if (Object.prototype.hasOwnProperty.call(res.delays, node.name)) {
                    node.delay = res.delays[node.name];
                  }
                }
              }
              renderStatus(status);
            }
            api.report(`已更新 ${group.name} 节点延迟`);
          } catch (error) {
            api.report(error);
          } finally {
            delayBtn.disabled = false;
          }
        })();
      };

      controls.append(select, switchBtn, delayBtn);

      if (group.fixed && (group.type === 'URLTest' || group.type === 'Fallback')) {
        const autoBtn = document.createElement('button');
        autoBtn.type = 'button';
        autoBtn.className = 'button quiet';
        autoBtn.textContent = '回自动';
        autoBtn.setAttribute('aria-label', `${group.name} 回自动`);
        autoBtn.dataset.netKey = `group-auto:${group.name}`;
        autoBtn.onclick = () => {
          void (async () => {
            const confirmCopy = proxySelectConfirmText(group.name, '', group.egress, api.cageActive());
            if (!(await api.confirm(confirmCopy.action, confirmCopy.target, confirmCopy.scope))) return;
            autoBtn.disabled = true;
            try {
              await invoke<ProxySelectResult>('local_proxy_select', {
                group: group.name,
                name: '',
                confirmEgress: false,
              });
              api.report(`已恢复 ${group.name} 自动选路`);
              await refresh();
            } catch (error) {
              api.report(error);
            } finally {
              autoBtn.disabled = false;
            }
          })();
        };
        controls.append(autoBtn);
      }

      card.append(head, nowLine, controls, chart);
      return card;
    });
    replacePreservingFocus(
      el('net-proxy-groups'),
      proxyAbsent ? [optionalProxyCard()] : groupCards.length ? groupCards : [emptyNote(proxy.error ?? '暂无可操作的代理分组')],
    );

    const ts = data.tailscale;
    const tsPill = el('net-ts-pill');
    if (!ts.installed) {
      tsPill.textContent = '未安装';
      tsPill.dataset.state = 'idle';
    } else if (ts.state === 'Running') {
      tsPill.textContent = ts.exit_node_active ? 'Exit-Node 告警' : 'Running';
      tsPill.dataset.state = ts.exit_node_active ? 'waiting_approval' : 'passed';
    } else {
      tsPill.textContent = ts.state ?? '异常';
      tsPill.dataset.state = 'failed';
    }
    el('net-ts-self').textContent = [ts.self_name, ts.self_ip, ts.version ? `v${ts.version}` : null].filter(Boolean).join(' · ') || '—';
    el('net-ts-dns').textContent = ts.self_dns ?? ts.suffix ?? '—';
    el('net-ts-exit').textContent = ts.exit_node_active
      ? `已开启 (${ts.exit_node_name ?? ts.exit_node_id ?? '未知'}) · 存在代理环路风险`
      : ts.installed ? '未开启（安全）' : '—';
    el('net-ts-exit').className = ts.exit_node_active ? 'coral' : ts.installed ? 'sage' : '';
    if (ts.netcheck && !ts.netcheck.error) {
      const udp = ts.netcheck.udp ? 'UDP通' : 'UDP不通';
      const nat = ts.netcheck.hard_nat ? 'Symmetric NAT' : '可打洞 NAT';
      const derp = ts.netcheck.nearest ? `最近 ${ts.netcheck.nearest}` : null;
      el('net-ts-netcheck').textContent = [udp, nat, derp].filter(Boolean).join(' · ');
    } else {
      el('net-ts-netcheck').textContent = ts.installed ? (ts.netcheck?.error ?? '点击下方 Netcheck 探测') : '—';
    }
    button('net-ts-clear-exit').classList.toggle('gold-text', ts.exit_node_active);

    const peerCards = ts.peers.map((peer) => {
      const card = document.createElement('article');
      card.className = 'net-peer';

      const info = document.createElement('div');
      info.className = 'net-peer-info';
      const name = document.createElement('strong');
      name.textContent = peer.name || peer.host || peer.ip;
      const sub = document.createElement('small');
      sub.className = 'muted mono-val';
      sub.textContent = [peer.ip, peer.os, peer.cur_addr || (peer.relay ? `DERP(${peer.relay})` : '')].filter(Boolean).join(' · ');
      info.append(name, sub);

      const right = document.createElement('div');
      right.className = 'net-peer-right';
      const modeLabel = peer.mode === 'direct' ? '直连'
        : peer.mode === 'relay' ? `中转(${peer.relay || 'DERP'})`
          : peer.mode === 'offline' ? '离线' : '待机';
      const modeState = peer.mode === 'direct' ? 'ok'
        : peer.mode === 'relay' ? 'warn'
          : peer.mode === 'offline' ? 'bad' : 'idle';
      right.append(pill(modeLabel, modeState));

      const lat = document.createElement('span');
      lat.className = 'mono-val net-latency';
      lat.textContent = formatDelayMs(peer.latency_ms);
      right.append(lat);

      const pingBtn = document.createElement('button');
      pingBtn.type = 'button';
      pingBtn.className = 'text-button';
      pingBtn.textContent = '测延迟';
      pingBtn.setAttribute('aria-label', `Ping ${peer.name || peer.host || peer.ip}`);
      pingBtn.dataset.netKey = `peer-ping:${peer.name || peer.ip}`;
      const target = peer.ip || peer.dns || peer.host;
      pingBtn.disabled = !validateTailscalePingTarget(target);
      pingBtn.onclick = () => {
        void (async () => {
          if (!validateTailscalePingTarget(target)) {
            api.report('Tailscale 目标节点标识无效');
            return;
          }
          pingBtn.disabled = true;
          try {
            const res = await invoke<TailscaleProbeResult>('local_tailscale_probe', { kind: 'ping', target });
            if (!res.ok) {
              api.report(res.error ?? `Ping ${peer.name} 未收到回应`);
              return;
            }
            if (status) {
              const targetPeer = status.tailscale.peers.find((item) => item.ip === peer.ip && item.name === peer.name);
              if (targetPeer) {
                if (res.latency_ms !== null) targetPeer.latency_ms = res.latency_ms;
                if (res.mode) targetPeer.mode = res.mode;
                if (res.via && res.mode === 'direct') targetPeer.cur_addr = res.via;
              }
              renderStatus(status);
            }
            api.report(`${peer.name || target} · ${res.mode === 'relay' ? '中转' : '直连'} ${formatDelayMs(res.latency_ms)}`);
          } catch (error) {
            api.report(error);
          } finally {
            pingBtn.disabled = false;
          }
        })();
      };
      right.append(pingBtn);

      card.append(info, right);
      return card;
    });
    replacePreservingFocus(
      el('net-ts-peers'),
      peerCards.length ? peerCards : [emptyNote(ts.installed ? (ts.error ?? '暂无 Tailscale 节点') : 'Tailscale 是可选的组网工具。')],
    );
  }

  function optionalProxyCard() {
    const card = document.createElement('article');
    card.className = 'net-card';
    const title = document.createElement('strong');
    title.textContent = '可选组件未启用';
    card.append(title, emptyNote('普通终端和局域网入舰可以直接使用。配置固定出口后，这里会显示本机代理状态。'));
    return card;
  }

  async function refresh() {
    if (!api.native) {
      renderTrigger();
      renderStatus();
      return;
    }
    const ticket = ++refreshSeq;
    let next: LocalNetStatus;
    try {
      next = await invoke<LocalNetStatus>('local_net_status');
    } catch {
      if (ticket !== refreshSeq) return;
      if (!status) {
        renderTrigger();
        el('net-meta').textContent = '暂时无法读取可选网络组件。';
        return;
      }
      button('net-control').dataset.state = 'warn';
      el('net-meta').textContent = '本机网络数据暂不可用。保留最后读数；请确认本机代理或 Tailscale 已运行，然后刷新。';
      el('net-egress-health').dataset.state = 'waiting_approval';
      el('net-egress-health').textContent = '当前出口未核验 · 旧读数不能用于确认出口。';
      return;
    }
    if (ticket !== refreshSeq) return;
    status = next;
    renderTrigger(status);
    if (el<HTMLDialogElement>('net-dialog').open) {
      renderStatus(status);
    }
  }

  function openPanel() {
    renderStatus(status);
    void api.present('net-dialog');
    if (api.native) void refresh().catch(api.report);
  }

  button('net-control').onclick = openPanel;
  button('net-workbench-open').onclick = openPanel;
  button('net-refresh').onclick = () => {
    void refresh().catch(api.report);
  };

  button('net-ts-probe-nc').onclick = () => {
    void (async () => {
      const btn = button('net-ts-probe-nc');
      btn.disabled = true;
      try {
        const res = await invoke<TailscaleProbeResult>('local_tailscale_probe', { kind: 'netcheck', target: null });
        if (status && res.netcheck) {
          status.tailscale.netcheck = res.netcheck;
          renderStatus(status);
        }
        api.report(res.ok ? `Netcheck 完成 · 最近 ${res.via ?? '—'}` : (res.error ?? 'Netcheck 未通过'));
      } catch (error) {
        api.report(error);
      } finally {
        btn.disabled = false;
        if (el<HTMLDialogElement>('net-dialog').open && document.activeElement === document.body) btn.focus();
      }
    })();
  };

  for (const [id, rawAction, title, scope] of [
    ['net-ts-clear-exit', 'clear_exit', '清除 Tailscale Exit-Node', '执行 tailscale set --exit-node=，消除与本机代理的环路风险'],
    ['net-ts-up', 'up', '重连 Tailscale (up)', '执行 tailscale up --timeout=15s 恢复本机 Tailscale 连接'],
  ] as const) {
    button(id).onclick = () => {
      void (async () => {
        const action = validateTailscaleHealAction(rawAction);
        if (!action) return;
        const target = status?.tailscale.exit_node_name ?? status?.tailscale.self_name ?? '本机 Tailscale';
        if (!(await api.confirm(title, target, scope))) return;
        const btn = button(id);
        btn.disabled = true;
        try {
          const res = await invoke<TailscaleHealResult>('local_tailscale_heal', { action });
          api.report(res.message);
          await refresh();
        } catch (error) {
          api.report(error);
        } finally {
          btn.disabled = false;
          if (el<HTMLDialogElement>('net-dialog').open && document.activeElement === document.body) {
            (btn.getClientRects().length ? btn : button('net-refresh')).focus();
          }
        }
      })();
    };
  }

  if (api.native) {
    void refresh().catch(() => {});
    setInterval(() => {
      if (!document.hidden) void refresh().catch(() => {});
    }, 15000);
  } else {
    renderTrigger();
  }

  return {
    refresh,
    proxyPort: () => (status?.proxy.listening && status.proxy.port > 0 ? status.proxy.port : null),
  };
}

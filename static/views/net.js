// 「本机网络」页（VPS · Tailscale）：
// - 本机代理 :8791（/api/local/net 探测成功）→ 展示并操作当前这台机器的 mihomo-split 代理、净网自检与 Tailscale；
// - 中枢 :8790（无 /api/local/net）→ 明确标示控制「中枢 ubuntu」（/api/proxy、/api/tailscale、/api/status net_verify 与 /api/tailscale/* 分级自愈），
//   同时展示其余 3 台摘要，并提示「切非 ubuntu 本机请在本机 :8791 或桌面端操作」。
import { html } from "../core/dom.js";
import { get, post } from "../core/api.js";
import { T, ago } from "../core/text.js";
import { part, pill, empty, stats, table, action, twoClick, headNum } from "../core/ui.js";
import { HOSTS, hostChip } from "../core/fmt.js";

const STALE_NET_S = 3 * 3600;
const S = {
  mode: "hub",
  local: null,
  proxy: null,
  ts: null,
  busy: false,
  doing: null,
  delays: {},
  pings: {},
  netcheck: null,
  timer: 0,
};

let ctx = null;
const two = twoClick(() => ctx?.rerender());

const fmtBytes = (n) => {
  const u = ["B", "KB", "MB", "GB", "TB"];
  let v = n || 0, i = 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
};
const fmtRate = (r) => (r == null ? "—" : r < 1048576 ? "<1 MB/s" : fmtBytes(r) + "/s");
const fmtMs = (d) => (d == null ? pill("crit", "不通") : pill(d < 500 ? "ok" : d < 1500 ? "warn" : "crit", `${d < 10 ? +Number(d).toFixed(1) : Math.round(d)} ms`));
const tsMs = (v) => (v == null ? "—" : v >= 1000 ? `${(v / 1000).toFixed(2)} 秒` : `${v < 10 ? +Number(v).toFixed(1) : Math.round(v)} ms`);

async function localPost(body) {
  const r = await fetch("/api/local/action", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Bridge": "1" },
    body: JSON.stringify(body),
  });
  if (r.status === 401) globalThis.location?.reload?.();
  const j = await r.json().catch(() => ({ ok: false, error: `HTTP ${r.status}` }));
  if (!j.ok) throw new Error(j.error || `HTTP ${r.status}`);
  return j;
}

async function load(c, force = false) {
  if (S.busy && !force) return;
  S.busy = true;
  c.rerender();
  try {
    const local = await fetch("/api/local/net" + (force ? "?force=1" : ""))
      .then((r) => (r.ok ? r.json() : null))
      .catch(() => null);
    if (local?.ok) {
      S.mode = "local";
      S.local = local;
    } else {
      S.mode = "hub";
      S.local = null;
      const [px, ts] = await Promise.all([
        get("/api/proxy" + (force ? "?force=1" : "")).catch((e) => ({ ok: false, error: "读取失败：" + e.message })),
        get("/api/tailscale?hours=24").catch((e) => ({ ok: false, error: "读取失败：" + e.message })),
      ]);
      S.proxy = px;
      S.ts = ts;
    }
  } finally {
    S.busy = false;
    c.rerender();
    clearTimeout(S.timer);
    if (c.active()) {
      S.timer = setTimeout(function again() {
        if (!c.active()) return;
        if (globalThis.document?.hidden) S.timer = setTimeout(again, 60_000);
        else load(c, false);
      }, 60_000);
    }
  }
}

async function runProxyAct(c, kind, body) {
  S.doing = { kind, group: body.group || "" };
  two.clear();
  c.rerender();
  try {
    let r;
    if (S.mode === "local") {
      r = await localPost({
        action: kind === "delay" ? "proxy_delay" : "proxy_select",
        ...body,
      });
    } else {
      const path = kind === "delay" ? "/api/proxy/delay" : "/api/proxy/select";
      r = await post(path, body);
    }
    if (kind === "delay") {
      S.delays[body.group] = r.delays || {};
    } else {
      globalThis.window?.toast?.(`${body.group}：${r.fixed ? `固定在 ${r.fixed}` : `现在用 ${r.now || "自动"}`}`);
    }
  } catch (e) {
    globalThis.window?.toast?.((kind === "delay" ? "没测成：" : "没切成：") + e.message);
  }
  S.doing = null;
  await load(c, true);
}

async function runTsAct(c, kind, extra = {}) {
  S.doing = { kind, target: extra.target || "" };
  two.clear();
  c.rerender();
  try {
    let r;
    if (S.mode === "local") {
      const actionMap = {
        netcheck: "ts_netcheck",
        refresh: "ts_refresh",
        ping: "ts_ping",
        clearExit: "ts_clear_exit",
        up: "ts_up",
        verify: "net_verify",
      };
      r = await localPost({ action: actionMap[kind], ...extra });
    } else {
      const pathMap = {
        netcheck: "/api/tailscale/netcheck",
        ping: "/api/tailscale/ping",
        clearExit: "/api/tailscale/clear-exit",
        up: "/api/tailscale/up",
      };
      r = await post(pathMap[kind], extra);
    }
    if (kind === "netcheck" && r.netcheck) S.netcheck = r.netcheck;
    if (kind === "ping" && extra.target) {
      S.pings[extra.target] = r;
      globalThis.window?.toast?.(`${extra.target}：${r.kind === "derp" ? `经 ${r.via} 中转` : "直连"} ${tsMs(r.ms)}`);
    } else if (kind === "clearExit") {
      globalThis.window?.toast?.("已清除 Exit-Node 设置");
    } else if (kind === "up") {
      globalThis.window?.toast?.("Tailscale 已重连");
    } else if (kind === "verify") {
      globalThis.window?.toast?.("净网自检已刷新");
    } else if (kind === "netcheck") {
      globalThis.window?.toast?.("Netcheck 探测完成");
    }
  } catch (e) {
    globalThis.window?.toast?.("操作没成功：" + e.message);
  }
  S.doing = null;
  await load(c, true);
}

function proxyGroup(g) {
  const tested = S.delays[g.name];
  const busy = S.doing?.group === g.name;
  const auto = ["Fallback", "URLTest"].includes(g.type);
  const autoKey = `auto:${g.name}`;
  const rows = (g.nodes || []).map((n) => {
    const key = JSON.stringify([g.name, n.name]);
    const cur = n.name === g.now;
    const d = tested ? tested[n.name] : n.delay;
    return [
      html`<b>${n.name}</b>${cur ? html` ${pill("ok", "正在用")}` : ""}${g.fixed === n.name ? html` ${pill("warn", "固定")}` : ""}`,
      n.type || "—",
      n.alive === false ? pill("crit", "测不通") : n.alive ? pill("ok", "活着") : "—",
      d === undefined ? "—" : tested || d ? fmtMs(d) : "—",
      cur || g.type === "LoadBalance"
        ? ""
        : action({
            label: "切到这里",
            kind: "quiet",
            data: { "net-px-sel": key, egress: g.egress || "" },
            armed: two.armed(key),
            disabled: busy,
            confirm: g.egress ? `警告：会换 ${g.egress} 固定出口，确认切换` : "确认切换",
          }),
    ];
  });
  return html`<h3>${g.name}${g.egress ? html` ${pill("warn", `${g.egress} 固定出口`)}` : ""} <span class="muted small">${g.type} · 现在用 ${g.now || "—"}${g.fixed ? "（固定）" : auto ? "（自动）" : ""}</span></h3>
    ${g.egress ? html`<p class="small warn">注意：${g.name} 是固定出口组，切换会改变 ${g.egress} 出口 IP，可能影响运行中的会话或 Cage。</p>` : ""}
    <div class="filters">${action({ label: busy && S.doing?.kind === "delay" ? "测延迟中…" : "测延迟", data: { "net-px-delay": g.name }, disabled: busy })}
      ${g.fixed ? action({
        label: "回到自动",
        kind: g.egress ? "danger" : "",
        data: { "net-px-auto": g.name, egress: g.egress || "" },
        armed: two.armed(autoKey),
        disabled: busy,
        confirm: g.egress ? `确认：${g.egress} 出口将回到自动` : "确认回到自动",
      }) : ""}</div>
    ${table({
      cols: [{ th: "节点", wide: true }, { th: "类型", cls: "muted small" }, { th: "状态" }, { th: tested ? "延迟（刚测）" : "延迟（上次）" }, { th: "", act: true }],
      rows,
      rowAttr: (i) => ((g.nodes || [])[i]?.name === g.now ? `data-node="run" data-pulse="${Date.now()}"` : ""),
    })}`;
}

function renderProxy(px, hostLabel) {
  const note = {
    note: "分流节点、延迟与固定出口切换。",
    more: html`<p>固定出口组切换会改变出口 IP。</p><p>所有切换都要点两下确认。</p>`,
  };
  if (!px) return part(`本机代理（7897） · ${hostLabel}`, note, empty(T.loading));
  if (px.absent) return part(`本机代理（7897） · ${hostLabel}`, note, empty(`${hostLabel} 上没有 mihomo-split 配置（${px.config || ""}）。`));
  const t = px.traffic || {};
  return part(`本机代理（7897） · ${hostLabel}`, note, html`
    ${px.error ? html`<div class="small crit">${px.error}</div>` : ""}
    ${stats([
      [px.ok ? "正常" : "出错", "控制接口"],
      [px.listening ? "在听" : "没在听", `端口 ${px.port || 7897}`],
      [px.mode || "—", "模式"],
      [String(px.connections ?? "—"), "当前连接"],
      [`↑${fmtRate(t.up)} ↓${fmtRate(t.down)}`, "此刻流量"],
      [fmtBytes(t.downTotal || 0), `下载合计（上传 ${fmtBytes(t.upTotal || 0)}）`],
    ])}
    ${px.version ? html`<p class="muted small">mihomo ${px.version} · 控制主机 ${px.hub || hostLabel}</p>` : ""}
    ${(px.groups || []).map(proxyGroup)}`);
}

function tsStatePill(ts) {
  if (!ts || ts.installed === false) return pill("idle", "未安装");
  if (ts.error) return pill("crit", "出错");
  if (ts.state === "Running") return pill("ok", "运行中");
  return pill("warn", ts.state || "未知");
}

function peerPathCell(p, ping) {
  const cur = p.cur_addr || p.cur || "";
  const relay = p.relay || "";
  if (cur) return html`${pill("ok", "直连")} <span class="mono small">${cur}</span>`;
  if (relay) return html`${pill("warn", `中转 ${relay}`)}`;
  if (ping?.ok) return ping.kind === "derp" ? pill("warn", `中转 ${ping.via}`) : html`${pill("ok", "直连")} <span class="mono small">${ping.via}</span>`;
  return html`<span class="muted">—</span>`;
}

function renderTailscale(ts, nv, hostLabel, isLocal) {
  const note = {
    note: "直连、DERP 中转、防环路与自愈。",
    more: html`<p>Ping 与 Netcheck 只读探测网络。</p><p>只开放清 Exit-Node 与重连，不关停。</p>`,
  };
  if (!ts) return part(`Tailscale 状态与自愈 · ${hostLabel}`, note, empty("还没有读取到 Tailscale 状态。"));
  const self = ts.self || {};
  const exitActive = Boolean(ts.exit_node?.active || self.exit_node || nv?.tailscale?.exit_active);
  const exitName = ts.exit_node?.name || ts.exit_node?.id || nv?.tailscale?.exit_node || "";
  const nc = S.netcheck && (!ts.netcheck || (S.netcheck.at || 0) >= (ts.netcheck.at || 0)) ? S.netcheck : ts.netcheck;
  const peers = ts.peers || [];
  const pings = ts.pings || {};
  const busyTs = Boolean(S.doing && ["netcheck", "refresh", "ping", "clearExit", "up"].includes(S.doing.kind));

  const peerRows = peers.map((p) => {
    const target = p.ip || p.dns || p.name || "";
    const freshPing = target ? S.pings[target] : null;
    const histPing = pings[p.name];
    const lat = freshPing?.ok ? tsMs(freshPing.ms) : histPing?.ok ? tsMs(histPing.ms) : "—";
    const pingBusy = S.doing?.kind === "ping" && S.doing?.target === target;
    return [
      html`<b>${p.name || p.host || "—"}</b>${p.exit_node ? html` ${pill("warn", "Exit")}` : ""}`,
      html`<span class="mono">${p.ip || "—"}</span>${p.dns ? html`<div class="muted small mono">${p.dns}</div>` : ""}`,
      p.online ? pill("ok", "在线") : pill("idle", "离线"),
      peerPathCell(p, freshPing || histPing),
      html`<span class="num">${lat}</span>${p.tx || p.rx ? html`<div class="muted small">↑${fmtBytes(p.tx || 0)} ↓${fmtBytes(p.rx || 0)}</div>` : ""}`,
      target
        ? action({
            label: pingBusy ? "Ping 中…" : "Ping",
            kind: "quiet",
            data: { "net-ts-ping": target },
            disabled: busyTs,
          })
        : "",
    ];
  });

  const ncBlock = nc
    ? nc.error
      ? html`<p class="small warn">Netcheck：${nc.error}</p>`
      : html`<p class="small">Netcheck：${pill(nc.udp ? "ok" : "crit", nc.udp ? "UDP 通" : "UDP 不通")} ${pill(nc.hard_nat ? "warn" : "ok", nc.hard_nat ? "难打洞" : "好打洞")} ${nc.nearest ? html`最近中转 <span class="mono">${nc.nearest}</span>` : ""} ${(nc.derp || []).slice(0, 3).map((d) => `${d.code}:${tsMs(d.ms)}`).join(" · ")} ${nc.at ? html`<span class="muted">（${ago(nc.at)}）</span>` : ""}</p>`
    : "";

  return part(`Tailscale 状态与自愈 · ${hostLabel}`, note, html`
    ${ts.error ? html`<div class="small crit">Tailscale 报错：${ts.error}</div>` : ""}
    ${exitActive ? html`<div class="banner">${pill("crit", "Exit-Node 防环路告警")} ${hostLabel} 开启了 Exit-Node${exitName ? `（${exitName}）` : ""}，会与本机代理形成双重隧道套娃降速，请及时清除。</div>` : ""}
    ${(ts.health || []).length ? html`<ul class="tsissues">${ts.health.map((h) => html`<li>${pill("warn", "提醒")} ${h}</li>`)}</ul>` : ""}
    ${stats([
      [ts.installed === false ? "未安装" : ts.state || "未知", "Tailscale 状态"],
      [self.ip || "—", "Tailscale IP"],
      [exitActive ? "告警：已开" : "未开启", "Exit-Node 防环路"],
      [ts.tailnet || "—", "Tailnet"],
      [String(peers.filter((p) => p.online).length) + ` / ${peers.length}`, "在线节点"],
      [nc ? (nc.udp ? "UDP 通" : "UDP 不通") : "未测", nc?.nearest ? `最近 ${nc.nearest}` : "Netcheck"],
    ])}
    <div class="filters">
      ${tsStatePill(ts)}
      ${self.dns ? html`<span class="mono muted small">${self.dns}</span>` : ""}
      ${ts.version ? html`<span class="mono muted small">v${ts.version}</span>` : ""}
      ${action({ label: S.doing?.kind === "netcheck" ? "Netcheck 中…" : "Netcheck 测网络", data: { "net-ts-netcheck": "1" }, disabled: busyTs })}
      ${isLocal ? action({ label: S.doing?.kind === "refresh" ? "刷新中…" : "刷新 Tailscale", kind: "quiet", data: { "net-ts-refresh": "1" }, disabled: busyTs }) : ""}
      ${action({
        label: "清除 Exit-Node",
        kind: exitActive ? "danger" : "quiet",
        data: { "net-ts-clear-exit": "1" },
        armed: two.armed("ts:clear-exit"),
        disabled: busyTs,
        confirm: "确认清除 Exit-Node",
      })}
      ${action({
        label: S.doing?.kind === "up" ? "重连中…" : "重连 Tailscale (up)",
        kind: "quiet",
        data: { "net-ts-up": "1" },
        armed: two.armed("ts:up"),
        disabled: busyTs,
        confirm: "确认执行 tailscale up",
      })}
    </div>
    ${ncBlock}
    ${peers.length
      ? table({
          cols: [{ th: "设备", wide: true }, { th: "地址" }, { th: "状态" }, { th: "路径" }, { th: "延迟 · 流量" }, { th: "", act: true }],
          rows: peerRows,
          rowAttr: (i) => (peers[i]?.active ? `data-node="run" data-pulse="${Date.now()}"` : ""),
        })
      : empty("当前没有 peer 设备。")}
  `);
}

function renderLocalVerify(v) {
  const note = {
    note: "代理固定锁、出口归属与防漏策略。",
    more: html`<p>核对真实出口国家码与 Tailscale 环路。</p>`,
  };
  const act = action({ label: S.doing?.kind === "verify" ? "自检中…" : "运行净网自检", data: { "net-verify": "1" }, disabled: Boolean(S.doing) });
  if (!v) return part("净网与出口自检", note, empty("还没有本机净网自检缓存，点右上角按钮跑一次。"), act);
  const px = v.proxy || {}, tr = v.egress_trace || {}, ts = v.tailscale || {}, bh = v.browser_hygiene || {}, iss = v.issues || [];
  return part("净网与出口自检", note, html`
    <div class="filters">
      ${v.gate_ok ? pill("ok", "准入合规") : pill("crit", "未过准入闸门")}
      ${v.collected_at ? html`<span class="muted small">${ago(v.collected_at)}检查</span>` : ""}
      ${iss.length ? html`<span class="small warn">${iss.map((i) => i.code || i.msg || "").filter(Boolean).join("、")}</span>` : ""}
    </div>
    ${stats([
      [px.listening ? `:${px.port || 7897}` : "未监听", px.pinned_ok ? `固定 ${px.pinned_now || "—"}` : "未锁固定组"],
      [tr.ok ? `${tr.loc || "—"} (${tr.ms ?? "—"} ms)` : "探测失败", `期望 ${v.expected_country || "US"}`],
      [ts.exit_active ? "套娃开启" : "无环路", "Tailscale Exit-Node"],
      [bh.webrtc_locked && bh.doh_off ? "已锁" : "待锁策略", "WebRTC / DoH"],
    ])}
  `, act);
}

function renderFleetSummary(tsRes, d, activeHost) {
  const note = {
    note: "中枢看全网，非本机去各自端操作。",
    more: html`<p>不跨机盲关代理或 Tailscale。</p><p>非中枢机器请在该机 :8791 或桌面端切。</p>`,
  };
  const nodes = tsRes?.nodes || {};
  const nv = d?.net_verify || {};
  const nowSec = Date.now() / 1000;
  const rows = HOSTS.map((h) => {
    const n = nodes[h] || {};
    const t = n.ts || {};
    const x = nv[h];
    const stale = !x || !x.collected_at || nowSec - x.collected_at > STALE_NET_S;
    const px = x?.proxy || {};
    const tr = x?.egress_trace || {};
    const exitActive = Boolean(t.exit_node?.active || t.self?.exit_node || x?.tailscale?.exit_active);
    const relays = (t.peers || []).filter((p) => p.relay && !(p.cur_addr || p.cur)).length;
    const pxCell = !x ? html`<span class="muted">—</span>` : px.listening
      ? html`${pill("ok", `:${px.port || 7897}`)} ${px.pinned_ok ? html`<span class="mono small">${px.pinned_now}</span>` : pill("warn", "未锁")}`
      : pill("crit", "未监听");
    const egressCell = !x ? html`<span class="muted">—</span>` : tr.ok
      ? html`${pill(tr.loc === x.expected_country ? "ok" : "crit", tr.loc || "—")} <span class="muted small">${tr.ms} ms</span>`
      : html`<span class="muted small">${tr.error || "离线"}</span>`;
    const tsCell = t.installed === false ? pill("idle", "未装")
      : t.state === "Running" ? html`${pill("ok", "运行中")} <span class="mono small">${t.self?.ip || n.ts_ip || ""}</span>${exitActive ? html` ${pill("crit", "Exit 环路")}` : ""}${relays ? html` ${pill("warn", `${relays} 中转`)}` : ""}`
      : html`${tsStatePill(t)}${exitActive ? html` ${pill("crit", "Exit 环路")}` : ""}`;
    const gateCell = !x ? pill("warn", "缺测") : stale ? pill("warn", "过期") : x.gate_ok ? pill("ok", "合规") : pill("crit", "未过闸门");
    const opCell = h === activeHost ? pill("ok", "当前页可操作") : html`<span class="muted small">请在该机 :8791 或桌面端操作</span>`;
    return [hostChip(h), pxCell, egressCell, tsCell, gateCell, opCell];
  });
  return part("四台机器网络摘要", note, table({
    cards: false,
    cols: [{ th: "机器" }, { th: "本机代理" }, { th: "出口归属" }, { th: "Tailscale" }, { th: "自检" }, { th: "操作入口", wide: true }],
    rows,
    rowAttr: (i) => (HOSTS[i] === activeHost ? `data-node="run"` : ""),
  }));
}

function head(d) {
  if (S.mode === "local" && S.local) {
    const px = S.local.proxy || {};
    const ts = S.local.tailscale || {};
    const exitActive = Boolean(ts.exit_node?.active || ts.self?.exit_node || S.local.verify?.tailscale?.exit_active);
    return [
      html`本机 ${headNum(S.local.host || "local")}`,
      html`代理 ${headNum(px.listening ? "在听" : "未监听", px.listening === false)}`,
      html`Tailscale ${headNum(exitActive ? "Exit告警" : ts.state || "—", exitActive)}`,
    ];
  }
  const hub = S.ts?.machine || S.proxy?.hub || "ubuntu";
  const ts = S.ts?.nodes?.[hub]?.ts || {};
  const exitActive = Boolean(ts.exit_node?.active || ts.self?.exit_node || d?.net_verify?.[hub]?.tailscale?.exit_active);
  return [
    html`控制对象 ${headNum(hub)}`,
    html`代理 ${headNum(S.proxy?.listening ? "在听" : "—", S.proxy && !S.proxy.listening)}`,
    html`Tailscale ${headNum(exitActive ? "Exit告警" : ts.state || "—", exitActive)}`,
  ];
}

function render(c, d = {}) {
  const isLocal = S.mode === "local" && S.local;
  const hostLabel = isLocal ? (S.local.host || "本机") : (S.ts?.machine || S.proxy?.hub || "ubuntu");
  const banner = isLocal
    ? html`<div class="filters">
        ${pill("ok", "本机直控 :8791")} ${hostChip(hostLabel)}
        ${S.local.collected_at ? html`<span class="muted small">${ago(S.local.collected_at)}采集</span>` : ""}
        ${action({ label: S.busy ? "刷新中…" : T.refresh, data: { "net-reload": "1" }, disabled: S.busy || Boolean(S.doing) })}
        ${action({ label: S.doing?.kind === "verify" ? "自检中…" : "净网自检", kind: "quiet", data: { "net-verify": "1" }, disabled: Boolean(S.doing) })}
      </div>`
    : html`<div class="filters">
        ${pill("run", "中枢模式 :8790")} <span>当前控制对象：中枢 ${hostChip(hostLabel)}</span>
        <span class="muted small">切非 ubuntu 本机请在本机 :8791 或桌面端操作</span>
        ${action({ label: S.busy ? "刷新中…" : T.refresh, data: { "net-reload": "1" }, disabled: S.busy || Boolean(S.doing) })}
        ${S.proxy?.at ? html`<span class="muted small">${ago(S.proxy.at)}读取</span>` : ""}
      </div>`;

  const px = isLocal ? S.local.proxy : S.proxy;
  const ts = isLocal ? S.local.tailscale : (S.ts?.nodes?.[hostLabel]?.ts || null);
  const nv = isLocal ? S.local.verify : d?.net_verify?.[hostLabel];

  return html`${banner}
    ${renderProxy(px, hostLabel)}
    ${renderTailscale(ts, nv, hostLabel, isLocal)}
    ${isLocal ? renderLocalVerify(S.local.verify) : ""}
    ${!isLocal || d?.net_verify ? renderFleetSummary(S.ts, d, hostLabel) : ""}`;
}

function mount(root, c) {
  ctx = c;
  root.addEventListener("click", (e) => {
    if (!c.active()) return;
    const b = e.target.closest("[data-net-reload],[data-net-verify],[data-net-px-delay],[data-net-px-auto],[data-net-px-sel],[data-net-ts-netcheck],[data-net-ts-refresh],[data-net-ts-ping],[data-net-ts-clear-exit],[data-net-ts-up]");
    if (!b || b.disabled) return;
    const d = b.dataset;
    if ("netReload" in d) return load(c, true);
    if ("netVerify" in d) return runTsAct(c, "verify");
    if ("netPxDelay" in d) return runProxyAct(c, "delay", { group: d.netPxDelay });
    if ("netPxAuto" in d) {
      const autoKey = `auto:${d.netPxAuto}`;
      if (d.egress && !two.armed(autoKey)) return two.arm(autoKey);
      return runProxyAct(c, "select", { group: d.netPxAuto, name: "", ...(d.egress ? { confirm_egress: true } : {}) });
    }
    if ("netPxSel" in d) {
      const [group, name] = JSON.parse(d.netPxSel);
      if (!two.armed(d.netPxSel)) return two.arm(d.netPxSel);
      return runProxyAct(c, "select", { group, name, ...(d.egress ? { confirm_egress: true } : {}) });
    }
    if ("netTsNetcheck" in d) return runTsAct(c, "netcheck");
    if ("netTsRefresh" in d) return runTsAct(c, "refresh");
    if ("netTsPing" in d) return runTsAct(c, "ping", { target: d.netTsPing });
    if ("netTsClearExit" in d) {
      if (!two.armed("ts:clear-exit")) return two.arm("ts:clear-exit");
      return runTsAct(c, "clearExit");
    }
    if ("netTsUp" in d) {
      if (!two.armed("ts:up")) return two.arm("ts:up");
      return runTsAct(c, "up");
    }
  });
}

export default { id: "net", load, render, mount, head };

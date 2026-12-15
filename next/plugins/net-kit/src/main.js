// Crush Net Kit — non-intrusive Crush sandbox bridge for workstation-net-kit v0.7.0.
// Docks cleanly in Crush statusbar popover + optional right panel; NEVER launches floating Dynamic Island windows.
const HOST = globalThis.crush ?? globalThis.cindy;
const CHANNEL_NAME = 'crush-net-kit';

let cachedBundle = null;

function broadcast(payload) {
  try {
    new BroadcastChannel(CHANNEL_NAME).postMessage(payload);
  } catch {
    // ignore
  }
}

async function readSettings() {
  try {
    const res = await fetch('/kv');
    if (!res.ok) return {};
    const d = await res.json();
    return d && typeof d === 'object' ? d : {};
  } catch {
    return {};
  }
}

async function loadBundle() {
  if (cachedBundle) return cachedBundle;
  const res = await fetch('/bundle.json');
  if (!res.ok) throw new Error(`Failed to load /bundle.json (HTTP ${res.status})`);
  cachedBundle = await res.json();
  return cachedBundle;
}

async function callWorker(method, params = {}) {
  const settings = await readSettings();
  const response = await HOST.node.request({
    method,
    params: { ...params, wnkRoot: settings.wnkRoot || '' },
    timeoutMs: 30000,
  });
  if (!response || !response.ok) {
    const err = new Error(response?.message || response?.errorCode || 'WORKER_UNAVAILABLE');
    err.code = response?.errorCode || 'WORKER_UNAVAILABLE';
    throw err;
  }
  const result = response.result;
  if (!result || typeof result !== 'object' || result.installed === false || result.ok === false) {
    const missing = result?.installed === false || result?.errorCode === 'WNK_NOT_FOUND';
    const error = new Error(missing ? '没有找到 wnk。请检查内置核心或自选目录。'
      : result?.errorCode==='PYTHON_UNAVAILABLE' ? '未找到 Python 3，请检查本机运行环境。'
      : '未取得有效的检查结果。请确认本机工具可用后重试。');
    error.code = missing ? 'WNK_NOT_FOUND' : 'WNK_RESULT_UNAVAILABLE';
    setBadge(missing?'未找到 wnk，请检查内置核心。':'检查未完成，请在面板中重试。');
    throw error;
  }
  return result;
}

function emitRoutineEvent(type, payload) {
  try {
    HOST.send({ type: 'routine-event', eventType: type, payload });
  } catch {
    // non-fatal
  }
}

function setBadge(text) {
  try {
    HOST.send({ type:'badge', unread:!!text, ...(text?{summary:String(text).slice(0,80)}:{}) });
  } catch {
    // non-fatal
  }
}

// Local zero-secret URI metadata inspector (never echoes credentials, passwords, or UUIDs)
function inspectSetupInput(rawInput) {
  const text = String(rawInput || '').trim();
  const uriRegex = /\b(hysteria2|hy2|vless|ss|trojan):\/\/([^\s<>'"`]+)/gi;
  const detected = [];
  let match;
  while ((match = uriRegex.exec(text)) !== null) {
    const scheme = match[1].toLowerCase();
    const rest = match[2];
    const atIdx = rest.indexOf('@');
    const hostPortRaw = (atIdx >= 0 ? rest.slice(atIdx + 1) : rest).split(/[/?#]/)[0];
    const host = hostPortRaw.replace(/:\d+$/, '');
    const maskedHost =
      host.length <= 4 ? '***' : `${host.slice(0, 2)}***${host.slice(-2)}`;
    detected.push({
      protocol: scheme === 'hy2' ? 'hysteria2' : scheme,
      maskedHost,
      secretRedacted: true,
    });
  }

  return {
    dynamicIslandPolicy: 'host-managed',
    detectedNodesCount: detected.length,
    detectedNodes: detected,
    secretsRetainedInMemory: false,
  };
}

// Match the request locally. Never forward user input or the raw doctor report to a provider.
async function setupAdvice(input) {
  const metadata = inspectSetupInput(input);
  const purpose = /tailscale|局域网|共享|舰艇|异地/i.test(input) ? '局域网协作'
    : /离线|断开|故障|失败|不通|诊断/.test(input) ? '排查连接'
    : /隐私|泄漏|安全/.test(input) ? '隐私检查' : '本机准备';
  const nextSteps = [];
  let doctor;
  try { doctor = await callWorker('doctor'); } catch (err) {
    nextSteps.push(err.code === 'WNK_NOT_FOUND' ? '请清空自选目录以恢复内置 wnk，或重新安装网络巡线插件。' : '本机检查没有返回有效结果，请先重试。');
  }
  const summary = doctor?.data?.summary;
  const components = {tailscale:'Tailscale',mihomo:'mihomo',proxybridge:'ProxyBridge',antify:'Antify'};
  if (doctor) {
    if (Array.isArray(summary?.missing_installs)) {
      for (const key of new Set(summary.missing_installs)) {
        if (Object.hasOwn(components,key)) nextSteps.push('请检查本机 ' + components[key] + ' 是否已安装并启动。');
      }
    }
    if (summary?.needs_vps) nextSteps.push('本机站点设置尚未完成，请只在工作站工具箱里录入私密信息。');
    if (!doctor.healthy && !nextSteps.length) nextSteps.push('本机有检查项未通过，请先处理上方标出的异常。');
  }
  if (purpose === '局域网协作') nextSteps.push('确认两台设备在同一局域网或 Tailscale 内，再到舰艇核对设备是否在线。');
  if (purpose === '排查连接') nextSteps.push('先做离线验证，再对照舰艇的在线设备清单定位断开的环节。');
  if (purpose === '隐私检查') nextSteps.push('点击隐私自检，只查看本地检查结果。');
  if (metadata.detectedNodesCount) nextSteps.push('已识别连接信息，未将其写入配置或发送给模型。');
  if (!nextSteps.length) nextSteps.push('本机检查已就绪，可以查看配置预览并执行离线验证。');
  return {...metadata,purpose,ready:doctor?.healthy===true,available:!!doctor,nextSteps,effectState:'not_executed'};
}

try {
  const bc = new BroadcastChannel(CHANNEL_NAME);
  const active = new Set();
  bc.addEventListener('message', async (ev) => {
    const d = ev?.data;
    if (!d || typeof d !== 'object') return;
    if (d.type === 'run-action') {
      if (typeof d.requestId !== 'string' || !d.requestId || d.requestId.length > 96) return;
      bc.postMessage({ type: 'action-ack', requestId: d.requestId, action: d.action });
      if (active.has(d.requestId)) return;
      active.add(d.requestId);
      try {
        const result =
          d.action === 'runtime' ? await callWorker('runtime') : d.action === 'doctor'
            ? await callWorker('doctor')
            : d.action === 'verify'
              ? await callWorker('verify', { live: d.live === true })
              : d.action === 'fleet'
                ? await callWorker('fleet')
                : d.action === 'plan'
                  ? await callWorker('plan')
                  : d.action === 'lint'
                    ? await callWorker('lint')
                    : d.action === 'setup-preview'
                      ? await setupAdvice(d.input || '')
                      : { ok: false, error: 'Unsupported action' };
        bc.postMessage({ type: 'action-result', requestId: d.requestId, action: d.action, ok: true, result });
      } catch (err) {
        bc.postMessage({
          type: 'action-result',
          requestId: d.requestId || null,
          action: d.action,
          ok: false,
          error: err instanceof Error ? err.message : String(err),
        });
      } finally {
        active.delete(d.requestId);
      }
    }
  });
} catch {
  // ignore
}

HOST.onHostMessage(async function (msg) {
  if (!msg || typeof msg !== 'object' || msg.type !== 'tool-call') return;

  try {
    if (msg.tool === 'read_guide') {
      const bundle = await loadBundle();
      const key = String(msg.args?.path || 'index').trim().replace(/^\/+/, '').replace(/\.md$/i, '');
      if (key === 'index' || !key) {
        HOST.send({
          type: 'tool-result',
          callId: msg.callId,
          ok: true,
          result: { upstream: bundle.upstream, catalog: bundle.catalog },
        });
        return;
      }
      const candidates = [key, `skills/${key}`, `docs/${key}`];
      const hit = candidates.find((c) => Object.prototype.hasOwnProperty.call(bundle.docs, c));
      if (!hit) {
        HOST.send({ type: 'tool-result', callId: msg.callId, ok: false, errorCode: 'DOC_NOT_FOUND', message: `Guide "${key}" not found.` });
        return;
      }
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result: { path: hit, content: bundle.docs[hit].content } });
      return;
    }

    if (msg.tool === 'net_setup_preview') {
      HOST.send({
        type: 'tool-result',
        callId: msg.callId,
        ok: true,
        result: await setupAdvice(msg.args?.input || ''),
      });
      return;
    }

    if (msg.tool === 'net_doctor') {
      const result = await callWorker('doctor');
      if (result.healthy === false) {
        setBadge('本机体检有待处理项，请查看组件状态。');
        emitRoutineEvent('net.degraded', { machine: result.hostname || 'local', summary: result.summary || 'Doctor reported issues', failedChecks: result.failedCount || 1 });
      } else if (result.healthy === true) {
        setBadge('');
      }
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    if (msg.tool === 'net_verify') {
      const result = await callWorker('verify', { live: msg.args?.live === true });
      if (result.passed === false) {
        setBadge('离线验证未通过，请先检查待处理项。');
        emitRoutineEvent('net.degraded', { machine: 'local', summary: result.summary || 'Verify gate failed', failedChecks: 1 });
      } else if (result.passed === true) {
        setBadge('');
        emitRoutineEvent('net.recovered', { machine: 'local', summary: result.summary || 'Verify gate passed' });
      }
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    if (msg.tool === 'net_plan') {
      const result = await callWorker('plan');
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    if (msg.tool === 'net_fleet_probe') {
      const result = await callWorker('fleet');
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    if (msg.tool === 'net_privacy_lint') {
      const result = await callWorker('lint');
      if (result.clean === false) {
        setBadge('!');
        emitRoutineEvent('privacy.alert', { findingsCount: result.findingsCount || 1, summary: result.summary || 'Privacy lint findings detected' });
      }
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    if (msg.tool === 'net_apply_safe') {
      const action = msg.args?.action;
      if (!['apply', 'confirm', 'rollback'].includes(action)) {
        HOST.send({ type: 'tool-result', callId: msg.callId, ok: false, errorCode: 'INVALID_ARGS', message: 'action must be apply, confirm, or rollback.' });
        return;
      }
      if (msg.args?.confirm !== true) {
        HOST.send({
          type: 'tool-result',
          callId: msg.callId,
          ok: true,
          result: {
            effectState: 'not_executed',
            reason: 'Explicit confirm=true is required before running any network mutation.',
          },
        });
        return;
      }
      const fuseSeconds = Number.isInteger(msg.args?.fuseSeconds) ? msg.args.fuseSeconds : 60;
      const result = await callWorker('safe_apply', { action, fuseSeconds });
      if (action === 'apply' && result.effectState === 'executed') {
        setBadge('60s');
        emitRoutineEvent('fuse.pending', { fuseSeconds, summary: `Proxy applied with ${fuseSeconds}s auto-rollback fuse; confirm to keep.` });
      } else if (action === 'confirm' || action === 'rollback') {
        setBadge('');
      }
      HOST.send({ type: 'tool-result', callId: msg.callId, ok: true, result });
      return;
    }

    HOST.send({
      type: 'tool-result',
      callId: msg.callId,
      ok: false,
      errorCode: 'UNKNOWN_TOOL',
      message: `Unknown tool "${msg.tool}".`,
    });
  } catch (err) {
    const isMutation = msg.tool === 'net_apply_safe';
    HOST.send({
      type: 'tool-result',
      callId: msg.callId,
      ok: false,
      errorCode: err?.code || 'EXECUTION_FAILED',
      message: isMutation
        ? `Mutation outcome is unknown (${err instanceof Error ? err.message : String(err)}). Do NOT blindly retry — run net_doctor and net_verify first.`
        : err instanceof Error
          ? err.message
          : String(err),
      ...(isMutation ? { effectState: 'unknown' } : {}),
    });
  }
});

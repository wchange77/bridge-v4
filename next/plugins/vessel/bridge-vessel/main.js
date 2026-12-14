const channel = new BroadcastChannel("bridge-vessel-v2");
const recent = new Set();
channel.onmessage = async ({ data }) => {
  if (
    !["projects", "check"].includes(data?.kind) ||
    typeof data.request !== "string" ||
    !/^[a-f0-9-]{36}$/.test(data.request)
  )
    return;
  const request = data.request;
  if (recent.has(request)) return;
  recent.add(request);
  if (recent.size > 64) recent.delete(recent.values().next().value);
  channel.postMessage({ kind: "ack", request });
  let result = { status: "unavailable", projects: [] };
  try {
    const method = data.kind === "projects" ? "vessel/list" : "vessel/check";
    const res = await cindy.node.request({ method, params: {}, timeoutMs: 26000 });
    if (res.ok && res.result) result = res.result;
  } catch {}
  channel.postMessage({ kind: "list", request, result });
};

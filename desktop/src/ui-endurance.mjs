// Use real renderer targets without Playwright's Network.enable. Inspector response
// history retains a ResourceData for each fetch until navigation and skews endurance heap.
export async function enduranceTargets(browser, errors, fixtures) {
  const cdp = await browser.newBrowserCDPSession();
  const { browserContextId } = await cdp.send('Target.createBrowserContext',{ disposeOnDetach:true });
  let next = 0;
  const replies = new Map();
  const ready = new Map();
  cdp.on('Target.receivedMessageFromTarget',({ sessionId,message }) => {
    const packet = JSON.parse(message);
    if (packet.id) {
      replies.get(packet.id)?.(packet);
      replies.delete(packet.id);
    } else if (packet.method === 'Page.loadEventFired') ready.get(sessionId)?.();
    else if (packet.method === 'Runtime.exceptionThrown' ||
             (packet.method === 'Runtime.consoleAPICalled' && packet.params.type === 'error')) errors.push(packet.method);
  });
  async function attach({ url,source }) {
    const { targetId } = await cdp.send('Target.createTarget',{ url:'about:blank',browserContextId });
    const { sessionId } = await cdp.send('Target.attachToTarget',{ targetId,flatten:false });
    const send = async (method,params) => {
      const id = ++next;
      const response = new Promise((done) => replies.set(id,done));
      try {
        await cdp.send('Target.sendMessageToTarget',{ sessionId,message:JSON.stringify({ id,method,params }) });
        const packet = await response;
        if (packet.error) throw Error(packet.error.message);
        return packet.result;
      } finally { replies.delete(id); }
    };
    await send('Runtime.enable');
    await send('Page.enable');
    await send('Page.addScriptToEvaluateOnNewDocument',{ source });
    const loaded = new Promise((done) => ready.set(sessionId,done));
    const { errorText } = await send('Page.navigate',{ url });
    if (errorText) throw Error(errorText);
    let timer;
    try {
      await Promise.race([loaded,new Promise((_,fail) => { timer = setTimeout(() => fail(Error('Local endurance fixture failed to load')),15000); })]);
    } finally { clearTimeout(timer); ready.delete(sessionId); }
    async function evaluate(fn,value) {
      const expression = '(' + fn.toString() + ')(' + (JSON.stringify(value) ?? '') + ')';
      const result = await send('Runtime.evaluate',{ expression,awaitPromise:true,returnByValue:true,userGesture:true });
      if (result.exceptionDetails) throw Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
      return result.result.value;
    }
    return { send,evaluate };
  }
  try {
    const targets = [];
    for (const fixture of fixtures) targets.push(await attach(fixture));
    return { targets, close:() => cdp.detach() };
  } catch (error) {
    await cdp.detach();
    throw error;
  }
}

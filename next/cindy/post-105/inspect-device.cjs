// Trusted desktop only. An address entered in the UI is an assertion about
// the administrator's local binding. Never use it as a network destination.
async function inspectDevice(address, active) {
  if (typeof active!=='function'||!active())return {status:'inactive'};
  let current=active;
  try {
    const initial=binding();
    const target=initial.base.origin;
    if (address!=='' && address!==target && address!==target+'/') return {status:'mismatch'};
    const pin=bindingKey(initial);
    current=()=>{
      try {return active() && bindingKey(binding())===pin;} catch {return false;}
    };
    if (!current())return {status:'inactive'};
    const request=connect(initial);
    const who=await request('/api/vessel/link/whoami');
    if (!current())return {status:'inactive'};
    if (who?.ok!==true || who.who!=='node' || !valid(who.member) || !valid(who.device))return {status:'denied'};
    const result=await request('/api/vessel/workspace');
    if (!current())return {status:'inactive'};
    workspaceDevices(result);
    if (result.current!==who.device)return {status:'denied'};
    const projects=normalize(result.projects);
    const summary=process.platform==='darwin';
    return {status:'verified',target,summary,count:projects.length,projects:summary?[]:projects,current};
  } catch (err) {
    return {status:current()?failure(err):'inactive'};
  }
}

module.exports.inspectDevice = inspectDevice;

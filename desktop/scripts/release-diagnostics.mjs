function messageOf(error, limit = 360) {
  const lines = String(error?.message ?? error)
    .replace(/\x1b\[[0-9;]*[A-Za-z]/g, '')
    .split(/[\r\n]+/)
    .map(line => line.trim())
    .filter(Boolean);
  const headline = lines[0] ?? 'Unknown failure';
  const detail = lines.slice(1).find(line => /^(?:error(?:\[[\w-]+\])?:|fatal:|error )/i.test(line));
  return [headline, detail].filter(Boolean).join(' ').replace(/\s+/g, ' ').slice(0, limit);
}

export function releaseError(stage, error, hint) {
  return new Error(stage + ' — ' + messageOf(error) + ' | Fix: ' + hint);
}

export function releaseStep(stage, hint, action) {
  try {
    return action();
  } catch (error) {
    throw releaseError(stage, error, hint);
  }
}

export function reportFailure(operation, error) {
  const message = messageOf(error, 700);
  console.error(message);
  console.log(JSON.stringify({ schema: 1, operation, passed: false, errors: [message] }));
  process.exitCode = 1;
}

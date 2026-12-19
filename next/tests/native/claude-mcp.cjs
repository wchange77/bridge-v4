'use strict';
// Run only inside the fresh namespace created by desktop-probe.sh.
const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {readFileSync} = require('node:fs');
const http = require('node:http');
const os = require('node:os');

async function run() {
  assert.equal(process.env.HOME, '/home/test');
  assert.equal(process.env.CINDY_MCP_LIFECYCLE_REPORT_PATH, '/results/mcp.json');
  assert.deepEqual(Object.keys(os.networkInterfaces()), ['lo']);
  let responses = 0;
  const server = http.createServer((request, response) => {
    request.resume();
    request.once('end', () => {
      if (!request.url.split('?')[0].endsWith('/v1/messages')) {
        response.writeHead(200, {'Content-Type': 'application/json'});
        response.end('{"input_tokens":1,"data":[]}');
        return;
      }
      const message = {
        id: 'local-' + (++responses), model: 'claude-sonnet-4-5', type: 'message', role: 'assistant',
        content: [], usage: {input_tokens: 1, output_tokens: 0}, stop_reason: null,
      };
      response.writeHead(200, {'Content-Type': 'text/event-stream'});
      const send = (type, data = {}) =>
        response.write('event: ' + type + '\ndata: ' + JSON.stringify({type, ...data}) + '\n\n');
      send('message_start', {message});
      // Keep the response open long enough to observe the MCP connection.
      setTimeout(() => {
        if (response.destroyed) return;
        send('content_block_start', {index: 0, content_block: {type: 'text', text: ''}});
        send('content_block_delta', {index: 0, delta: {type: 'text_delta', text: 'ok'}});
        send('content_block_stop', {index: 0});
        send('message_delta', {delta: {stop_reason: 'end_turn', stop_sequence: null}, usage: {output_tokens: 1}});
        send('message_stop');
        response.end();
      }, 300);
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const cli = spawn(process.execPath, process.argv.slice(2), {
      stdio: 'inherit',
      env: {...process.env, ANTHROPIC_BASE_URL: 'http://127.0.0.1:' + server.address().port,
        CLAUDE_CODE_MAX_RETRIES: '0', NO_PROXY: '127.0.0.1,localhost'},
    });
    const [code] = await once(cli, 'exit');
    assert.equal(code, 0);
    const reports = JSON.parse(readFileSync('/results/mcp.json', 'utf8'));
    assert.equal(reports.length, 1);
    const [{rounds, finalAfterOwnerClose}] = reports;
    assert.deepEqual(rounds.map(r => r.instance), ['normal', 'sigterm', 'normal', 'sigterm', 'normal']);
    assert.ok(responses >= 3);
    assert.equal(finalAfterOwnerClose, 0);
    for (const r of rounds) {
      assert.ok(r.created > 0);
      assert.equal(r.created, r.closed);
      assert.equal(r.remaining, 0);
    }
    console.log('MCP lifecycle verified in five rounds with local responses');
  } finally {
    server.close();
    server.closeAllConnections();
  }
}
run().catch(error => { console.error(error); process.exitCode = 1; });

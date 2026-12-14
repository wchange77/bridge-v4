"use strict";

const { createInterface } = require("node:readline");
const { handle } = require("./vessel.cjs");

async function serve() {
  const input = createInterface({ input: process.stdin, terminal: false });
  for await (const line of input) {
    let reply;
    try {
      reply = await handle(JSON.parse(line));
    } catch {
      reply = { jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } };
    }
    process.stdout.write(JSON.stringify(reply) + "\n");
  }
}

serve().catch(() => {
  process.exitCode = 1;
});

'use strict';
// Build one hash-pinned desktop module. The optional services and the approved
// plugin keep their original API and bytes. The extension shares the desktop
// binding checks and is never exposed through the plugin's JSON-RPC methods.
const {readFileSync} = require('node:fs');
const path = require('node:path');
module.exports = function desktopConnector() {
  return Buffer.concat([
    readFileSync(path.join(__dirname, '../plugins/vessel/bridge-vessel/node/vessel.cjs')),
    Buffer.from('\n'),
    readFileSync(path.join(__dirname, 'post-105/inspect-device.cjs')),
  ]);
};

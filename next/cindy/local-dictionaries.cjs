// Run before the first Electron session, including separate browser partitions.
// Keep OS and cached dictionaries available without fetching missing dictionaries.
"use strict";
const { app } = require("electron");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

app.on("session-created", (session) => {
  const folder = path.join(app.getPath("userData"), "Dictionaries") + path.sep;
  session.setSpellCheckerDictionaryDownloadURL(pathToFileURL(folder).href);
});

require("./.vite/build/index.js");

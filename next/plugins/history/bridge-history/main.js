"use strict";

const sources = ["舰桥","Gemini 网页","ChatGPT 网页","Claude 网页","DeepSeek 网页","Codex","Claude Code","Gemini CLI","Antigravity","DeepSeek Harness","其他"];
const dbPath = "bridge-history.sqlite";
const pageSize = 20;

function text(value, max) {
  if (typeof value !== "string" || value.length > max || value.includes("\0")) throw Error("invalid");
  return value.replace(/\r\n?/g, "\n").trim();
}

async function library(options) {
  const result = await cindy.library(options);
  if (!result?.ok || result.state === "unavailable") throw Error("unavailable");
  return result;
}

function exec(sql, params = []) {
  return library({op: "db.exec", dbPath, sql, params});
}

async function openArchive() {
  await library({op:"open"});
  await library({op:"db.open", dbPath});
  await exec("CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, source TEXT NOT NULL, project TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, created INTEGER NOT NULL)");
}

async function search(args) {
  const q = text(args.query, 140);
  const {offset, source} = args;
  if (!(source === "" || sources.includes(source)) || !Number.isInteger(offset) || offset < 0 || offset > 1000000)
    throw Error("invalid");
  const words = q.split(/\s+/).filter(Boolean);
  const where = ["(? = '' OR source = ?)"];
  for (const _word of words) where.push("instr(lower(source || ' ' || project || ' ' || title || ' ' || body),lower(?)) > 0");
  await openArchive();
  const {rows} = await exec(
    "SELECT id, source, project, title, created, substr(body,1,96) AS excerpt FROM notes WHERE " +
    where.join(" AND ") + " ORDER BY id DESC LIMIT ? OFFSET ?",
    [source,source,...words,pageSize+1,offset]);
  return {items:rows.slice(0,pageSize),more:rows.length>pageSize};
}

async function read(args) {
  if (!Number.isSafeInteger(args.id) || args.id < 1) throw Error("invalid");
  await openArchive();
  const {rows} = await exec("SELECT id,source,project,title,created,body FROM notes WHERE id=?", [args.id]);
  if (!rows.length) throw Error("missing");
  return {item:rows[0]};
}

async function save(args) {
  const {source} = args;
  const project = text(args.project,80);
  const body = text(args.body,60000);
  const title = text(args.title,160) || Array.from(body.split("\n")[0]).slice(0,64).join("");
  if (!sources.includes(source) || !body || !title) throw Error("invalid");
  await openArchive();
  const key = [source,project,body];
  const result = await exec(
    "INSERT INTO notes(source,project,title,body,created) SELECT ?,?,?,?,? WHERE NOT EXISTS (SELECT 1 FROM notes WHERE source=? AND project=? AND body=?)",
    [source,project,title,body,Date.now(),...key]);
  const {rows} = await exec("SELECT id,source,project,title,created FROM notes WHERE source=? AND project=? AND body=?",key);
  if (!rows?.length) throw Error("unavailable");
  return {duplicate:result.changes===0,item:rows[0]};
}

const actions = new Map([["archive_read",read],["archive_search",search],["archive_save",save]]);

cindy.onHostMessage(async message => {
  if (message?.type !== "tool-call" || !actions.has(message.tool)) return false;
  let result;
  try {
    const archive = await actions.get(message.tool)(message.args || {});
    result = {content:[],_meta:{archive}};
  } catch (error) {
    const reason = error?.message === "invalid" ? "请检查输入内容与长度。" :
      error?.message === "missing" ? "记录已不可用，请刷新列表。" :
      "本机作品库暂时不可用。请检查权限、存储位置和可用空间后重试。";
    result = {isError:true,content:[{type:"text",text:reason}]};
  }
  cindy.send({type:"tool-result",callId:message.callId,ok:true,result});
  return true;
});

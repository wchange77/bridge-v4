const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { DatabaseSync } = require("node:sqlite");
const dir = path.join(__dirname,"bridge-history");
const manifest = JSON.parse(fs.readFileSync(path.join(dir,"ghost.json"),"utf8"));

function createHost(file=":memory:"){
  const db=new DatabaseSync(file);
  let listener, offline=false, counter=0;
  const calls=new Map();
  const cindy={
    onHostMessage(f){listener=f;},
    send(m){calls.get(m.callId).resolve(m.result);calls.delete(m.callId);},
    async library(q){
      if(offline)return {ok:false,errorCode:"LIBRARY_UNAVAILABLE",message:"fixture"};
      if(q.op==="open")return {ok:true,state:"ready"};
      if(q.dbPath!=="bridge-history.sqlite")throw Error("Invalid path");
      if(q.op==="db.open")return {ok:true,opened:true};
      if(q.op!=="db.exec"||!/^(SELECT|CREATE|INSERT) /.test(q.sql))
        throw Error("Unsupported operation");
      const statement=db.prepare(q.sql);
      if(q.sql.startsWith("SELECT"))return {ok:true,rows:statement.all(...q.params)};
      return {ok:true,...statement.run(...q.params)};
    }
  };
  vm.runInNewContext(fs.readFileSync(path.join(dir,"main.js"),"utf8"),{cindy});
  function invoke(name,args){
    return new Promise((resolve,reject)=>{
      const callId="test-"+(++counter);
      calls.set(callId,{resolve,reject});
      listener({type:"tool-call",tool:name,callId,args}).then(recognized=>{
        if(!recognized){calls.delete(callId);reject(Error("Unknown operation"))}
      },reject);
    });
  }
  return {invoke,setOffline(on){offline=on},close(){db.close()}};
}
module.exports={createHost,manifest,dir};

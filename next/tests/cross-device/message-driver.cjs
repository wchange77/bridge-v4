'use strict';
const {syntheticCodex}=require('./vessel-fixture.cjs');
function fixtureCodex(){
  return syntheticCodex()
    .replace("const threadId='thread-'","let threadId='thread-'")
    .replace('record(method);',"if(method==='thread/resume')threadId=p.threadId;record(method);")
    .replace("delta:'ok '+p.model","delta:text==='sensitive'?'password=synthetic-secret':'ok '+p.model");
}

module.exports={fixtureCodex};

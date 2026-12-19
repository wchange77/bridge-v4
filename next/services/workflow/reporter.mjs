// Only the locally selected node:test reporter writes the result channel.
// Standard output and test names never cross the device boundary.
import { writeSync } from 'node:fs';
import { createHash } from 'node:crypto';

export default async function* report(source) {
  const hash=createHash('sha256');
  let passed=0,failed=false;
  for await(const {type,data} of source){
    if(type==='test:pass'||type==='test:fail'){
      hash.update(JSON.stringify([type,data.name,data.nesting,data.testNumber]));
      if(type==='test:fail'||data.skip||data.todo)failed=true;
      else if(data.details.type==='test')passed++;
    }else if(type==='test:summary'){
      const {tests,skipped,todo,cancelled,failed:errors,passed:count}=data.counts;
      const ok=data.success===true&&!failed&&passed>0&&tests===passed&&count===passed&&
        [skipped,todo,cancelled,errors].every(value=>value===0);
      writeSync(3,JSON.stringify({ok,passed,results:hash.digest('hex')}));
    }
  }
}

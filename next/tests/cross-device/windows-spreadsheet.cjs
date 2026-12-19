// Public QA fixture only. Exercise Windows dependencies exactly as a Node
// worker would, without opening a user document or running the desktop.
'use strict';
const {Worker,isMainThread,parentPort,workerData} = require('node:worker_threads');
const {createRequire} = require('node:module');
const assert = require('node:assert/strict');
const path = require('node:path');

async function check(folder) {
  const directory = path.resolve(folder,'resources/app.asar.unpacked/node_modules');
  const from = rel=>createRequire(path.join(directory,rel,'package.json'));
  const excel = from('exceljs');
  assert.equal(excel('./package.json').version,'4.4.0');
  assert.equal(excel('jszip/package.json').version,'3.10.1');
  const archiver = 'exceljs/node_modules/archiver';
  const zip = archiver+'/node_modules/zip-stream';
  const library = parent=>from(parent+'/node_modules/archiver-utils');
  for (const [name,utils,stream] of [[archiver,'2.1.0','2.3.8'],[zip,'3.0.4','3.6.2']]) {
    const load = library(name);
    assert.equal(load('./package.json').version,utils);
    assert.equal(load('readable-stream/package.json').version,stream);
    for (const [dep,version] of [['glob','7.2.3'],['lazystream','1.0.1']]) {
      assert.equal(load(dep+'/package.json').version,version);
      assert.equal(load.resolve(dep),excel.resolve(dep));
    }
  }
  assert.equal(from(archiver)('readdir-glob/package.json').version,'1.1.3');
  assert.equal(from(zip+'/node_modules/compress-commons')('crc32-stream/package.json').version,'4.0.3');
  const {Workbook} = excel('./');
  const book = new Workbook();
  const sheet = book.addWorksheet('舰艇一');
  sheet.addRow(['任务','数量','耗时']);
  sheet.addRow(['甲板检查 🚢',2,3.5]);
  sheet.getCell('B3').value={formula:'SUM(B2:B2)',result:2};
  const saved = await book.xlsx.writeBuffer();
  assert(saved.length>1000);
  const reopened = new Workbook();
  await reopened.xlsx.load(saved);
  const actual = reopened.getWorksheet('舰艇一');
  assert.equal(actual.rowCount,3);
  assert.equal(actual.getCell('A2').value,'甲板检查 🚢');
  assert.equal(actual.getCell('B2').value,2);
  assert.equal(actual.getCell('C2').value,3.5);
  assert.deepEqual(actual.getCell('B3').value,{formula:'SUM(B2:B2)',result:2});
}
if (isMainThread) {
  assert.equal(process.argv.length,3,'Expected path of disposable QA shell');
  const worker = new Worker(__filename,{workerData:path.resolve(process.argv[2])});
  let ok = false;
  worker.once('message',result=>{ok=result===true;});
  worker.once('exit',code=>{
    assert.equal(code,0);
    assert(ok);
    console.log('SPREADSHEET_OK',process.platform,process.arch,process.version);
  });
} else {
  check(workerData).then(()=>parentPort.postMessage(true),error=>{throw error;});
}

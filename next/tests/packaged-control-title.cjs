'use strict';

const assert = require('node:assert/strict');

// Exercise the stored language on each disposable profile and leave it in
// Chinese for the remaining, localized control assertions.
module.exports = async function checkControlTitles(page) {
  for (const [lang, title] of [['en', 'Remote control'], ['zh-CN', '远程控制']]) {
    assert(await page.evaluate(l => window.electronAPI.saveDisplayLanguage(l), lang));
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(l => document.documentElement.lang === l &&
      localStorage.getItem('language') === l, lang);
    await page.evaluate(() => { location.hash = '#/settings?tab=shared-tasks'; });
    const button = page.getByTestId('bridge-shares').getByRole('button', { name: title, exact: true });
    await button.waitFor({ state: 'visible', timeout: 16000 });
    assert.equal(await button.count(), 1);
    console.log('qa-control-title', lang);
  }
};

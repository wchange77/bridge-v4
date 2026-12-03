import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const [base, playwright, project] = process.argv.slice(2);
assert.match(base, /^http:\/\/127\.0\.0\.1:\d+$/);
const { chromium } = await import(pathToFileURL(playwright).href);
const browser = await chromium.launch({ args: ['--no-proxy-server'] });
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 860 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
  await page.goto(`${base}/pod#pod?project=${encodeURIComponent(project)}`);
  await page.getByRole('tab', { name: '智力中枢' }).click();
  await page.getByRole('button', { name: '风向', exact: true }).click();
  await page.getByRole('link', { name: 'Public TrendRadar integration bulletin' }).waitFor({ timeout: 5000 });
  assert.equal(await page.getByText('Drop the private path row').count(), 0);
  assert.equal(await page.getByText('Drop the private fingerprint row').count(), 0);
  assert.deepEqual(errors, []);
  console.log('PASS Chromium pod_shell.js 风向: public brief rendered, dirty rows absent');
} finally {
  await browser.close();
}

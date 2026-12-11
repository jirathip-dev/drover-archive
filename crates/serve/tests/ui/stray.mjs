// #2570: a sent message's bubble stays in its own thread, in Playwright's WebKit at 390 px on a real serve: node stray.mjs <url> <cookie name=value>.
// Sends a long multi-paragraph message in t2 with its POST held, opens the threads list, t3 and another tab, releases it; then a send that fails, and the list again.
// Prints the "you" or pending bubbles visible at each stop, and how the sent message shows back in t2.
import { launch, phone, wait } from './webkit.mjs';

const [url, cookie] = process.argv.slice(2);
const out = { errors: [] };
const browser = await launch();
try {
  const { page, until } = await phone(browser, url, cookie, out);
  let release = null, fail = false;
  await page.route('**/action', async r => {
    if (fail) return r.fulfill({ status: 500, body: 'boom' });
    await new Promise(ok => { release = ok; });
    await r.continue();
  });
  const bubbles = () => page.evaluate(() => [...document.querySelectorAll('.card.k-you, .card[data-id^="pend-"]')]
    .filter(e => e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden')
    .map(e => ({ id: e.dataset.id, screen: e.closest('.scr')?.dataset.id ?? null, text: e.textContent.slice(0, 40) })));
  const open = async id => {
    await page.evaluate(i => { location.hash = i ? `#threads/${i}` : '#threads'; }, id);
    await until(i => i ? !!document.querySelector(`.scr[data-id="thread-${i}"] .cmp textarea`) : !!document.querySelector('.row[data-id="t3"]'), `thread ${id || 'list'}`, id);
    await wait(300);
  };
  await page.goto(url + '#threads/t2');
  await until(() => !!document.querySelector('.scr[data-id="thread-t2"] .cmp textarea'), 'the t2 composer');

  const text = `> needs-human: drover #12 STUCK: the same blocking finding in 3 FAILs in a row, the card says the fix round cannot move\n\nI read the card. The finding is wrong: the test it names was moved, not dropped, and the new file runs it.\n\nPlease extend it one more round, then tell me what the reviewer says.\n\nAnd keep the queue as it is for now.`;
  await page.fill('.cmp textarea', text);
  await page.click('.cmp .cr button.primary');
  await until(() => !!document.querySelector('.card[data-id^="pend-"]'), 'the pending bubble in t2');
  out.sending = (await bubbles()).filter(b => b.id.startsWith('pend-'));
  await open('');
  out.list = await bubbles();
  await open('t3');
  out.other = await bubbles();
  out.draft = await page.inputValue('.cmp textarea');
  const tab = await page.evaluate(() => [...document.querySelectorAll('nav a')].map(a => a.hash).find(h => h !== '#threads'));
  if (tab) {
    await page.evaluate(h => { location.hash = h; }, tab);
    await wait(500);
    out.tab = await bubbles();
  }
  for (const t = Date.now(); !release && Date.now() - t < 5000; ) await wait(10);
  const res = page.waitForResponse(r => r.url().endsWith('/action'));
  release?.();
  out.status = (await res).status();
  await wait(500);
  await open('t3');
  out.acked = await bubbles();
  await open('t2');
  await wait(1000);
  out.back = await page.evaluate(t => ({
    shown: [...document.querySelectorAll('.scr[data-id="thread-t2"] .card.k-you')].filter(c => c.querySelector('.txt')?.dataset.md === t).length,
    pending: document.querySelectorAll('.card[data-id^="pend-"]').length,
  }), text);

  fail = true;
  await page.fill('.cmp textarea', 'a second message that will not be sent');
  await page.click('.cmp .cr button.primary');
  await until(() => !!document.querySelector('.card[data-id^="pend-"] button'), 'the failed bubble with its retry');
  out.failed = await page.evaluate(() => [...document.querySelectorAll('.card[data-id^="pend-"]')].map(e => ({ screen: e.closest('.scr')?.dataset.id ?? null, retry: !!e.querySelector('button') })));
  await open('');
  out.failedList = await bubbles();
  await open('t3');
  out.failedOther = await bubbles();
} catch (e) {
  out.error = String(e.stack ?? e);
} finally {
  console.log(JSON.stringify(out));
  await browser.close();
}

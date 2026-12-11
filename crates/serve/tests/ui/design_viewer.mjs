// #2658: the design viewer in Playwright's WebKit at 390 px on a real serve: node design_viewer.mjs <url> <cookie name=value>.
// Opens the design ask card q3, taps its 390 preview (HTML mode), reads the sandboxed page's own report, switches to 1440, then to Image mode, then back to 390;
// then taps the `.html` file in thread t2.
// Prints one JSON object: each step's viewer state (switches, title line, frame or image), the page's report and the bar's row positions.
import { launch, openCard, phone } from './webkit.mjs';

const [url, cookie] = process.argv.slice(2);
const out = { errors: [] };
const browser = await launch();
try {
  const { page, until } = await phone(browser, url, cookie, out);
  const card = await openCard(page, until, url, 'ask-q3', '.imgs a .live');
  await page.click(`${card} .imgs a:nth-child(1)`);
  const state = () => page.evaluate(() => {
    const v = document.getElementById('iv'), on = [...v.querySelectorAll('.seg button.on')].map(b => b.textContent);
    const f = v.querySelector('.dvf'), fr = f?.querySelector('iframe'), im = v.querySelector(':scope>img');
    const top = e => Math.round(e.getBoundingClientRect().top);
    const close = [...v.querySelectorAll('.bar button')].find(b => b.textContent === 'close');
    return {
      on, meta: v.querySelector('.dvh .m')?.textContent,
      frame: fr ? { src: fr.src.split('/').slice(-2).join('/'), sandbox: fr.getAttribute('sandbox'), width: Math.round(f.getBoundingClientRect().width), top: top(f) } : null,
      label: v.querySelector('.dvz')?.textContent ?? null,
      image: im ? im.src.split('/').pop() : null,
      rows: { switches: top(v.querySelector('.seg')), close: top(close) },
    };
  });
  await until(() => !!document.querySelector('#iv .dvf iframe'), 'the live page');
  out.html = await state();
  const frame = () => page.frames().find(f => f.url().endsWith('/index.html'));
  for (const t = Date.now(); Date.now() - t < 15000 && !(await frame()?.evaluate(() => document.body.dataset.api).catch(() => null));) await new Promise(r => setTimeout(r, 50));
  out.page = await frame().evaluate(() => ({ ...document.body.dataset, said: document.getElementById('s').textContent }));
  out.parentSees = await page.evaluate(() => document.title === 'pwned');
  await page.click('#iv .seg button:has-text("1440")');
  await until(() => document.querySelector('#iv .dvz')?.textContent.includes('pinch'), 'the fitted 1440 page');
  out.wide = await state();
  await page.click('#iv .seg button:has-text("image")');
  await until(() => !!document.querySelector('#iv>img')?.complete, 'image mode');
  out.image = await state();
  await page.click('#iv .seg button:has-text("390")');
  await until(() => document.querySelector('#iv>img')?.src.endsWith('-390.png'), 'the 390 image');
  out.image390 = await state();
  await page.click('#iv .seg button:has-text("html")');
  await until(() => !!document.querySelector('#iv .dvf iframe'), 'back to the page');
  out.back = await state();
  await page.click('#iv .bar button:has-text("close")');
  await page.evaluate(() => { location.hash = '#threads/t2'; });
  await until(() => !!document.querySelector('.scr[data-id="thread-t2"] .imgs a.doc'), 'the thread file tile');
  await page.click('.scr[data-id="thread-t2"] .imgs a.doc');
  await until(() => !!document.querySelector('#iv .dvf iframe'), 'the thread page');
  out.thread = await state();
  const held = () => page.frames().find(f => f.url().endsWith('/held.html'));
  for (const t = Date.now(); Date.now() - t < 15000 && !(await held()?.evaluate(() => document.body.dataset.api).catch(() => null));) await new Promise(r => setTimeout(r, 50));
  out.threadPage = await held().evaluate(() => ({ ...document.body.dataset, said: document.getElementById('s').textContent }));
} catch (e) {
  out.error = String(e.stack ?? e);
} finally {
  console.log(JSON.stringify(out));
  await browser.close();
}

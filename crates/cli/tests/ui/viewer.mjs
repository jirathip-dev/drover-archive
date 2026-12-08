// #2657: the image viewer in Playwright's WebKit at 390 px on a real serve: node viewer.mjs <url> <cookie name=value>.
// Opens the design ask card q3, taps its second image, double taps it to zoom, drags it with one finger, then (past the double tap's 300 ms) drags it far right, a swipe's length.
// Prints one JSON object: the viewer's counter and image after the tap, the image's box before and after each drag, the counter after the swipe.
import { launch, phone } from './webkit.mjs';

const [url, cookie] = process.argv.slice(2);
const out = { errors: [] };
const browser = await launch();
try {
  const { page, until } = await phone(browser, url, cookie, out);
  const card = '#cards .card[data-id="ask-q3"]';
  await page.goto(url);
  await until(s => !!document.querySelector(s), 'the design ask card', card);
  await page.click(`${card} .fold .fl`);
  await until(s => document.querySelectorAll(s).length === 2, 'the card images', `${card} .imgs a`);
  await page.click(`${card} .imgs a:nth-child(2)`);
  const shown = () => page.evaluate(() => {
    const v = document.getElementById('iv');
    return v ? { n: v.querySelector('.bar .m')?.textContent, src: v.querySelector('img')?.src.split('/').slice(-3).join('/') } : null;
  });
  await until(() => !!document.querySelector('#iv>img')?.complete, 'the viewer');
  out.opened = await shown();
  await page.clock.install();
  const box = () => page.evaluate(() => { const r = document.querySelector('#iv>img').getBoundingClientRect(); return { left: Math.round(r.left), right: Math.round(r.right), top: Math.round(r.top) }; });
  const drag = (dx, dy) => page.evaluate(([dx, dy]) => {
    const v = document.getElementById('iv'), im = v.querySelector('img');
    im.style.transition = 'none';
    const r = im.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
    const fire = (type, at) => {
      const e = new Event(type, { bubbles: true });
      const list = a => Object.assign(a, { item: i => a[i] ?? null });
      Object.defineProperty(e, 'touches', { value: list(at ? [{ clientX: at[0], clientY: at[1], target: im }] : []) });
      Object.defineProperty(e, 'changedTouches', { value: list([{ clientX: x + dx, clientY: y + dy, target: im }]) });
      im.dispatchEvent(e);
    };
    fire('touchstart', [x, y]);
    for (let i = 1; i <= 5; i++) fire('touchmove', [x + dx * i / 5, y + dy * i / 5]);
    fire('touchend', null);
  }, [dx, dy]);
  await page.evaluate(() => { document.querySelector('#iv>img').style.transition = 'none'; });
  out.fitted = await box();
  await page.dblclick('#iv>img');
  out.zoomed = await box();
  await drag(-60, 0);
  out.dragged = await box();
  await page.clock.runFor(400);
  await drag(2000, 0);
  out.edge = await box();
  out.after = await shown();
  out.width = await page.evaluate(() => document.getElementById('iv').clientWidth);
} catch (e) {
  out.error = String(e.stack ?? e);
} finally {
  console.log(JSON.stringify(out));
  await browser.close();
}

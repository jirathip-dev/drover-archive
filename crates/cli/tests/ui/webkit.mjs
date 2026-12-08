// The shared start of the WebKit UI scripts: the engine (DROVER_ENGINE, default webkit), and a 390 px page paired by the cookie whose uncaught errors go to out.errors.
import { createRequire } from 'node:module';

const pw = createRequire(import.meta.url)('playwright');
export const wait = ms => new Promise(r => setTimeout(r, ms));
export const launch = () => pw[process.env.DROVER_ENGINE ?? 'webkit'].launch();

export async function phone(browser, url, cookie, out) {
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' });
  const [name, value] = cookie.split(/=(.*)/);
  await ctx.addCookies([{ name, value, url }]);
  const page = await ctx.newPage();
  page.on('pageerror', e => out.errors.push(e.message));
  const until = async (fn, what, arg) => {
    for (const t = Date.now(); Date.now() - t < 15000; await wait(50)) if (await page.evaluate(fn, arg).catch(() => false)) return;
    throw new Error(`timed out: ${what}`);
  };
  return { page, until };
}

export async function openCard(page, until, url, id, items) {
  const card = `#cards .card[data-id="${id}"]`;
  await page.goto(url);
  await until(s => !!document.querySelector(s), 'the design ask card', card);
  await page.click(`${card} .fold .fl`);
  await until(s => document.querySelectorAll(s).length === 2, 'the card images', `${card} ${items}`);
  return card;
}

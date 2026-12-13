import { createRequire } from 'node:module';

const pw = createRequire(import.meta.url)('playwright');
const [url, cookie, n1, n2, n3] = process.argv.slice(2);
const wait = ms => new Promise(r => setTimeout(r, ms));
const out = { errors: [], steps: {} };
const opts = process.env.DROVER_BROWSER_BIN ? { executablePath: process.env.DROVER_BROWSER_BIN } : {};
const browser = await pw[process.env.DROVER_ENGINE ?? 'webkit'].launch(opts);
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
  const [name, value] = cookie.split(/=(.*)/);
  await ctx.addCookies([{ name, value, url }]);
  const page = await ctx.newPage();
  page.on('pageerror', e => out.errors.push(e.message));
  const until = async (fn, what, arg) => {
    for (const t = Date.now(); Date.now() - t < 15000; await wait(50)) {
      if (await page.evaluate(fn, arg).catch(() => false)) return;
    }
    const diag = await page.evaluate(() => ({
      hash: location.hash,
      text: document.body?.innerText?.slice(0, 600),
      ids: [...document.querySelectorAll('[data-id]')].map(e => e.dataset.id).slice(0, 40),
    })).catch(() => ({}));
    throw new Error(`timed out: ${what} | ${JSON.stringify(diag)}`);
  };

  const initial = `${url}#queue?fleet=sendmeter&label=bug&group=stage`;
  await page.goto(initial);
  await until(({ a, c, b }) => (
    !!document.querySelector('[data-id="view"]') &&
    !!document.querySelector('[data-id="g-stage-queued"]') &&
    !!document.querySelector(`[data-id="q-sendmeter-${a}"]`) &&
    !!document.querySelector(`[data-id="q-sendmeter-${c}"]`) &&
    !document.querySelector(`[data-id="q-sendmeter-${b}"]`)
  ), 'initial grouped backlog with active filters', { a: n1, b: n2, c: n3 });
  out.steps.initial = true;

  const blockedSel = page.locator('[data-id="filters"] label:has-text("Blocked") select, [data-id="filters"] .fr:has-text("Blocked") select').first();
  await blockedSel.selectOption('yes');
  await until(({ a, b, c }) => {
    const h = location.hash;
    return (
      h.includes('fleet=sendmeter') &&
      h.includes('label=bug') &&
      h.includes('group=stage') &&
      h.includes('blocked=yes') &&
      !!document.querySelector(`[data-id="q-sendmeter-${c}"]`) &&
      !document.querySelector(`[data-id="q-sendmeter-${a}"]`) &&
      !document.querySelector(`[data-id="q-sendmeter-${b}"]`)
    );
  }, 'live filter merge and hash sync', { a: n1, b: n2, c: n3 });
  out.steps.liveFilterHash = await page.evaluate(() => location.hash);

  await page.reload();
  await until(({ a, b, c }) => (
    !!document.querySelector('[data-id="g-stage-queued"]') &&
    !!document.querySelector(`[data-id="q-sendmeter-${c}"]`) &&
    !document.querySelector(`[data-id="q-sendmeter-${a}"]`) &&
    !document.querySelector(`[data-id="q-sendmeter-${b}"]`)
  ), 'reloaded backlog keeps merged filter and group', { a: n1, b: n2, c: n3 });
  out.steps.reloadKept = true;

  await page.locator('[data-id="g-stage-queued"] button.sf').click();
  await until(({ b }) => {
    const btn = document.querySelector('[data-id="g-stage-queued"] button.sf');
    return btn?.getAttribute('aria-expanded') === 'false' && !document.querySelector(`[data-id="q-sendmeter-${b}"]`);
  }, 'backlog group header folds while keeping group and filters', { b: n2 });
  out.steps.groupFolded = true;

  await page.locator('[data-id="g-stage-queued"] button.sf').click();
  await until(({ c }) => {
    const btn = document.querySelector('[data-id="g-stage-queued"] button.sf');
    return btn?.getAttribute('aria-expanded') === 'true' && !!document.querySelector(`[data-id="q-sendmeter-${c}"]`);
  }, 'backlog group header unfolds', { c: n3 });

  await page.locator('[data-id="view"] button', { hasText: 'Board' }).click();
  await until(({ b, c }) => {
    const h = location.hash;
    return (
      h.startsWith('#queue/board') &&
      h.includes('fleet=sendmeter') &&
      h.includes('label=bug') &&
      h.includes('blocked=yes') &&
      !!document.querySelector(`[data-id="c-sendmeter-${c}"]`) &&
      !document.querySelector(`[data-id="c-sendmeter-${b}"]`)
    );
  }, 'view_switch to Board preserves filters and updates hash', { b: n2, c: n3 });
  out.steps.boardHash = await page.evaluate(() => location.hash);

  await until(() => {
    const btn = document.querySelector('[data-id="narrow"] button.sf');
    return btn?.getAttribute('aria-expanded') === 'false';
  }, 'board Filters rail starts folded');
  await page.locator('[data-id="narrow"] button.sf').click();
  await until(({ b, c }) => {
    const btn = document.querySelector('[data-id="narrow"] button.sf');
    return (
      btn?.getAttribute('aria-expanded') === 'true' &&
      !!document.querySelector('[data-id="narrow"] [data-id="filters"]') &&
      !!document.querySelector(`[data-id="c-sendmeter-${c}"]`) &&
      !document.querySelector(`[data-id="c-sendmeter-${b}"]`)
    );
  }, 'board Filters rail expands and preserves filters', { b: n2, c: n3 });
  await page.reload();
  await until(({ b, c }) => {
    const btn = document.querySelector('[data-id="narrow"] button.sf');
    return (
      btn?.getAttribute('aria-expanded') === 'true' &&
      !!document.querySelector('[data-id="narrow"] [data-id="filters"]') &&
      !!document.querySelector(`[data-id="c-sendmeter-${c}"]`) &&
      !document.querySelector(`[data-id="c-sendmeter-${b}"]`)
    );
  }, 'board Filters rail stays open after reload', { b: n2, c: n3 });
  out.steps.boardRailOpened = true;

  await page.locator('[data-id="view"] button', { hasText: 'Graph' }).click();
  await until(() => {
    const h = location.hash;
    return (
      h.startsWith('#queue/graph') &&
      h.includes('fleet=sendmeter') &&
      h.includes('label=bug') &&
      h.includes('blocked=yes') &&
      !!document.querySelector('svg')
    );
  }, 'view_switch to Graph preserves filters and updates hash');
  out.steps.graphHash = await page.evaluate(() => location.hash);

  await page.locator('[data-id="view"] button', { hasText: 'Backlog' }).click();
  await until(({ c }) => {
    const h = location.hash;
    return (
      h.startsWith('#queue?') &&
      !h.startsWith('#queue/board') &&
      !h.startsWith('#queue/graph') &&
      !!document.querySelector(`[data-id="q-sendmeter-${c}"]`)
    );
  }, 'view_switch back to Backlog preserves filters and updates hash', { c: n3 });
  out.steps.backToBacklogHash = await page.evaluate(() => location.hash);

  await page.locator('[data-id="saved"] button', { hasText: 'Perf only' }).click();
  await until(({ b, c }) => {
    const h = location.hash;
    return (
      h.includes('label=perf') &&
      !!document.querySelector(`[data-id="q-sendmeter-${b}"]`) &&
      !document.querySelector(`[data-id="q-sendmeter-${c}"]`)
    );
  }, 'saved view applies filters and syncs URL hash', { b: n2, c: n3 });
  out.steps.savedViewHash = await page.evaluate(() => location.hash);

  await page.goto(`${url}#queue?fleet=sendmeter`);
  await until(({ a, b }) => (
    !!document.querySelector(`[data-id="q-sendmeter-${a}"]`) &&
    !!document.querySelector(`[data-id="q-sendmeter-${b}"]`)
  ), 'unfiltered backlog before label chip tap', { a: n1, b: n2 });
  await page.locator(`[data-id="q-sendmeter-${n2}"] button.tag`, { hasText: 'perf' }).first().click();
  await until(({ a, b }) => (
    location.hash.includes('label=perf') &&
    !!document.querySelector(`[data-id="q-sendmeter-${b}"]`) &&
    !document.querySelector(`[data-id="q-sendmeter-${a}"]`)
  ), 'tapping label chip filters backlog and updates hash', { a: n1, b: n2 });
  out.steps.labelChipHash = await page.evaluate(() => location.hash);
} catch (e) {
  out.error = String(e.stack ?? e);
} finally {
  console.log(JSON.stringify(out));
  await browser.close();
  process.exit(0);
}

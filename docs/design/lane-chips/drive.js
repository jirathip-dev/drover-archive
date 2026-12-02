// Mockup only (#2051): `?view=` puts the real page (web/dist/board.js) in one state, for the PNGs.
// lanes: the Lanes tab · sheet: herdsman #88's row tapped, its lane sheet open.
(() => {
  const v = new URLSearchParams(location.search).get('view') || 'lanes';
  const $ = s => document.querySelector(s);
  const until = f => new Promise(ok => { const t = setInterval(() => { const x = f(); if (x) { clearInterval(t); ok(x); } }, 50); });
  addEventListener('load', async () => {
    await until(() => $('main [data-id="l-herdsman-impl-88"]'));
    if (v === 'lanes') return;
    $('main [data-id="l-herdsman-impl-88"]').click();
    await until(() => $('#sheet [data-id="d-shed-account"]'));
  });
})();

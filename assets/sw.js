// drover service worker: each page (`/play`, `/desk`, each kept under its own path; never `/`, which redirects to `/desk`
// and is left to the network) stale-while-revalidate (the cached copy paints first, the network
// refresh replaces it on a 200; no copy yet: the network answer as is), the `a/@V/` assets precached at
// install (immutable), other static files cache-first; the JSON API
// (#265, `api/…`), #927's screens and actions (`screens/…`, `action`: the page keeps its own last copy of each
// screen), #969's round PNGs (`design/…`, `shot/…`), check logs and kept files (`check/…`) and `?…` reads are never cached. A navigation
// to the page's own fetch URLs (`action`, `api/…`, `screens/…`; #67: iOS restoring one as the page) gets `/desk` (#2500): the cached copy, else the network's; any other is its own file (#2564).
// Paths are under the registration's scope (`/` live, e.g. `/drover/` for the Pages demo); one cache per scope and
// build (#241: a new build drops the old one, so `themes/…`, cache-first, never outlives an upgrade).
const P = self.registration ? new URL(self.registration.scope).pathname : '/', C = 'drover-v6-@V:' + P;
const PAGES = [P + 'play', P + 'desk'];
const A = ['board.css', 'board.js', 'device.js', 'blocks.css', 'blocks.js', 'themes/farm/sprites.svg', 'themes/farm/theme.json'].map(f => P + 'a/@V/' + f);
self.addEventListener('install', e => { self.skipWaiting(); e.waitUntil(caches.open(C).then(c => c.addAll(A)).catch(() => {})); });
self.addEventListener('activate', e => e.waitUntil(caches.keys().then(ks => Promise.all(ks.filter(k => k.endsWith(':' + P) && k !== C).map(k => caches.delete(k)))).then(() => self.clients.claim())));
self.addEventListener('fetch', e => {
  const u = new URL(e.request.url);
  if (e.request.method !== 'GET' || u.origin !== location.origin) return;
  const fetched = u.pathname === P + 'action' || ['api/', 'screens/'].some(d => u.pathname.startsWith(P + d));
  if (e.request.mode === 'navigate' && fetched) return e.respondWith(caches.match(P + 'desk').then(m => m || fetch(P + 'desk')));
  if (u.pathname === P) return;
  if (fetched || ['design/', 'shot/', 'check/'].some(d => u.pathname.startsWith(P + d)) || u.search) return;
  if (PAGES.includes(u.pathname)) {
    const key = u.pathname;
    const net = fetch(e.request).then(r => {
      const copy = r.clone();
      if (r.ok) caches.open(C).then(c => c.put(key, copy));
      return r;
    });
    e.respondWith(caches.match(key).then(m => m || net).catch(() => net));
    e.waitUntil(net.catch(() => {}));
  } else {
    e.respondWith(caches.match(e.request).then(m => m || fetch(e.request).then(r => {
      const copy = r.clone();
      if (r.ok) caches.open(C).then(c => c.put(e.request, copy));
      return r;
    })));
  }
});
// Web push (#18): show the alert; a tap opens (or focuses) the page on its tab and issue.
self.addEventListener('push', e => {
  const j = e.data ? e.data.json() : {};
  e.waitUntil(self.registration.showNotification(j.title || 'drover', { body: j.body || '', data: j.url || P }));
});
self.addEventListener('notificationclick', e => {
  e.notification.close();
  const url = e.notification.data || P;
  e.waitUntil(self.clients.matchAll({ type: 'window' }).then(ws => ws.length ? ws[0].navigate(url).then(w => w && w.focus()) : self.clients.openWindow(url)));
});

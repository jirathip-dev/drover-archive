type Mode = 'html' | 'image';
type Live = { title: string; meta: string; base: string; files: string[] };
const IMG = /\.(png|jpe?g|gif|webp)$/i, PAGE = /\.html?$/i, WIDTHS = [390, 1440];

const mk = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = '', text = ''): HTMLElementTagNameMap[K] =>
  Object.assign(document.createElement(tag), { className: cls, textContent: text });
const btn = (label: string, on = false) => {
  const b = mk('button', on ? 'on' : '');
  b.type = 'button';
  b.append(mk('span', '', label));
  return b;
};
const lists = new Map<string, Promise<string[]>>();
const listing = (base: string) => lists.get(base) ?? lists.set(base, fetch(base)
  .then(r => (r.ok ? r.json() : {}))
  .then((j: { files?: unknown }) => (Array.isArray(j.files) ? j.files.filter((f): f is string => typeof f === 'string') : []))
  .catch(() => [])).get(base) ?? Promise.resolve([]);
const widthOf = (f: string) => Number(/-(390|1440)\.\w+$/.exec(f)?.[1] ?? 0);
const pngs = (d: Live, w: number) => d.files.filter(f => IMG.test(f) && [0, w].includes(widthOf(f)));
const pages = (d: Live) => d.files.filter(f => PAGE.test(f)).sort((a, b) => Number(!/(^|\/)index\.html?$/i.test(a)) - Number(!/(^|\/)index\.html?$/i.test(b)));

const store = (src: string) => {
  const m = /^(.*\/api\/v1\/design\/([^/]+)\/(\d+)-([^/]+)\/([0-9a-f]+)\/)/.exec(src);
  return m ? { base: m[1], title: `${decodeURIComponent(m[2])} #${m[3]} · ${decodeURIComponent(m[4])}`, sha: m[5] } : undefined;
};

/** Marks a design preview `live` when its folder at that sha has a page: the viewer then opens on the page. */
export function preview(a: HTMLAnchorElement) {
  const s = store(a.href);
  if (!s) return false;
  void listing(s.base).then(f => { if (f.some(x => PAGE.test(x)) && !a.querySelector('.live')) a.append(mk('i', 'live', 'live')); });
  return true;
}

/** Opens a design preview (its folder's page, else its PNGs) or a thread's `.html` file in the viewer. */
export async function open(src: string, alt: string) {
  const s = store(src), name = src.split('/').pop() ?? '';
  if (!s) return live({ title: decodeURIComponent(alt || name), meta: '', base: src.slice(0, src.length - name.length), files: [decodeURIComponent(name)] }, 'html', 390);
  const files = await listing(s.base), d = { title: s.title, meta: `@ design ${s.sha.slice(0, 7)}`, base: s.base, files };
  live(d, files.some(f => PAGE.test(f)) ? 'html' : 'image', widthOf(name) || 390, src);
}

function live(d: Live, mode: Mode, w: number, at = '') {
  document.getElementById('iv')?.remove();
  const html = mode === 'html', list = html ? pages(d) : pngs(d, w), canHtml = pages(d).length > 0, canImg = d.files.some(f => IMG.test(f));
  const head = mk('div', 'dvh'), bar = mk('div', 'bar'), seg = mk('span', 'seg'), ws = mk('span', 'seg');
  const go = (m: Mode, x: number) => () => live(d, m, x);
  if (canHtml && canImg) for (const m of ['html', 'image'] as const) seg.append(Object.assign(btn(m, m === mode), { onclick: go(m, w) }));
  else if (!canHtml) seg.append(mk('span', 'tag', 'image only'));
  if (html || d.files.some(f => IMG.test(f) && widthOf(f))) for (const x of WIDTHS) ws.append(Object.assign(btn(String(x), x === w), { onclick: go(mode, x) }));
  bar.append(seg, ws, mk('span', 'gap'));
  const first = Math.max(0, list.findIndex(f => at.endsWith(`/${f}`)));
  const urls: [string, string][] = list.map(f => [d.base + f.split('/').map(encodeURIComponent).join('/'), f]);
  const title = (f: string) => head.replaceChildren(mk('b', '', d.title), mk('span', 'm', [f, d.meta, html ? 'sandboxed' : ''].filter(Boolean).join(' · ')));
  if (html && urls.length) page(head, bar, urls, w, title);
  else viewer(urls, first, { head, bar, title });
}

function page(head: HTMLElement, bar: HTMLElement, urls: [string, string][], w: number, title: (f: string) => void) {
  const v = mk('div', 'iv dv'), st = mk('div', 'dvs'), close = btn('close');
  v.id = 'iv';
  const shut = () => { v.remove(); removeEventListener('keydown', key); };
  const key = (e: KeyboardEvent) => { if (e.key === 'Escape') shut(); };
  close.onclick = shut;
  bar.append(close);
  v.append(head, st, bar);
  document.body.append(v);
  addEventListener('keydown', key);
  title(urls[0][1]);
  frame(st, urls[0][0], w);
  close.focus();
}

type Gesture = { z: () => number; zoom: (k: number, x: number, y: number) => void; tap2: (x: number, y: number) => void; move: (dx: number, dy: number) => void; end?: (dx: number) => void };

function gesture(el: HTMLElement, pt: (t: Touch) => [number, number], s: Gesture) {
  let d0 = 0, x0 = 0, lx = 0, ly = 0, t0 = 0;
  const passive = { passive: true };
  el.addEventListener('touchstart', e => {
    const [a, b] = [e.touches[0], e.touches[1]];
    if (b) d0 = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) / s.z();
    else if (Date.now() - t0 < 300) s.tap2(...pt(a));
    [x0, lx, ly, t0] = [a.clientX, a.clientX, a.clientY, Date.now()];
  }, passive);
  el.addEventListener('touchmove', e => {
    const [a, b] = [e.touches[0], e.touches[1]];
    if (b && d0) s.zoom(Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) / d0, (pt(a)[0] + pt(b)[0]) / 2, (pt(a)[1] + pt(b)[1]) / 2);
    else if (!b) s.move(a.clientX - lx, a.clientY - ly);
    [lx, ly] = [a.clientX, a.clientY];
  }, passive);
  el.addEventListener('touchend', e => {
    const a = e.touches[0];
    if (a) [lx, ly] = [a.clientX, a.clientY];
    else d0 = 0;
    s.end?.(e.changedTouches[0].clientX - x0);
  }, passive);
}

function frame(st: HTMLElement, url: string, w: number) {
  const f = mk('div', 'dvf'), fr = mk('iframe'), label = mk('span', 'dvz');
  fr.setAttribute('sandbox', 'allow-scripts');
  Object.assign(fr, { src: url, title: 'design' });
  f.append(fr);
  st.append(f, label);
  const W = st.clientWidth, H = st.clientHeight, k = Math.min(1, W / w);
  Object.assign(f.style, { width: `${w}px`, height: `${H / k}px` });
  let z = k, px = 0, py = 0;
  const fit = (p: number, size: number, view: number) => (size > view ? Math.min(0, Math.max(view - size, p)) : (view - size) / 2);
  const put = (x: number, y: number) => {
    [px, py] = [fit(x, w * z, W), fit(y, (H / k) * z, H)];
    f.style.transform = `translate(${px}px, ${py}px) scale(${z})`;
    label.textContent = `${Math.round(z * 100)}%${k < 1 ? ' · pinch to zoom, drag to pan' : ''}`;
  };
  const zoom = (n: number, fx: number, fy: number) => {
    const to = Math.min(1, Math.max(k, n)), r = to / z;
    z = to;
    put(fx - r * (fx - px), fy - r * (fy - py));
  };
  put(0, 0);
  if (k >= 1) return;
  const g = mk('div', 'dvg'), at = (t: Touch): [number, number] => [t.clientX - st.getBoundingClientRect().left, t.clientY - st.getBoundingClientRect().top];
  g.addEventListener('dblclick', e => zoom(z > k ? k : 1, e.offsetX, e.offsetY));
  gesture(g, at, { z: () => z, zoom, tap2: (x, y) => zoom(z > k ? k : 1, x, y), move: (dx, dy) => put(px + dx, py + dy) });
  st.append(g);
}

/** The image viewer over the page: fitted; a double tap or a pinch zooms, a swipe goes to the next, [save]; with a design's `head` and switch `bar`. */
export function viewer(list: [string, string][], at: number, d?: { head: HTMLElement; bar: HTMLElement; title: (f: string) => void }) {
  const v = mk('div', d ? 'iv dv' : 'iv'), im = mk('img'), bar = d?.bar ?? mk('div', 'bar'), save = mk('a');
  save.append(mk('span', '', 'save'));
  v.id = 'iv';
  let z = 1, px = 0, py = 0;
  const mid = () => [im.offsetLeft + im.offsetWidth / 2, im.offsetTop + im.offsetHeight / 2];
  const fit = (p: number, c: number, s: number, view: number) => s * z > view ? Math.min(s * z / 2 - c, Math.max(view - c - s * z / 2, p)) : 0;
  const pan = (x: number, y: number) => {
    const [cx, cy] = mid();
    px = fit(x, cx, im.offsetWidth, v.clientWidth);
    py = fit(y, cy, im.offsetHeight, v.clientHeight);
    im.style.transform = `translate(${px}px, ${py}px) scale(${z})`;
  };
  const zoom = (k: number, fx: number, fy: number) => {
    const n = Math.min(4, Math.max(1, k)), r = n / z, [cx, cy] = mid();
    z = n;
    pan(fx - cx - r * (fx - cx - px), fy - cy - r * (fy - cy - py));
  };
  const flip = (x: number, y: number) => zoom(z > 1 ? 1 : 2.5, x, y);
  const nav = mk('span', 'nav'), n = mk('span', 'm'), close = btn('close'), prev = btn('‹'), next = btn('›');
  const to = (i: number) => {
    if (!list.length) return;
    at = (i + list.length) % list.length;
    [im.src, im.alt] = list[at];
    save.href = list[at][0];
    save.download = list[at][1] || 'image';
    n.textContent = `${at + 1} / ${list.length}`;
    d?.title(list[at][1]);
    zoom(1, 0, 0);
  };
  const shut = () => { v.remove(); removeEventListener('keydown', key); };
  const key = (e: KeyboardEvent) => { if (e.key === 'Escape') shut(); else if (e.key === 'ArrowRight') to(at + 1); else if (e.key === 'ArrowLeft') to(at - 1); };
  close.onclick = shut;
  prev.onclick = () => to(at - 1);
  next.onclick = () => to(at + 1);
  nav.append(prev, n, next, save);
  if (d) bar.append(nav, close); else bar.append(...nav.childNodes, close);
  im.addEventListener('dblclick', e => flip(e.clientX, e.clientY));
  v.addEventListener('click', e => { if (e.target === v) shut(); });
  gesture(v, t => [t.clientX, t.clientY], {
    z: () => z, zoom, tap2: flip,
    move: (dx, dy) => { if (z > 1) pan(px + dx, py + dy); },
    end: dx => { if (z === 1 && Math.abs(dx) > 50 && list.length > 1) to(at + (dx < 0 ? 1 : -1)); },
  });
  v.append(...(d ? [d.head] : []), im, bar);
  to(at);
  document.body.append(v);
  addEventListener('keydown', key);
  close.focus();
}

/** Draws a thread's `.html` file as a file tile in its images row. */
export const tile = (a: HTMLAnchorElement, name: string) => {
  a.className = 'doc';
  a.append(mk('i', '', '</>'), name);
};

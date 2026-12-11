type Url = (p: string) => string;

export const claim = (url: Url) => fetch(url('pair/claim'), { method: 'POST' }).catch(() => null);

export const request = (url: Url) => fetch(url('pair/request'), { method: 'POST' }).catch(() => null);

export async function unpaired(url: Url): Promise<boolean> {
  const r = await fetch(url('pair/status'), { cache: 'no-store' }).catch(() => null);
  const j: unknown = r && r.ok ? await r.json().catch(() => null) : null;
  return !!j && typeof j === 'object' && Reflect.get(j, 'paired') === false;
}

export async function alerts(url: Url, key: string): Promise<Response> {
  if ((await Notification.requestPermission()) !== 'granted') throw new Error('notifications are off for this app');
  const bytes = Uint8Array.from(atob(key.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
  const s = (await (await navigator.serviceWorker.ready).pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes })).toJSON();
  return fetch(url('push/subscribe'), { method: 'POST', body: new URLSearchParams({ endpoint: s.endpoint ?? '', p256dh: s.keys?.p256dh ?? '', auth: s.keys?.auth ?? '' }) });
}

export function worker(url: Url) {
  if ('serviceWorker' in navigator) navigator.serviceWorker.register(url('sw.js')).catch(() => {});
}

export function start(url: Url) {
  claim(url);
  worker(url);
}

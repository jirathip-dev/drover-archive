import { always, eventually, next, now } from "@antithesishq/bombadil";
import { isAction, type Range } from "@antithesishq/bombadil/actions";
import { actions, extract, weighted, type Point } from "@antithesishq/bombadil/browser";
import { clicks, inputs, lastAction, navigation, scroll, waitOnce } from "@antithesishq/bombadil/browser/defaults/actions";
import {
  noConsoleErrors,
  noUncaughtExceptions,
  noUnhandledPromiseRejections,
} from "@antithesishq/bombadil/browser/defaults/properties";
import skip from "./skip.json" with { type: "json" };

const DIALOG = "dialog[open], [role=dialog], [role=alertdialog], [aria-modal=true]";
const CONTROL_ROLES = ["button", "link", "tab", "menuitem", "checkbox", "radio", "switch", "option"];
const CONTROL_TAGS = ["button", "a", "summary", "select"];
const CLOSE_NAMES = /^(close|cancel|dismiss|done|×|✕)$/i;

type Taken = typeof lastAction.current;

function visibleDialog(document: Document): boolean {
  return Array.from(document.querySelectorAll(DIALOG)).some((d) => {
    const r = d.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  });
}

function control(a: Taken): boolean {
  if (typeof a !== "object" || a === null || !("Click" in a)) return false;
  const f = a.Click.fingerprint;
  return CONTROL_ROLES.includes(f.role ?? "") || CONTROL_TAGS.includes(f.tag);
}

function closing(a: Taken): boolean {
  if (typeof a !== "object" || a === null) return false;
  if ("PressKey" in a) return a.PressKey.code === 27;
  if ("Click" in a) return CLOSE_NAMES.test(a.Click.fingerprint.accessibleName ?? "");
  return false;
}

const open = extract((state) => visibleDialog(state.document));

const looks = extract((state) => {
  const page = state.document.documentElement.outerHTML;
  let h = 5381;
  for (let i = 0; i < page.length; i++) h = ((h << 5) + h + page.charCodeAt(i)) | 0;
  const requests = state.window.performance.getEntriesByType("resource").length;
  return `${state.window.location.href}|${requests}|${h}`;
});

const failed = extract((state) => {
  const origin = state.window.location.origin;
  const entries = [
    ...state.window.performance.getEntriesByType("navigation"),
    ...state.window.performance.getEntriesByType("resource"),
  ];
  return entries.flatMap((e) =>
    e instanceof PerformanceResourceTiming && e.name.startsWith(origin) && e.responseStatus >= 500
      ? [`${e.responseStatus} ${e.name}`]
      : [],
  );
});

const focus = extract((state) => {
  const w = state.window;
  const d = state.document;
  if (Reflect.get(w, "droverFocusWatch") !== true) {
    Reflect.set(w, "droverFocusWatch", true);
    d.addEventListener("focusin", (e) => {
      if (e.target instanceof Element && !e.target.closest(DIALOG)) Reflect.set(w, "droverOpener", e.target);
    });
  }
  const active = d.activeElement;
  const wasOpen = Reflect.get(w, "droverWasOpen") === true;
  if (visibleDialog(d)) {
    Reflect.set(w, "droverWasOpen", true);
    return active !== null && active !== d.body;
  }
  Reflect.set(w, "droverWasOpen", false);
  const opener = Reflect.get(w, "droverOpener");
  return !wasOpen || !(opener instanceof Element) || !opener.isConnected || active === opener;
});

const skipped = extract((state) =>
  skip.flatMap((selector: string) =>
    Array.from(state.document.querySelectorAll(selector)).map((e) => {
      const r = e.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
    }),
  ),
);

function inSkip({ x, y }: Point<Range>): boolean {
  return skipped.current.some(
    (r) => typeof x === "number" && typeof y === "number" && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom,
  );
}

export const consoleError = noConsoleErrors.and(noUncaughtExceptions).and(noUnhandledPromiseRejections);

export const server5xx = always(() => failed.current.length === 0);

export const deadControl = always(() => {
  const before = looks.current;
  return next(now(() => !control(lastAction.current)).or(eventually(() => looks.current !== before).within(1, "seconds")));
});

export const focusKept = always(() => focus.current);

export const sheetCloses = always(
  now(() => open.current).implies(
    next(now(() => !closing(lastAction.current)).or(eventually(() => !open.current).within(1, "seconds"))),
  ),
);

const escape = actions(() => (open.current ? [{ PressKey: { code: 27 } }] : []));

export const explore = weighted([
  [100, clicks.filter((a) => !(isAction(a, "Click") && inSkip(a.Click.point)))],
  [100, inputs],
  [50, scroll],
  [10, navigation],
  [10, escape],
  [1, waitOnce],
]);

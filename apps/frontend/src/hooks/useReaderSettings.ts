import { useState } from "react";

/** Mirrors legacy reader.js's localStorage-backed settings exactly (key names, "true"/"false"
 * string booleans, fitMode absent = container mode). */
export const FIT_MODE = {
  CONTAINER: "container",
  FIT_WIDTH: "fit-width",
  FIT_HEIGHT: "fit-height",
} as const;

export type FitMode = (typeof FIT_MODE)[keyof typeof FIT_MODE];

/** `PERCENT` scales `j`'s scroll step with viewport height; `PX` is a fixed distance regardless
 * of viewport size. */
export const J_SCROLL_UNIT = {
  PERCENT: "percent",
  PX: "px",
} as const;

export type JScrollUnit = (typeof J_SCROLL_UNIT)[keyof typeof J_SCROLL_UNIT];

/** Single source of truth for valid `kBehavior` values, referenced by `readFromLocalStorage`'s
 * validation instead of a hand-written string-literal check. */
export const K_BEHAVIOR = {
  BACK: "back",
  BACK_BOTTOM: "backBottom",
  BACK_TOP: "backTop",
} as const;

/** What `k` does in non-infinite-scroll mode: `BACK` jumps back immediately; `BACK_BOTTOM`/
 * `BACK_TOP` scroll incrementally to the edge first, mirroring `j`'s forward behavior. */
export type KBehavior = (typeof K_BEHAVIOR)[keyof typeof K_BEHAVIOR];

/** Which bookmark write `b` performs. `NORMAL` adds one of many; `QUICK` keeps only the current
 * page's bookmark, dropping every other in the book. Whichever is not the primary is still
 * reachable through `Alt+Q`, so this setting changes the default, never removes a path. Writing
 * either kind makes it the next default (see the reader's `toggleBookmark`). */
export const BOOKMARK_KIND = {
  NORMAL: "normal",
  QUICK: "quick",
} as const;

export type BookmarkKind = (typeof BOOKMARK_KIND)[keyof typeof BOOKMARK_KIND];

/** What clicking (or tapping) a page side does. `TURN` (the default, and what every click did
 * before this became configurable) turns immediately, `KEYS` reuses `j`/`k` (so `kBehavior`
 * applies), `SCROLL` always scrolls one step and turns only at the edge. */
export const CLICK_ACTION = {
  KEYS: "keys",
  SCROLL: "scroll",
  TURN: "turn",
} as const;

export type ClickAction = (typeof CLICK_ACTION)[keyof typeof CLICK_ACTION];

/** Pressing `j`/`k` again before the last step finished: `MERGE` (the default, like a browser's
 * own key scrolling) moves the one target and glides there; `SEQUENTIAL` runs every press in full,
 * in order, so a `k` among the `j`s visibly scrolls back. */
export const KEY_REPEAT = {
  MERGE: "merge",
  SEQUENTIAL: "sequential",
} as const;

export type KeyRepeat = (typeof KEY_REPEAT)[keyof typeof KEY_REPEAT];

export interface ReaderSettings {
  hideHeader: boolean;
  mangaMode: boolean;
  doublePageMode: boolean;
  ignoreProgress: boolean;
  showOverlayByDefault: boolean;
  fitMode: FitMode;
  containerWidth: string;
  markersVisible: boolean;
  preloadCount: number;
  autoNextPageInterval: number;
  infiniteScroll: boolean;
  /** On a phone-width viewport, read in infinite scroll regardless of `infiniteScroll`. */
  autoInfiniteScrollNarrow: boolean;
  jScrollUnit: JScrollUnit;
  jScrollAmount: number;
  kBehavior: KBehavior;
  clickAction: ClickAction;
  keyRepeat: KeyRepeat;
  /** `b`'s own write; `Alt+Q` always does the other one. */
  bookmarkKind: BookmarkKind;
}

const DEFAULTS: ReaderSettings = {
  hideHeader: false,
  mangaMode: false,
  doublePageMode: false,
  ignoreProgress: false,
  // Deliberately `true`, unlike legacy's `false` default.
  showOverlayByDefault: true,
  fitMode: FIT_MODE.CONTAINER,
  containerWidth: "",
  markersVisible: true,
  preloadCount: 2,
  autoNextPageInterval: 10,
  infiniteScroll: false,
  autoInfiniteScrollNarrow: false,
  jScrollUnit: J_SCROLL_UNIT.PERCENT,
  jScrollAmount: 80,
  kBehavior: K_BEHAVIOR.BACK_BOTTOM,
  clickAction: CLICK_ACTION.TURN,
  keyRepeat: KEY_REPEAT.MERGE,
  bookmarkKind: BOOKMARK_KIND.NORMAL,
};

function readBool(key: string, fallback: boolean): boolean {
  const raw = localStorage.getItem(key);
  return raw === null ? fallback : raw === "true";
}

function readFromLocalStorage(): ReaderSettings {
  const fitModeRaw = localStorage.getItem("fitMode");
  const fitMode: FitMode =
    fitModeRaw === FIT_MODE.FIT_WIDTH || fitModeRaw === FIT_MODE.FIT_HEIGHT
      ? fitModeRaw
      : FIT_MODE.CONTAINER;

  return {
    hideHeader: readBool("hideHeader", DEFAULTS.hideHeader),
    mangaMode: readBool("mangaMode", DEFAULTS.mangaMode),
    doublePageMode: readBool("doublePageMode", DEFAULTS.doublePageMode),
    ignoreProgress: readBool("ignoreProgress", DEFAULTS.ignoreProgress),
    showOverlayByDefault: readBool(
      "showOverlayByDefault",
      DEFAULTS.showOverlayByDefault,
    ),
    fitMode,
    containerWidth:
      localStorage.getItem("containerWidth") ?? DEFAULTS.containerWidth,
    markersVisible: readBool("markersVisible", DEFAULTS.markersVisible),
    preloadCount:
      Number(localStorage.getItem("preloadCount")) || DEFAULTS.preloadCount,
    autoNextPageInterval:
      Number(localStorage.getItem("AutoNextPageInterval")) ||
      DEFAULTS.autoNextPageInterval,
    infiniteScroll: readBool("infiniteScroll", DEFAULTS.infiniteScroll),
    autoInfiniteScrollNarrow: readBool(
      "autoInfiniteScrollNarrow",
      DEFAULTS.autoInfiniteScrollNarrow,
    ),
    jScrollUnit:
      localStorage.getItem("jScrollUnit") === J_SCROLL_UNIT.PX
        ? J_SCROLL_UNIT.PX
        : DEFAULTS.jScrollUnit,
    jScrollAmount:
      Number(localStorage.getItem("jScrollAmount")) || DEFAULTS.jScrollAmount,
    kBehavior: (() => {
      const raw = localStorage.getItem("kBehavior");
      return (Object.values(K_BEHAVIOR) as string[]).includes(raw ?? "")
        ? (raw as KBehavior)
        : DEFAULTS.kBehavior;
    })(),
    keyRepeat: (() => {
      const raw = localStorage.getItem("keyRepeat");
      return (Object.values(KEY_REPEAT) as string[]).includes(raw ?? "")
        ? (raw as KeyRepeat)
        : DEFAULTS.keyRepeat;
    })(),
    clickAction: (() => {
      const raw = localStorage.getItem("clickAction");
      return (Object.values(CLICK_ACTION) as string[]).includes(raw ?? "")
        ? (raw as ClickAction)
        : DEFAULTS.clickAction;
    })(),
    bookmarkKind:
      localStorage.getItem("bookmarkKind") === BOOKMARK_KIND.QUICK
        ? BOOKMARK_KIND.QUICK
        : DEFAULTS.bookmarkKind,
  };
}

function writeToLocalStorage(partial: Partial<ReaderSettings>) {
  if (partial.hideHeader !== undefined)
    localStorage.setItem("hideHeader", String(partial.hideHeader));
  if (partial.mangaMode !== undefined)
    localStorage.setItem("mangaMode", String(partial.mangaMode));
  if (partial.doublePageMode !== undefined) {
    localStorage.setItem("doublePageMode", String(partial.doublePageMode));
  }
  if (partial.ignoreProgress !== undefined) {
    localStorage.setItem("ignoreProgress", String(partial.ignoreProgress));
  }
  if (partial.showOverlayByDefault !== undefined) {
    localStorage.setItem(
      "showOverlayByDefault",
      String(partial.showOverlayByDefault),
    );
  }
  if (partial.fitMode !== undefined) {
    if (partial.fitMode === FIT_MODE.CONTAINER) {
      localStorage.removeItem("fitMode");
    } else {
      localStorage.setItem("fitMode", partial.fitMode);
    }
  }
  if (partial.containerWidth !== undefined) {
    localStorage.setItem("containerWidth", partial.containerWidth);
  }
  if (partial.markersVisible !== undefined) {
    localStorage.setItem("markersVisible", String(partial.markersVisible));
  }
  if (partial.preloadCount !== undefined) {
    localStorage.setItem("preloadCount", String(partial.preloadCount));
  }
  if (partial.autoNextPageInterval !== undefined) {
    localStorage.setItem(
      "AutoNextPageInterval",
      String(partial.autoNextPageInterval),
    );
  }
  if (partial.infiniteScroll !== undefined) {
    localStorage.setItem("infiniteScroll", String(partial.infiniteScroll));
  }
  if (partial.autoInfiniteScrollNarrow !== undefined) {
    localStorage.setItem(
      "autoInfiniteScrollNarrow",
      String(partial.autoInfiniteScrollNarrow),
    );
  }
  if (partial.jScrollUnit !== undefined) {
    localStorage.setItem("jScrollUnit", partial.jScrollUnit);
  }
  if (partial.jScrollAmount !== undefined) {
    localStorage.setItem("jScrollAmount", String(partial.jScrollAmount));
  }
  if (partial.kBehavior !== undefined) {
    localStorage.setItem("kBehavior", partial.kBehavior);
  }
  if (partial.clickAction !== undefined) {
    localStorage.setItem("clickAction", partial.clickAction);
  }
  if (partial.keyRepeat !== undefined) {
    localStorage.setItem("keyRepeat", partial.keyRepeat);
  }
  if (partial.bookmarkKind !== undefined) {
    localStorage.setItem("bookmarkKind", partial.bookmarkKind);
  }
}

export function useReaderSettings(): [
  ReaderSettings,
  (partial: Partial<ReaderSettings>) => void,
] {
  const [settings, setSettings] =
    useState<ReaderSettings>(readFromLocalStorage);

  function update(partial: Partial<ReaderSettings>) {
    writeToLocalStorage(partial);
    setSettings((prev) => ({ ...prev, ...partial }));
  }

  return [settings, update];
}

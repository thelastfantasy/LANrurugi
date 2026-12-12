/** The key a Ctrl shortcut uses on this device — ⌘ on Apple devices, Ctrl elsewhere — decided once
 *  when this module loads and shared by every use. Exported for text that cannot hold a component
 *  (a toast, an interpolated translation). */
export const MOD_KEY = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl";

/** Just the key's name, e.g. `<Key><ModKey /></Key>`. Only for shortcuts whose handler accepts
 *  either key (`ctrlKey || metaKey`). */
export function ModKey() {
  return <>{MOD_KEY}</>;
}

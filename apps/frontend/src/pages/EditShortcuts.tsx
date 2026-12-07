import { useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { Keycap as Key } from "@/components/common-ui/Display/Keycap"
import { listenShortcutKeys } from "@/hooks/useShortcutKeys"

function editable(target: EventTarget | null) {
  const el = target as HTMLElement | null
  return (
    !!el &&
    (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable)
  )
}

/** The archive and tankoubon edit pages' keys: Ctrl/⌘+S saves (also while typing in a field, in
 *  place of the browser's "save page"), `?` toggles the shortcut sheet outside a field, Esc closes
 *  it. Returns whether the sheet is open and how to close it. */
export function useEditShortcuts(onSave: () => void) {
  const [sheetOpen, setSheetOpen] = useState(false)
  const save = useRef(onSave)
  save.current = onSave

  useEffect(() => {
    // The physical S key, so an IME or a non-Latin layout still saves; a held key saves once.
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.code !== "KeyS" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return
      e.preventDefault()
      if (!e.repeat) save.current()
    }
    window.addEventListener("keydown", onKeyDown, true)
    return () => window.removeEventListener("keydown", onKeyDown, true)
  }, [])

  useEffect(
    () =>
      listenShortcutKeys(window, (e) => {
        if (e.type !== "keydown" || editable(e.target)) return
        if (e.key === "?") {
          e.preventDefault()
          setSheetOpen((open) => !open)
        } else if (e.key === "Escape") {
          setSheetOpen(false)
        }
      }),
    [],
  )

  return { sheetOpen, closeSheet: () => setSheetOpen(false) }
}

/** The edit pages' shortcut sheet, in the library's and reader's OSD style. */
export function EditShortcutsOverlay({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation()
  const mac = /Mac|iPhone|iPad/.test(navigator.platform)
  const mod = mac ? "⌘" : "Ctrl"
  return (
    <>
      <div className="shortcut-sheet-shade" onClick={onClose} aria-hidden="true" />
      <div
        className="shortcut-sheet"
        role="dialog"
        aria-modal="true"
        aria-label={t("edit.shortcutsTitle") ?? undefined}
        data-shortcut-sheet
      >
        <h4 className="shortcut-sheet-title">{t("edit.shortcutsTitle")}</h4>
        <div className="reader-help-sections">
          <section className="reader-help-section">
            <h5 className="reader-help-section-title">{t("edit.shortcutsPage")}</h5>
            <ul className="reader-help-list">
              <li>
                <span className="reader-help-keys">
                  <Key>{mod}</Key>
                  <Key>S</Key>
                </span>
                <span>{t("edit.shortcutsSave")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>?</Key>
                </span>
                <span>{t("edit.shortcutsToggleHelp")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>Esc</Key>
                </span>
                <span>{t("edit.shortcutsCloseHelp")}</span>
              </li>
            </ul>
          </section>
          <section className="reader-help-section">
            <h5 className="reader-help-section-title">{t("edit.shortcutsTags")}</h5>
            <ul className="reader-help-list">
              <li>
                <span className="reader-help-keys">
                  <Key>Enter</Key>
                  <Key>,</Key>
                </span>
                <span>{t("edit.shortcutsAddTag")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>Backspace</Key>
                </span>
                <span>{t("edit.shortcutsRemoveLastTag")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>↑</Key>
                  <Key>↓</Key>
                </span>
                <span>{t("edit.shortcutsMoveSuggestions")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>{mod}</Key>
                  <Key>Z</Key>
                </span>
                <span>{t("edit.shortcutsUndo")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>{mod}</Key>
                  <Key>Y</Key>
                </span>
                <span>{t("edit.shortcutsRedo")}</span>
              </li>
            </ul>
          </section>
        </div>
      </div>
    </>
  )
}

import { useTranslation } from "react-i18next";

import { Keycap as Key } from "@/components/common-ui/Display/Keycap";
import { ModKey } from "@/components/common-ui/Display/ModKey";

/** The keys selection mode adds, shown by `?` while it is on (the library's own sheet otherwise). */
export function SelectionShortcutsOverlay({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();

  return (
    <>
      <div className="shortcut-sheet-shade" onClick={onClose} aria-hidden="true" />
      <div
        className="shortcut-sheet"
        role="dialog"
        aria-modal="true"
        aria-label={t("library.selectionShortcutsTitle") ?? undefined}
        data-shortcut-sheet
      >
        <h4 className="shortcut-sheet-title">{t("library.selectionShortcutsTitle")}</h4>
        <div className="reader-help-sections">
          <section className="reader-help-section">
            <h5 className="reader-help-section-title">{t("library.selectionShortcutsPick")}</h5>
            <ul className="reader-help-list">
              <li>
                <span className="reader-help-keys">
                  <Key>Shift</Key>+{t("library.selectionShortcutsClick")}
                </span>
                <span>{t("library.selectionShortcutsRange")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key><ModKey /></Key>
                  <Key>A</Key>
                </span>
                <span>{t("library.selectionShortcutsSelectPage")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key><ModKey /></Key>
                  <Key>A</Key>×2
                </span>
                <span>{t("library.selectionShortcutsSelectAll")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>*</Key>
                </span>
                <span>{t("library.selectionShortcutsInvert")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key><ModKey /></Key>
                  <Key>-</Key>
                </span>
                <span>{t("library.selectionShortcutsClear")}</span>
              </li>
            </ul>
          </section>

          <section className="reader-help-section">
            <h5 className="reader-help-section-title">{t("library.selectionShortcutsMarquee")}</h5>
            <ul className="reader-help-list">
              <li className="reader-help-plain">{t("library.selectionShortcutsDragAdd")}</li>
              <li>
                <span className="reader-help-keys">
                  <Key><ModKey /></Key>+{t("library.selectionShortcutsDrag")}
                </span>
                <span>{t("library.selectionShortcutsDragRemove")}</span>
              </li>
            </ul>
          </section>

          <section className="reader-help-section">
            <h5 className="reader-help-section-title">{t("library.shortcutsOther")}</h5>
            <ul className="reader-help-list">
              <li>
                <span className="reader-help-keys">
                  <Key>Esc</Key>
                </span>
                <span>{t("library.shortcutsExitSelection")}</span>
              </li>
              <li>
                <span className="reader-help-keys">
                  <Key>?</Key>
                </span>
                <span>{t("library.shortcutsToggleHelp")}</span>
              </li>
              <li className="reader-help-plain">{t("library.selectionShortcutsNote")}</li>
            </ul>
          </section>
        </div>
      </div>
    </>
  );
}

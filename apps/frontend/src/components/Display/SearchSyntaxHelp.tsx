import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"

import { NAMESPACE_ALIASES } from "@/lib/namespaceAliases"
import { FONT_SIZE_SM } from "@/theme"

/** Inline `<code>`-styled span for a literal search-syntax example (`pages:>100`, `-tag`, …). */
function SyntaxExample({ children }: { children: ReactNode }) {
  return (
    <code
      style={{
        fontFamily: "monospace",
        fontSize: FONT_SIZE_SM,
        background: "rgba(128, 128, 128, 0.18)",
        borderRadius: 3,
        padding: "1px 5px",
      }}
    >
      {children}
    </code>
  )
}

/** Full search-syntax reference, shared wherever this app claims "same syntax as the main search
 * bar" (e.g. the new-category dialog). */
export function SearchSyntaxHelp() {
  const { t } = useTranslation()
  return (
    <div>
      <div style={{ fontWeight: 700, marginBottom: 8 }}>{t("library.searchSyntaxHelp")}</div>
      {/* `lrr.css` sets `li { list-style: none }`, so each `<li>` re-asserts `disc` itself. */}
      <ul style={{ margin: 0, paddingLeft: 18 }}>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>{t("library.searchSyntaxAndSeparator")}</li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxOr")} <SyntaxExample>a | b</SyntaxExample>,{" "}
          <SyntaxExample>(a b) | c</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxNegation")} <SyntaxExample>-tag</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxExactMatch")} <SyntaxExample>&quot;tag&quot;</SyntaxExample> / <SyntaxExample>tag$</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxTitlePhrase")} <SyntaxExample>&quot;two words&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>{t("library.searchSyntaxSpaceNeedsQuotes")}</li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxQuoteExactCombo")} <SyntaxExample>&quot;tag with spaces&quot;$</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxMultiTagExample")}{" "}
          <SyntaxExample>
            female:&quot;huge breasts&quot; female:milf
          </SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxNamespaceAliases")} <SyntaxExample>f:milf</SyntaxExample>
          <div style={{ display: "grid", gridTemplateColumns: "auto auto", gap: "2px 16px", marginTop: 4, justifyContent: "start" }}>
            {NAMESPACE_ALIASES.map(([alias, full]) => (
              <span key={alias}>
                <SyntaxExample>{alias}:</SyntaxExample> = {full}:
              </span>
            ))}
          </div>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxEscapedQuote")}{" "}
          <SyntaxExample>artist:&quot;foo\&quot;bar&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxTitleField")} <SyntaxExample>title:tari</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxWorkField")} <SyntaxExample>work:maiden</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxFieldScope")} <SyntaxExample>work:fate zero</SyntaxExample>,{" "}
          <SyntaxExample>work:&quot;fate zero&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxAttributes")} <SyntaxExample>is:new</SyntaxExample>,{" "}
          <SyntaxExample>is:reading</SyntaxExample>, <SyntaxExample>is:inprogress</SyntaxExample>,{" "}
          <SyntaxExample>is:completed</SyntaxExample>,{" "}
          <SyntaxExample>has:patch</SyntaxExample>, <SyntaxExample>has:chapters</SyntaxExample>,{" "}
          <SyntaxExample>is:archive</SyntaxExample>, <SyntaxExample>is:tankoubon</SyntaxExample>,{" "}
          <SyntaxExample>in:tank</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxOrigin")} <SyntaxExample>origin:upload</SyntaxExample>,{" "}
          <SyntaxExample>origin:download,subscription</SyntaxExample>, <SyntaxExample>-origin:scan</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxBookmarkName")}{" "}
          <SyntaxExample>bookmark:&quot;chapter one&quot;</SyntaxExample>,{" "}
          <SyntaxExample>bookmark:&quot;(intro | prologue) -draft&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxStampText")} <SyntaxExample>stamp:&quot;plot twist | reveal&quot;</SyntaxExample>,{" "}
          <SyntaxExample>has:stamp</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxMarkText")} <SyntaxExample>mark:&quot;chapter one&quot;</SyntaxExample>,{" "}
          <SyntaxExample>-mark:&quot;draft&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxPhrase")}{" "}
          <SyntaxExample>phrase:&quot;tari tari&quot;</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxCategory")} <SyntaxExample>category:cosplay</SyntaxExample>,{" "}
          <SyntaxExample>category:SET_1784896712</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxSizeRead")} <SyntaxExample>size:&gt;=100M</SyntaxExample>,{" "}
          <SyntaxExample>read:&gt;=80%</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxProgressBand")} <SyntaxExample>read:40-50</SyntaxExample>,{" "}
          <SyntaxExample>progress:0-25</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>{t("library.searchSyntaxWildcard")}</li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxDateAdded")} <SyntaxExample>date_added:2026-08-20</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxDateNamespaces")} <SyntaxExample>timestamp:2026-08-20</SyntaxExample>,{" "}
          <SyntaxExample>time:&gt;=2026-08-01</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxDateTime")} <SyntaxExample>timestamp:2026-08-20T14:30</SyntaxExample>,{" "}
          <SyntaxExample>time:&gt;=2026-08-20T14:30:05</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {/* One example per operator: `>` `>=` `<` `<=` and `=` all work for `pages:` and `read:`. */}
          {t("library.searchSyntaxNumericCompare")} <SyntaxExample>pages:&gt;=100</SyntaxExample>,{" "}
          <SyntaxExample>pages:&lt;=300</SyntaxExample>, <SyntaxExample>pages:=24</SyntaxExample>,{" "}
          <SyntaxExample>read:&lt;5</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc", marginBottom: 6 }}>
          {t("library.searchSyntaxRelevance")} <SyntaxExample>sortby=relevance</SyntaxExample>
        </li>
        <li style={{ listStyleType: "disc" }}>
          {t("library.searchSyntaxRating")} <SyntaxExample>rating:&gt;=4</SyntaxExample>, <SyntaxExample>rating:&lt;3</SyntaxExample>, <SyntaxExample>rating:=5</SyntaxExample>
        </li>
      </ul>
    </div>
  )
}

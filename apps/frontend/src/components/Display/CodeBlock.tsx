import { lazy, Suspense } from "react"

import { FONT_SIZE_SM } from "@/theme"

const HighlightedCode = lazy(() => import("./HighlightedCode"))

/** A syntax-highlighted code block; plain text until the highlighter has loaded. */
export function CodeBlock({ code, language = "json" }: { code: string; language?: string }) {
  return (
    <Suspense
      fallback={
        <pre
          style={{
            margin: 0,
            textAlign: "left",
            padding: "8px 12px",
            fontSize: FONT_SIZE_SM,
            lineHeight: 1.4,
            overflow: "auto",
            maxWidth: "100%",
          }}
        >
          {code}
        </pre>
      }
    >
      <HighlightedCode code={code} language={language} />
    </Suspense>
  )
}

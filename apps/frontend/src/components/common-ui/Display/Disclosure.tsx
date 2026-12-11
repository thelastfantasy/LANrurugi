import { Collapsible } from "@base-ui/react/collapsible"
import type { ReactNode } from "react"

/** A one-line summary that opens its details below it, for a short list of items whose details are
 *  rarely needed. `actions` sit at the right of the line and keep their own clicks; the rest of the
 *  line is the toggle, so `summary` must not hold links or buttons. For table rows use
 *  `AccordionRow`; for a settings panel, `CollapsibleSection`. */
export function Disclosure({
  summary,
  actions,
  children,
  defaultOpen = false,
}: {
  summary: ReactNode
  actions?: ReactNode
  children: ReactNode
  defaultOpen?: boolean
}) {
  return (
    <Collapsible.Root defaultOpen={defaultOpen}>
      <div className="flex min-w-0 items-center gap-2">
        <Collapsible.Trigger className="group flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 border-0 bg-transparent p-0 text-left text-inherit [font:inherit]">
          <i
            className="fa fa-fw fa-caret-right flex-none transition-transform duration-150 group-data-[panel-open]:rotate-90"
            aria-hidden="true"
          ></i>
          {summary}
        </Collapsible.Trigger>
        {actions && <div className="flex-none">{actions}</div>}
      </div>
      <Collapsible.Panel className="pt-1.5 pb-1 pl-[1.75em]">{children}</Collapsible.Panel>
    </Collapsible.Root>
  )
}

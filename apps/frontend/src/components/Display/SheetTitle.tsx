import { useFullTitle } from "@/hooks/useFullTitle";
import { useMenuPalette } from "@/hooks/useMenuPalette";

/** Selects all of `el` on a tap, but leaves a selection the user is already adjusting inside it
 *  alone, so its handles can narrow it to part of the title. */
function selectAllUnlessSelecting(el: HTMLElement) {
  const selection = window.getSelection();
  if (selection && !selection.isCollapsed && el.contains(selection.anchorNode)) return;
  selection?.selectAllChildren(el);
}

/** The sheet's title, two lines at most. A tap selects all of it for copying into a search, like
 *  the id below; when two lines cut it off, the same tap also lays the whole title over what is
 *  below it — out of flow, so the sheet keeps its height — until focus moves elsewhere. */
export function SheetTitle({ title }: { title: string }) {
  const palette = useMenuPalette();
  const { titleRef, overlay, open, hide } = useFullTitle<HTMLDivElement>();
  const expanded = overlay !== null;
  const textStyle = { fontSize: 15, fontWeight: 600, cursor: "text" } as const;
  return (
    <div className="relative">
      <div
        ref={titleRef}
        className="line-clamp-2 break-words select-text"
        style={{ ...textStyle, visibility: expanded ? "hidden" : undefined }}
        onClick={(e) => {
          const el = e.currentTarget;
          if (!open(el)) selectAllUnlessSelecting(el);
        }}
      >
        {title}
      </div>
      {expanded && (
        <div
          ref={(el) => {
            if (!el || el.contains(document.activeElement)) return;
            el.focus({ preventScroll: true });
            window.getSelection()?.selectAllChildren(el);
          }}
          tabIndex={-1}
          className="absolute inset-x-0 top-0 break-words select-text outline-none"
          style={{
            ...textStyle,
            zIndex: 1,
            background: palette.bg,
            paddingBottom: 6,
          }}
          onBlur={hide}
          onClick={(e) => selectAllUnlessSelecting(e.currentTarget)}
        >
          {title}
        </div>
      )}
    </div>
  );
}

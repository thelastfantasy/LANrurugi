import { useQuery, useQueryClient } from "@tanstack/react-query";

import { fetchJson } from "@/api/client";
import type { ArchiveFilesResponse, TankoubonMetadata } from "@/api/types";
import { PagePeekPopover } from "@/components/Display/PagePeekPopover";
import { useHoverPeek } from "@/hooks/useHoverPeek";
import { isTankoubonId } from "@/lib/utils/isTankoubonId";

/** The physical key, so the number row and the numpad both work, NumLock on or off. With a modifier
 *  held it is another key's shortcut (Shift+8 is `*`, selection mode's invert), not a page. */
function digitOf(e: KeyboardEvent): string | null {
  if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) return null;
  return /^(?:Digit|Numpad)([1-9])$/.exec(e.code)?.[1] ?? /^[1-9]$/.exec(e.key)?.[0] ?? null;
}

/**
 * PC only: with the mouse over a library card or compact-table row (`data-page-peek`), a digit 1–9
 * shows that page in a small popover beside the cursor. A Tankoubon counts its pages across its
 * members in order.
 */
export function PagePeek() {
  const { peek } = useHoverPeek("data-page-peek", digitOf);
  return peek ? <LibraryPagePeek key={`${peek.target}:${peek.key}`} id={peek.target} page={Number(peek.key)} x={peek.x} y={peek.y} /> : null;
}

/** The page's image URL and the archive's page count, walking a Tankoubon's members in order. */
function usePeekPage(id: string, page: number) {
  const queryClient = useQueryClient();
  const files = (archiveId: string) =>
    queryClient.fetchQuery({
      queryKey: ["archive-pages", archiveId],
      queryFn: () => fetchJson<ArchiveFilesResponse>(`/archives/${archiveId}/files`),
    });
  return useQuery({
    queryKey: ["page-peek", id, page],
    queryFn: async (): Promise<{ url: string | null; total: number | null }> => {
      if (!isTankoubonId(id)) {
        const { pages } = await files(id);
        return { url: pages[page - 1]?.url ?? null, total: pages.length };
      }
      const tank = await fetchJson<TankoubonMetadata>(`/tankoubons/${id}`);
      let seen = 0;
      for (const member of tank.archives) {
        const { pages } = await files(member);
        if (page <= seen + pages.length) return { url: pages[page - seen - 1].url, total: null };
        seen += pages.length;
      }
      return { url: null, total: seen };
    },
    staleTime: 60_000,
  });
}

function LibraryPagePeek({ id, page, x, y }: { id: string; page: number; x: number; y: number }) {
  const result = usePeekPage(id, page);
  return (
    <PagePeekPopover
      x={x}
      y={y}
      page={page}
      url={result.data ? result.data.url : undefined}
      total={result.data?.total}
      error={result.isError}
    />
  );
}

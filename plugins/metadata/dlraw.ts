// DLRAW.to metadata (039): a work page's title, author and tags. Declares `queue_preview`, so a
// pasted work page shows its title in the download queue at once. For an archive it reads the
// `source:` tag a hand-off wrote (`<page>#<key>`).
//
// The page reading is small and repeated here: a plugin may read only its own file, so it cannot
// import `download/dlraw.ts`.

const HOSTS = ["dlraw.to", "ww1.dlraw.to", "dlraw.tv", "ww1.dlraw.tv", "dlraw.ac", "dl-raw.ac", "dlraw.net"];

/** Waits before asking again after a refusal: the site turns reads away for a few seconds at a
 * time, so the retries spread over about 17 seconds. */
const RETRY_WAITS_MS = [2000, 5000, 10000];

export function pluginInfo() {
  return {
    namespace: "dlrawmeta",
    type: "metadata" as const,
    parameters: [],
    declared_permissions: { net: HOSTS, read: false, write: false },
    name: "DLRAW.to",
    author: "thelastfantasy",
    description: "Title, author and tags from a DLRAW.to work page.",
    version: "1.0",
    oneshot_arg: "DLRAW.to work page URL",
    url_pattern: "dl-?raw\\.[a-z]+/",
    domain_match: ["dlraw.to", "dlraw.tv", "dlraw.ac", "dl-raw.ac", "dlraw.net"],
    capabilities: ["queue_preview"],
  };
}

function decodeEntities(text: string): string {
  return text
    .replace(/&#0*39;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&")
    .trim();
}

/** Same as `download/dlraw.ts`'s `workTitle`. */
export function workTitle(heading: string): string {
  return decodeEntities(heading)
    .replace(/\s*\[[^\]]*\]\s*$/, "")
    .replace(/\s*第[0-9０-９\-~～]+巻.*$/, "")
    .replace(/\s+raw\b.*$/i, "")
    .trim();
}

/** Title and comma-separated tags from a work page: `artist:` from its author links, plain tags
 * from its tag links (the site's own "<title> raw/zip/rar" tags left out). */
export function describePage(html: string): { title: string; tags: string } {
  const heading = /<h1[^>]*>([\s\S]*?)<\/h1>/i.exec(html)?.[1]?.replace(/<[^>]+>/g, "") ?? "";
  const tags: string[] = [];
  const add = (tag: string) => {
    if (tag && !tags.includes(tag)) tags.push(tag);
  };
  for (const m of html.matchAll(/href="[^"]*\/author\/[^"]*"[^>]*>([^<]+)</gi)) {
    add(`artist:${decodeEntities(m[1])}`);
  }
  for (const m of html.matchAll(/href="[^"]*\/tag\/[^"]*"[^>]*>([^<]+)</gi)) {
    const tag = decodeEntities(m[1]);
    if (!/\s(raw|zip|rar)$/i.test(tag)) add(tag.toLowerCase());
  }
  return { title: workTitle(heading), tags: tags.join(", ") };
}

/** The work page this call is about: the pasted URL, else the archive's DLRAW `source:` tag. */
export function workPageOf(args: { url?: string; arg?: string; existing_tags?: string }): string | null {
  const candidates = [args.url, args.arg];
  for (const tag of (args.existing_tags ?? "").split(",")) {
    const source = /^\s*source:(.+)$/.exec(tag)?.[1]?.trim();
    if (source) candidates.push(/^https?:\/\//.test(source) ? source : `https://${source}`);
  }
  for (const candidate of candidates) {
    if (!candidate || !/dl-?raw\.[a-z]+\//i.test(candidate)) continue;
    try {
      const parsed = new URL(candidate);
      parsed.hash = "";
      return parsed.href;
    } catch {
      continue;
    }
  }
  return null;
}

export async function execMetadata(hostArgs: { url?: string; arg?: string; existing_tags?: string }) {
  const page = workPageOf(hostArgs);
  if (!page) {
    throw new PluginSkipException("Not a DLRAW.to work page");
  }
  let response = await fetch(page);
  // A refusal (a 400) passes after a few seconds.
  for (const wait of RETRY_WAITS_MS) {
    if (response.ok || response.status === 404) break;
    await new Promise((resolve) => setTimeout(resolve, wait));
    response = await fetch(page);
  }
  if (!response.ok) {
    throw new PluginErrorException("Could not read the DLRAW page", { status: response.status });
  }
  return describePage(await response.text());
}

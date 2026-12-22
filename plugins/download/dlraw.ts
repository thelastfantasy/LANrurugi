// DLRAW (raw manga aggregator) downloads (039). A work page lists the work's files — one volume,
// several volumes, or a re-upload of one — each on several file hosts. This plugin never downloads:
// it offers the files as `options`, then hands the chosen links to whichever download plugin
// handles each host. The site moves between domains, hence the loose pattern.

const HOSTS = ["dlraw.to", "ww1.dlraw.to", "dlraw.tv", "ww1.dlraw.tv", "dlraw.ac", "dl-raw.ac", "dlraw.net"];

/** Hosts the pages link to, best first: the default order of the settings page. The sample link is
 * only what tells the host which plugin handles each one. */
export const SOURCES = [
  { id: "rapidgator", name: "Rapidgator", sample_url: "https://rapidgator.net/file/00000000000000000000000000000000" },
  { id: "katfile", name: "Katfile", sample_url: "https://katfile.co/0/" },
  { id: "turbobit", name: "Turbobit", sample_url: "https://turbobit.net/0.html" },
  { id: "frdl", name: "Fikper/FRDL", sample_url: "https://frdl.io/0/" },
  { id: "dailyuploads", name: "DailyUploads", sample_url: "https://dailyuploads.net/0" },
  { id: "uploady", name: "Uploady", sample_url: "https://uploady.io/0" },
];

/** Waits before asking again after a refusal: the site turns reads away for a few seconds at a
 * time, so the retries spread over about 17 seconds. */
const RETRY_WAITS_MS = [2000, 5000, 10000];

export function pluginInfo() {
  return {
    namespace: "dlrawdl",
    type: "download" as const,
    parameters: [],
    declared_permissions: { net: HOSTS, read: false, write: false },
    name: "DLRAW.to",
    author: "thelastfantasy",
    description:
      "Lists a DLRAW work's volumes and file hosts to choose from, and hands the chosen links to the file hosts' own download plugins.",
    version: "1.0",
    url_pattern: "dl-?raw\\.[a-z]+/",
    domain_match: HOSTS,
  };
}

export function pluginOptions() {
  return {
    domain_rules: [{ pattern: "*.dlraw.tv", max_concurrent: 2, description: "Limit page reads on DLRAW" }],
    handoff: { sources: SOURCES },
  };
}

/** One file row of a work page. */
export interface WorkFile {
  key: string;
  label: string;
  volumes?: { from: number; to: number };
  variant: boolean;
  /** Link per source id. */
  links: Record<string, string>;
}

export interface WorkPage {
  title: string;
  files: WorkFile[];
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

/** Source id for a host: its name without the domain ending (`rapidgator.net` → `rapidgator`). */
export function sourceId(host: string): string {
  const bare = host.replace(/^www\./, "");
  return bare.split(".")[0] ?? bare;
}

/** The work title without the site's decorations: `超人X raw 第01-18巻 [Chojin X vol 01-18]` → `超人X`. */
export function workTitle(heading: string): string {
  return decodeEntities(heading)
    .replace(/\s*\[[^\]]*\]\s*$/, "")
    .replace(/\s*第[0-9０-９\-~～]+巻.*$/, "")
    .replace(/\s+raw\b.*$/i, "")
    .trim();
}

/** Key and volumes from a file name: `Chojin_X_v01-02.rar` → `v01-02`, 1–2; `v08A` → a variant. */
export function fileKey(name: string): { key: string; volumes?: { from: number; to: number }; lettered: boolean } {
  const stem = name.replace(/\.(rar|zip|7z|cbz|cbr|cb7|pdf)$/i, "");
  const found = [...stem.matchAll(/(?:^|[^a-z])v(?:ol)?[ ._]?(\d{1,3})(?:\s*-\s*(\d{1,3}))?([a-z]?)(?![a-z0-9])/gi)].pop();
  if (!found) {
    return { key: stem.toLowerCase().replace(/[^a-z0-9]+/gi, "-"), lettered: false };
  }
  const from = Number(found[1]);
  const to = found[2] ? Number(found[2]) : from;
  const letter = (found[3] ?? "").toLowerCase();
  const pad = (n: number) => String(n).padStart(2, "0");
  return {
    key: `v${pad(from)}${to !== from ? `-${pad(to)}` : ""}${letter}`,
    volumes: { from, to },
    lettered: letter !== "",
  };
}

/** Reads a work page's title and download table. */
export function parseWorkPage(html: string): WorkPage {
  const heading = /<h1[^>]*>([\s\S]*?)<\/h1>/i.exec(html)?.[1]?.replace(/<[^>]+>/g, "") ?? "";
  const title = workTitle(heading);
  const files: WorkFile[] = [];
  const keys = new Set<string>();
  const covered: { from: number; to: number }[] = [];
  const table = /<table[^>]*id="listDL"[\s\S]*?<\/table>/i.exec(html)?.[0] ?? "";
  for (const row of table.split(/<tr\b/i).slice(1)) {
    const name = /<td[^>]*class="title"[^>]*>([\s\S]*?)<\/td>/i.exec(row)?.[1];
    if (!name) continue;
    const label = decodeEntities(name.replace(/<[^>]+>/g, ""));
    const links: Record<string, string> = {};
    for (const span of row.matchAll(/<span[^>]*id="dl-([^"]+)"[^>]*>[\s\S]*?href="([^"]+)"/gi)) {
      const id = sourceId(span[1]);
      if (!links[id]) links[id] = decodeEntities(span[2]);
    }
    if (Object.keys(links).length === 0) continue;
    const parsed = fileKey(label);
    let key = parsed.key;
    let duplicate = false;
    for (let n = 2; keys.has(key); n++) {
      key = `${parsed.key}-${n}`;
      duplicate = true;
    }
    keys.add(key);
    const overlaps = parsed.volumes !== undefined &&
      covered.some((c) => parsed.volumes!.from <= c.to && c.from <= parsed.volumes!.to);
    // A letter (`v08A`) marks a re-upload only when the volume is listed already: `v09A` alone is
    // the only volume 9 there is.
    const variant = duplicate || overlaps;
    if (parsed.volumes && !variant) covered.push(parsed.volumes);
    files.push({ key, label, volumes: parsed.volumes, variant, links });
  }
  return { title, files };
}

/** The work page without a fragment (a subscription asks for `<page>#<key>`). */
function pageUrl(url: string): string {
  const parsed = new URL(url);
  parsed.hash = "";
  return parsed.href;
}

export async function readWorkPage(url: string): Promise<WorkPage> {
  // A refusal (a 400) passes after a few seconds.
  let response = await fetch(pageUrl(url));
  for (const wait of RETRY_WAITS_MS) {
    if (response.ok || response.status === 404) break;
    await new Promise((resolve) => setTimeout(resolve, wait));
    response = await fetch(pageUrl(url));
  }
  if (!response.ok) {
    throw new PluginErrorException("Could not read the DLRAW page", { status: response.status });
  }
  const page = parseWorkPage(await response.text());
  if (page.files.length === 0) {
    throw new PluginErrorException("No downloads found on the DLRAW page", { url });
  }
  return page;
}

/** The `options` answer for a work page. */
export function toOptions(page: WorkPage): HandoffOptions {
  const used = new Set(page.files.flatMap((f) => Object.keys(f.links)));
  const known = SOURCES.filter((s) => used.has(s.id));
  const unknown = [...used]
    .filter((id) => !SOURCES.some((s) => s.id === id))
    .map((id) => {
      const sample = page.files.find((f) => f.links[id])!.links[id];
      return { id, name: id, sample_url: sample };
    });
  return {
    title: page.title,
    sources: [...known, ...unknown],
    items: page.files.map((f) => ({
      key: f.key,
      label: f.label,
      volumes: f.volumes,
      variant: f.variant,
      sources: Object.fromEntries(Object.keys(f.links).map((id) => [id, { parts: 1 }])),
    })),
  };
}

/** The hand-off for the chosen items; an item no longer on the page is left out. */
export function toHandoff(page: WorkPage, selection: { item: string; source: string }[]): HandoffItem[] {
  const items: HandoffItem[] = [];
  for (const choice of selection) {
    const file = page.files.find((f) => f.key === choice.item);
    const url = file?.links[choice.source];
    if (!file || !url) continue;
    items.push({ key: file.key, label: file.label, source: choice.source, parts: [{ url }] });
  }
  return items;
}

export async function execDownload(hostArgs: DownloadHostArgs): Promise<DownloadResultShape> {
  const page = await readWorkPage(hostArgs.url);
  if (hostArgs.selection && hostArgs.selection.length > 0) {
    return { handoff: toHandoff(page, hostArgs.selection) };
  }
  return { options: toOptions(page) };
}

// Tests for `plugins/download/dlraw.ts` and `plugins/discovery/dlraw.ts` (039), on a made-up page
// shaped like a DLRAW work page. Kept outside `plugins/`, where every `.ts` file is loaded as a plugin.
//
// Run: deno test --config plugins/deno.json --allow-read tests/plugins/dlraw_test.ts

import { candidateSource, parseWorkPage as parseInDiscovery } from "../../plugins/discovery/dlraw.ts";
import { fileKey, parseWorkPage, sourceId, toHandoff, toOptions, workTitle } from "../../plugins/download/dlraw.ts";
import { describePage, workPageOf } from "../../plugins/metadata/dlraw.ts";
import { fetchWithRetry } from "../../crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts";

function assertEquals(actual: unknown, expected: unknown, message = "") {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`${message}\n  expected ${e}\n  actual   ${a}`);
}

function row(name: string, hosts: [string, string][]): string {
  const spans = hosts
    .map(([host, href]) => `<span id="dl-${host}"><a target="_blank"\n href="${href}"\n><img src="x.png" />${host}</a></span>`)
    .join("");
  return `<tr>\n<td class="title">${name}</td>\n<td class="btn-download">${spans}</td>\n</tr>`;
}

const PAGE = `<html><h1 itemprop="name">Sample Work raw 第01-05巻 [Sample Work vol 01-05]</h1>
<table id="listDL" class="table"><thead><tr><th>Title</th><th>URL</th></tr></thead><tbody>
${row("Sample Work v01-02.rar", [["katfile.co", "https://katfile.co/a/1.html"], ["rapidgator.net", "https://rapidgator.net/file/aaa/1.html"]])}
${row("Sample Work v03.rar", [["rapidgator.net", "https://rapidgator.net/file/bbb/3.html"]])}
${row("Sample Work v01-03b.rar", [["rapidgator.net", "https://rapidgator.net/file/ccc/b.html"]])}
${row("Sample_Work_v04A.rar", [["turbobit.net", "https://turbobit.net/d.html"]])}
${row("Sample_Work_v03.rar", [["uploady.io", "https://uploady.io/e"]])}
${row("Sample Work Extra.rar", [["newhost.example", "https://newhost.example/f"]])}
${row("Sample Work v05.rar", [])}
</tbody></table></html>`;

Deno.test("titles lose the site's decorations", () => {
  assertEquals(workTitle("Sample Work raw 第01-05巻 [Sample Work vol 01-05]"), "Sample Work");
  assertEquals(workTitle("作品名 第１巻"), "作品名");
});

Deno.test("file names give keys and volume ranges", () => {
  assertEquals(fileKey("Sample Work v01-02.rar"), { key: "v01-02", volumes: { from: 1, to: 2 }, lettered: false });
  assertEquals(fileKey("Sample_Work_v08A.rar"), { key: "v08a", volumes: { from: 8, to: 8 }, lettered: true });
  assertEquals(fileKey("Sample Work vol.12.zip").key, "v12");
  assertEquals(fileKey("Sample Work Extra.rar"), { key: "sample-work-extra", lettered: false });
  assertEquals(sourceId("www.rapidgator.net"), "rapidgator");
});

Deno.test("a work page reads into files, with re-uploads marked", () => {
  const page = parseWorkPage(PAGE);
  assertEquals(page.title, "Sample Work");
  assertEquals(
    page.files.map((f) => [f.key, f.variant]),
    [["v01-02", false], ["v03", false], ["v01-03b", true], ["v04a", false], ["v03-2", true], ["sample-work-extra", false]],
  );
  assertEquals(page.files[0].links, { katfile: "https://katfile.co/a/1.html", rapidgator: "https://rapidgator.net/file/aaa/1.html" });
});

Deno.test("options list known sources first, then any other host found", () => {
  const options = toOptions(parseWorkPage(PAGE));
  assertEquals(
    options.sources.map((s) => s.id),
    ["rapidgator", "katfile", "turbobit", "uploady", "newhost"],
  );
  assertEquals(options.sources[4].sample_url, "https://newhost.example/f");
  assertEquals(options.items[0].sources, { katfile: { parts: 1 }, rapidgator: { parts: 1 } });
});

Deno.test("a selection becomes hand-off items; a vanished item is left out", () => {
  const page = parseWorkPage(PAGE);
  assertEquals(
    toHandoff(page, [{ item: "v03", source: "rapidgator" }, { item: "v09", source: "rapidgator" }, { item: "v03", source: "katfile" }]),
    [{ key: "v03", label: "Sample Work v03.rar", source: "rapidgator", parts: [{ url: "https://rapidgator.net/file/bbb/3.html" }] }],
  );
});

Deno.test("a subscription candidate's source is the page and the key", () => {
  assertEquals(candidateSource("https://ww1.dlraw.tv/x/作品/#old", "v03"), "https://ww1.dlraw.tv/x/%E4%BD%9C%E5%93%81/#v03");
});

Deno.test("the subscription plugin's copy of the page reader reads the same", () => {
  assertEquals(parseInDiscovery(PAGE), parseWorkPage(PAGE));
});


Deno.test("the metadata plugin reads title, author and tags", () => {
  const html = `<h1>Sample Work raw 第01-05巻 [x]</h1>
    <a href="/author/Some+One/">Some One</a>
    <a href="https://ww1.dlraw.tv/tag/time-travel/">Time Travel</a>
    <a href="https://ww1.dlraw.tv/tag/sample-raw/">Sample Work raw</a>`;
  assertEquals(describePage(html), { title: "Sample Work", tags: "artist:Some One, time travel" });
});

Deno.test("the metadata plugin finds the work page from a URL or a source tag", () => {
  assertEquals(workPageOf({ url: "https://ww1.dlraw.tv/x/y/#v05" }), "https://ww1.dlraw.tv/x/y/");
  assertEquals(workPageOf({ existing_tags: "artist:a, source:ww1.dlraw.tv/x/y/#v05" }), "https://ww1.dlraw.tv/x/y/");
  assertEquals(workPageOf({ url: "https://e-hentai.org/g/1/a/" }), null);
});

/** Answers `fetch` with the given statuses in turn, counting the calls. */
function stubStatuses(statuses: number[]): { calls: number } {
  const seen = { calls: 0 };
  globalThis.fetch = (() => {
    const status = statuses[Math.min(seen.calls++, statuses.length - 1)];
    return Promise.resolve(new Response("page", { status }));
  }) as typeof fetch;
  return seen;
}

Deno.test("fetchWithRetry asks again after a refusal and returns the answer that came through", async () => {
  const seen = stubStatuses([400, 400, 200]);
  const response = await fetchWithRetry("https://example.test/", undefined, { waits_ms: [0, 0, 0] });
  assertEquals([response.status, seen.calls], [200, 3]);
});

Deno.test("fetchWithRetry gives up after its waits and never retries a 404", async () => {
  const refused = stubStatuses([400]);
  const last = await fetchWithRetry("https://example.test/", undefined, { waits_ms: [0, 0] });
  assertEquals([last.status, refused.calls], [400, 3]);
  const missing = stubStatuses([404]);
  await fetchWithRetry("https://example.test/", undefined, { waits_ms: [0, 0] });
  assertEquals(missing.calls, 1);
});

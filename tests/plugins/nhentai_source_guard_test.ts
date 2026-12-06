// Tests for `plugins/metadata/nhentai.ts`'s foreign-source guard: an archive that already names
// another site as its origin must not be tagged from nHentai (the title search always finds the
// mirror copy, which is how an e-hentai download ended up claiming two sources).
//
// Run: deno test --config plugins/deno.json --allow-read tests/plugins/

import { foreign_source_host, gallery_id_from_arg } from "../../plugins/metadata/nhentai.ts";

function assertEquals(actual: unknown, expected: unknown, message = "") {
  if (actual !== expected) throw new Error(`${message}\n  expected ${expected}\n  actual   ${actual}`);
}

Deno.test("a source naming another site is reported by its host", () => {
  assertEquals(foreign_source_host("source:e-hentai.org/g/4320983/4501bdc711"), "e-hentai.org");
  assertEquals(
    foreign_source_host("artist:mizuryu kei, source:nhentai.net/g/1, source:e-hentai.org/g/2/ab"),
    "e-hentai.org",
    "the nHentai source is skipped and the next one decides",
  );
});

Deno.test("nHentai's own source is not foreign", () => {
  assertEquals(foreign_source_host("source:nhentai.net/g/695705"), "");
  assertEquals(foreign_source_host("source:www.nhentai.net/g/1"), "");
  assertEquals(foreign_source_host("source:https://nhentai.net/g/1"), "");
});

Deno.test("an archive with no source tag at all is fair game", () => {
  assertEquals(foreign_source_host("artist:foo, female:milf"), "");
  assertEquals(foreign_source_host(""), "");
});

Deno.test("a look-alike host is still another site", () => {
  assertEquals(foreign_source_host("source:notnhentai.net/g/1"), "notnhentai.net");
  assertEquals(foreign_source_host("source:nhentai.net.evil.com/g/1"), "nhentai.net.evil.com");
});

Deno.test("a tag that merely mentions the word is not a source", () => {
  assertEquals(foreign_source_host("other:see source:nhentai.net notes"), "");
});

Deno.test("an nHentai link is read as its gallery id", () => {
  assertEquals(gallery_id_from_arg("https://nhentai.net/g/695705/"), "695705");
  assertEquals(gallery_id_from_arg("nhentai.net/g/695705"), "695705");
  assertEquals(gallery_id_from_arg("  https://ja.nhentai.net/g/1  "), "1");
});

// e-hentai's own gallery URLs share the `/g/<id>` shape, so the number in one of them means a
// different work here; refusing is the only answer that cannot attach someone else's tags.
Deno.test("another site's gallery link is refused, not read as an id", () => {
  let rejected = gallery_id_from_arg("https://e-hentai.org/g/4320983/4501bdc711/");
  assertEquals(typeof rejected, "object");
  assertEquals(
    (rejected as { error: string })["error"].includes("not an nHentai gallery URL"),
    true,
  );
  assertEquals(typeof gallery_id_from_arg("https://exhentai.org/g/1/aaa/"), "object");
});

Deno.test("a non-link argument is left to the other branches", () => {
  assertEquals(gallery_id_from_arg(""), null);
  assertEquals(gallery_id_from_arg("695705"), null);
  assertEquals(gallery_id_from_arg("search by title"), null);
});

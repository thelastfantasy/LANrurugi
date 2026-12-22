// Tests for `plugins/login/rapidgator.ts` and `plugins/download/rapidgator.ts` (039). Kept outside
// `plugins/`, where every `.ts` file is loaded as a plugin.
//
// Run: deno test --config plugins/deno.json --allow-read tests/plugins/rapidgator_test.ts

import { PluginErrorException } from "../../crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts";
import { execDownload, fileId, interpret } from "../../plugins/download/rapidgator.ts";
import { describeUser, execLogin, formatBytes, testLogin } from "../../plugins/login/rapidgator.ts";

(globalThis as Record<string, unknown>).PluginErrorException = PluginErrorException;

function assertEquals(actual: unknown, expected: unknown, message = "") {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`${message}\n  expected ${e}\n  actual   ${a}`);
}

/** Answers every `fetch` with `body`, recording the URLs asked for. */
function stubFetch(body: unknown): string[] {
  const asked: string[] = [];
  globalThis.fetch = ((input: string | URL) => {
    asked.push(String(input));
    return Promise.resolve(new Response(JSON.stringify(body)));
  }) as typeof fetch;
  return asked;
}

const ID = "692644f1bbff9177f08413676965bd7e";

Deno.test("fileId reads both link forms", () => {
  assertEquals(fileId(`https://rapidgator.net/file/${ID}/Some_File.rar.html`), ID);
  assertEquals(fileId(`https://rg.to/file/${ID.toUpperCase()}`), ID);
  assertEquals(fileId("https://rapidgator.net/folder/123/x.html"), null);
});

Deno.test("a download address comes back as one download", () => {
  const result = interpret(
    { response: { download_url: "https://pr3.rapidgator.net/?r=download", delay: 0 }, status: 200, details: null },
    "u",
  );
  assertEquals(result, { downloads: [{ url: "https://pr3.rapidgator.net/?r=download" }] });
});

Deno.test("a wait means a free account", () => {
  const result = interpret({ response: { download_url: "x", delay: 30 }, status: 200, details: null }, "u");
  assertEquals(result.error?.error_code, "Rapidgator premium account required");
  assertEquals(result.error?.settings, "login");
});

Deno.test("an expired session asks for a fresh login", () => {
  const result = interpret({ response: null, status: 401, details: "Error: Session not exist" }, "u");
  assertEquals(result.error?.relogin, true);
});

Deno.test("a missing file says so", () => {
  const result = interpret({ response: null, status: 404, details: "Error: File not found" }, "u");
  assertEquals(result.error?.error_code, "File not found on Rapidgator");
});

Deno.test("no token means the account is not set up", async () => {
  const result = await execDownload({ url: `https://rapidgator.net/file/${ID}/a.rar.html`, customargs: [] });
  assertEquals(result.error, { error_code: "Rapidgator account is not set up", settings: "login" });
});

Deno.test("a free account is turned down before asking the site", async () => {
  const asked = stubFetch({});
  const result = await execDownload({
    url: `https://rapidgator.net/file/${ID}/a.rar.html`,
    customargs: [],
    user_agent_headers: { "x-lrr-rapidgator-token": "t", "x-lrr-rapidgator-premium": "0" },
  });
  assertEquals(result.error?.error_code, "Rapidgator premium account required");
  assertEquals(asked.length, 0);
});

Deno.test("a premium token is traded for the real address", async () => {
  const asked = stubFetch({ response: { download_url: "https://pr1.rapidgator.net/d", delay: 0 }, status: 200, details: null });
  const result = await execDownload({
    url: `https://rapidgator.net/file/${ID}/a.rar.html`,
    customargs: [],
    user_agent_headers: { "x-lrr-rapidgator-token": "tok", "x-lrr-rapidgator-premium": "1" },
  });
  assertEquals(result, { downloads: [{ url: "https://pr1.rapidgator.net/d" }] });
  assertEquals(asked, [`https://rapidgator.net/api/v2/file/download?file_id=${ID}&token=tok`]);
});

Deno.test("login hands the token on as headers", async () => {
  stubFetch({ response: { token: "abc", user: { is_premium: true } }, status: 200, details: null });
  assertEquals(await execLogin({ customargs: ["a@b.c", "pw"] }), {
    headers: { "x-lrr-rapidgator-token": "abc", "x-lrr-rapidgator-premium": "1" },
  });
  assertEquals(await execLogin({ customargs: ["", ""] }), {});
});

Deno.test("a refused login throws the site's reason", async () => {
  stubFetch({ response: null, status: 401, details: "Error: Login or password is wrong" });
  let thrown: unknown;
  try {
    await execLogin({ customargs: ["a@b.c", "bad"] });
  } catch (e) {
    thrown = e;
  }
  const err = thrown as PluginErrorException;
  assertEquals(err.error_code, "Rapidgator login failed");
  assertEquals(err.data, { reason: "Error: Login or password is wrong" });
});

Deno.test("the login test reports account type, end date and traffic", () => {
  assertEquals(
    describeUser({ is_premium: true, premium_end_time: 1767225600, traffic: { left: 872_415_232_000 } }),
    {
      ok: true,
      details: [
        { label: "Account type", value: "Premium" },
        { label: "Premium until", value: "2026-01-01" },
        { label: "Traffic left", value: "812.5 GB" },
      ],
    },
  );
  assertEquals(describeUser({ is_premium: false }).ok, false);
  assertEquals(formatBytes(null), null);
});

Deno.test("the login test without an account says so", async () => {
  assertEquals(await testLogin({ customargs: [] }), { ok: false, message: "Rapidgator account is not set up" });
});

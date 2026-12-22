---
title: Handing off downloads
description: An aggregator plugin hands links to file-host plugins; choosing volumes and sources; multi-part archives and passwords (SDK 2.8.0).
---

Some sites host no files themselves and only list links elsewhere: a work page on an aggregator lists a
dozen volumes, each on several file hosts. From SDK 2.8.0 such a site's download plugin does not download
anything itself — it **hands the links off**, and the host gives each one to the download plugin that
handles that file host.

## Why the host does the handing off

- **Accounts stay apart**: a file host's account lives in that host's plugin and its login plugin; the
  aggregator plugin never sees it.
- **Network permissions**: the aggregator plugin declares only the aggregator's domains.
- **Replaceable**: adding or swapping a file-host plugin needs no change to the aggregator plugin. The
  host matches plugins by `url_pattern` alone.
- **One level only**: a handed-off link whose plugin hands it off again fails.

## Handing off directly: `handoff`

Return `handoff` from `execDownload`, one entry per file (or set of parts); each entry becomes its own
queue row:

```ts
export async function execDownload(args: DownloadHostArgs): Promise<DownloadResultShape> {
  return {
    handoff: [
      {
        key: "v05",            // stable within the work: the archive's source and subscriptions use it
        label: "Volume 5",
        source: "rapidgator",  // shown as "via rapidgator"
        parts: [{ url: "https://rapidgator.net/file/…/Work_v05.rar.html", mirrors: ["…"] }],
      },
    ],
  };
}
```

The host finds the download plugin for each link (with the login plugin it declares), which trades it
for the real address. The archive's source is `<work page>#<key>`, so the same item reads as "in
library" next time.

## Letting the user choose first: `options`

When a work has many volumes on many hosts, return `options` first:

```ts
return {
  options: {
    title: "Work",
    sources: [{ id: "rapidgator", name: "Rapidgator", sample_url: "https://rapidgator.net/file/0" }],
    items: [
      { key: "v01-02", label: "Work v01-02.rar", volumes: { from: 1, to: 2 }, sources: { rapidgator: { parts: 1 } } },
      { key: "v01-02b", label: "Work v01-02b.rar", volumes: { from: 1, to: 2 }, variant: true, sources: { rapidgator: { parts: 1 } } },
    ],
  },
};
```

- `sources[].sample_url` is any one link of that host: from it the host tells which plugin handles the
  source and whether its account is set up, and marks it "available / account not set up / no plugin" in
  the dialog. The plugin does not judge that.
- `variant: true` marks another release of listed volumes (a re-upload, a fixed version): not ticked by
  default.
- The host works out which items the library holds and pre-fills sources by the user's order.

Once the user confirms, the host calls `execDownload` again with `selection: [{ item, source }]`. Read the
page again and answer with `handoff` for the chosen items; leave out any item no longer on the page, and
the host marks it failed.

Declare `handoff: { sources: [...] }` in `pluginOptions()` and the settings page offers source order
(drag to sort), automatic selection and which volumes to take; with automatic selection on, nothing is
asked, which is also what subscriptions use for new volumes.

## Multi-part archives and passwords

An item made of parts lists them in order in `parts`; the archive password goes in `password`:

```ts
{ key: "v07", label: "Volume 7", source: "rapidgator", password: "read from the page",
  parts: [{ url: "…part1.rar…" }, { url: "…part2.rar…" }, { url: "…part3.rar…" }] }
```

Once every part is down, the host joins and extracts them with the bundled 7-Zip and catalogues one
archive; a retry after a failed part downloads only that part. The password is used for extraction only
and never shown on the queue or in logs.

## What a file-host plugin needs

A file-host plugin is an ordinary download plugin: its `url_pattern` matches its file links, `login_from`
names its login plugin, and `execDownload` returns one `downloads` entry. Beyond that:

- Give the account password `type: "password"`: the host never sends it back to a browser and writes it as
  `***` in the activity log.
- A login plugin that exports `testLogin` and lists `"test_login"` in `capabilities` gets a "Test" button
  on the settings page, which can show the account type, expiry and remaining traffic.
- When the login has expired (the site rejects the token), return an error with `relogin: true`: the host
  logs in again and retries once.
- Account problems (not set up, not premium) carry `settings: "login"`, and the queue row links straight
  to the login settings.

Reference implementations: `plugins/login/rapidgator.ts`, `plugins/download/rapidgator.ts` (file host),
`plugins/download/dlraw.ts`, `plugins/discovery/dlraw.ts` (aggregator and subscription).

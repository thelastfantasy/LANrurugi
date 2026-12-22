// Rapidgator downloads for premium accounts (039): the file link is traded for a real download
// address through the member API. The host does the transfer; this plugin only needs the API.

const API = "https://rapidgator.net/api/v2";
const TOKEN_HEADER = "x-lrr-rapidgator-token";
const PREMIUM_HEADER = "x-lrr-rapidgator-premium";

export function pluginInfo() {
  return {
    namespace: "rapidgatordl",
    type: "download" as const,
    login_from: "rapidgatorlogin",
    parameters: [],
    declared_permissions: { net: ["rapidgator.net"], read: false, write: false },
    name: "Rapidgator Downloader",
    author: "thelastfantasy",
    description: "Downloads Rapidgator file links with the premium account set up in the Rapidgator login plugin.",
    version: "1.0",
    url_pattern: "(?:rapidgator\\.net|rg\\.to)/file/[0-9a-f]{32}",
    domain_match: ["rapidgator.net", "rg.to"],
  };
}

export function pluginOptions() {
  return {
    domain_rules: [
      {
        pattern: "*.rapidgator.net",
        max_concurrent: 3,
        description: "Limit simultaneous downloads from Rapidgator",
      },
    ],
  };
}

/** The 32-digit file id in `https://rapidgator.net/file/<id>/<name>.html` (or `rg.to/file/<id>`). */
export function fileId(url: string): string | null {
  return /\/file\/([0-9a-f]{32})(?:[/?#]|$)/i.exec(url)?.[1]?.toLowerCase() ?? null;
}

function header(headers: Record<string, string> | undefined, name: string): string | undefined {
  if (!headers) return undefined;
  const key = Object.keys(headers).find((k) => k.toLowerCase() === name);
  return key === undefined ? undefined : headers[key];
}

interface DownloadReply {
  response: { download_url?: string; delay?: number } | null;
  status: number;
  details: string | null;
}

/** Turns the API's answer into what `execDownload` returns. */
export function interpret(reply: DownloadReply, url: string): DownloadResultShape {
  if (reply.status === 200 && reply.response?.download_url) {
    if ((reply.response.delay ?? 0) > 0) {
      return { error: { error_code: "Rapidgator premium account required", settings: "login" } };
    }
    return { downloads: [{ url: reply.response.download_url }] };
  }
  if (reply.status === 401) {
    return { error: { error_code: "Rapidgator session expired", settings: "login", relogin: true } };
  }
  if (reply.status === 404) {
    return { error: { error_code: "File not found on Rapidgator", data: { url } } };
  }
  return {
    error: {
      error_code: "Rapidgator refused the download",
      data: { reason: reply.details ?? `HTTP ${reply.status}` },
    },
  };
}

export async function execDownload(hostArgs: DownloadHostArgs): Promise<DownloadResultShape> {
  const id = fileId(hostArgs.url);
  if (!id) {
    return { error: { error_code: "Not a Rapidgator file link", data: { url: hostArgs.url } } };
  }
  const token = header(hostArgs.user_agent_headers, TOKEN_HEADER);
  if (!token) {
    return { error: { error_code: "Rapidgator account is not set up", settings: "login" } };
  }
  if (header(hostArgs.user_agent_headers, PREMIUM_HEADER) === "0") {
    return { error: { error_code: "Rapidgator premium account required", settings: "login" } };
  }
  const query = new URLSearchParams({ file_id: id, token });
  const response = await fetch(`${API}/file/download?${query}`);
  return interpret((await response.json()) as DownloadReply, hostArgs.url);
}

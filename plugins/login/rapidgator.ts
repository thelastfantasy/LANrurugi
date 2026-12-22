// Rapidgator premium login (039). Uses the site's own member API (`/api/v2/user/*`), never the
// web pages: the token it returns is what `download/rapidgator.ts` trades a file link for.

const API = "https://rapidgator.net/api/v2";

/** Header names the token travels under to the download plugin. The host attaches nothing by
 * itself: these only reach `execDownload`'s `user_agent_headers`. */
export const TOKEN_HEADER = "x-lrr-rapidgator-token";
export const PREMIUM_HEADER = "x-lrr-rapidgator-premium";

export function pluginInfo() {
  return {
    namespace: "rapidgatorlogin",
    type: "login" as const,
    url_pattern: "(?:rapidgator\\.net|rg\\.to)",
    domain_match: ["rapidgator.net", "rg.to"],
    parameters: [
      { name: "email", description: "Account e-mail", required: true, type: "string" },
      { name: "password", description: "Password", required: true, type: "password" },
    ],
    declared_permissions: { net: ["rapidgator.net"], read: false, write: false },
    name: "Rapidgator",
    author: "thelastfantasy",
    description:
      "Logs in to Rapidgator with a premium account so download links can be resolved. Accounts with two-factor authentication are not supported.",
    version: "1.0",
    capabilities: ["test_login"],
  };
}

interface RapidgatorUser {
  is_premium?: boolean;
  premium_end_time?: number | null;
  traffic?: { total?: number | string | null; left?: number | string | null };
}

interface RapidgatorReply<T> {
  response: T | null;
  status: number;
  details: string | null;
}

/** Signs in; throws a `PluginErrorException` with the site's own reason when it refuses. */
export async function login(email: string, password: string): Promise<{ token: string; user: RapidgatorUser }> {
  const response = await fetch(`${API}/user/login`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ login: email, password }),
  });
  const reply = (await response.json()) as RapidgatorReply<{ token: string; user: RapidgatorUser }>;
  if (reply.status === 200 && reply.response?.token) {
    return reply.response;
  }
  const reason = reply.details ?? `HTTP ${reply.status}`;
  if (/auth code/i.test(reason)) {
    throw new PluginErrorException("Rapidgator two-factor authentication is not supported", {}, "self");
  }
  throw new PluginErrorException("Rapidgator login failed", { reason }, "self");
}

function credentials(customargs: unknown[]): [string, string] | null {
  const email = String(customargs[0] ?? "").trim();
  const password = String(customargs[1] ?? "");
  return email && password ? [email, password] : null;
}

export async function execLogin(hostArgs: { customargs: unknown[] }) {
  const pair = credentials(hostArgs.customargs);
  if (!pair) {
    return {};
  }
  const { token, user } = await login(...pair);
  return {
    headers: { [TOKEN_HEADER]: token, [PREMIUM_HEADER]: user.is_premium ? "1" : "0" },
  };
}

/** Bytes as the settings page shows them. */
export function formatBytes(value: number | string | null | undefined): string | null {
  const bytes = Number(value);
  if (value === null || value === undefined || !Number.isFinite(bytes)) {
    return null;
  }
  const units = ["B", "KB", "MB", "GB", "TB"];
  let n = bytes;
  let unit = 0;
  while (n >= 1024 && unit < units.length - 1) {
    n /= 1024;
    unit++;
  }
  return `${n.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/** What the "Test" button shows for a signed-in account. */
export function describeUser(user: RapidgatorUser) {
  const details = [{ label: "Account type", value: user.is_premium ? "Premium" : "Free" }];
  if (user.premium_end_time) {
    details.push({
      label: "Premium until",
      value: new Date(user.premium_end_time * 1000).toISOString().slice(0, 10),
    });
  }
  const left = formatBytes(user.traffic?.left);
  if (left) {
    details.push({ label: "Traffic left", value: left });
  }
  return {
    ok: user.is_premium === true,
    message: user.is_premium ? undefined : "Rapidgator premium account required",
    details,
  };
}

export async function testLogin(hostArgs: { customargs: unknown[] }) {
  const pair = credentials(hostArgs.customargs);
  if (!pair) {
    return { ok: false, message: "Rapidgator account is not set up" };
  }
  try {
    const { user } = await login(...pair);
    return describeUser(user);
  } catch (e) {
    const err = e as { error_code?: string; data?: Record<string, string | number> };
    const reason = err.data?.reason;
    return { ok: false, message: reason ? `${err.error_code}: ${reason}` : String(err.error_code ?? e) };
  }
}

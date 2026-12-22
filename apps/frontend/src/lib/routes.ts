import { quickViewPath } from "@/lib/quickView"

/** Single source of truth for every in-app route path — build targets through these functions,
 * not a raw template string. Mirrors the route table in `App.tsx`. */
export const routes = {
  library: () => "/",
  login: () => "/login",
  reader: (archiveId: string) => `/reader/${archiveId}`,
  // `?overview=1` opens straight into the archive overview overlay (`Reader.tsx`'s `startWithOverview`).
  readerOverview: (archiveId: string) => `/reader/${archiveId}?overview=1`,
  // `keepProgress=1`: this visit starts at page 1 and saves no progress (#180).
  readerFromStart: (archiveId: string) => `/reader/${archiveId}?p=1&keepProgress=1`,
  /** 038: quick-views a gallery URL; also what a user may type into the address bar. */
  quickView: (url: string) => quickViewPath(url),
  edit: (archiveId: string) => `/edit/${archiveId}`,
  tankoubonEdit: (tankId: string) => `/tankoubon/${tankId}/edit`,
  upload: () => "/upload",
  /** `group` opens the list filtered to one group (#525's "see this group" links); `status`
   * widens `pending` so a handled group still lands there. */
  duplicates: (params?: { group?: string; status?: "pending" | "handled" }) => {
    const search = new URLSearchParams()
    if (params?.group) search.set("group", params.group)
    if (params?.status) search.set("status", params.status)
    const query = search.toString()
    return query ? `/duplicates?${query}` : "/duplicates"
  },
  stats: () => "/stats",
  backup: () => "/backup",
  /** Deep link to one Backup tab. The snapshot tab is the bare `/backup` path. */
  backupTab: (tab: "snapshot" | "import-export" | "legacy-import") =>
    tab === "snapshot" ? "/backup" : `/backup/${tab}`,
  /** The recycle bin's two tabs; the bin itself is the bare `/recycle-bin` path. */
  recycleBinTab: (tab: "bin" | "journal") => (tab === "bin" ? "/recycle-bin" : "/recycle-bin/other-deletions"),
  logs: () => "/logs",
  jobs: () => "/jobs",
  resources: () => "/resources",
  activity: () => "/activity",
  bookmarks: () => "/bookmarks",
  // `section` deep-links to one of Settings' accordions; `useSectionDeepLink` opens+scrolls to it.
  settings: (section?: string) => (section ? `/config?section=${encodeURIComponent(section)}` : "/config"),
  categories: (categoryId?: string) =>
    categoryId ? `/config/categories/${categoryId}` : "/config/categories",
  // `focus` scrolls to a specific plugin's settings section and briefly highlights it.
  pluginSettings: (focus?: string) =>
    focus ? `/config/plugins?focus=${encodeURIComponent(focus)}` : "/config/plugins",
  pluginSection: (section: string) => `/config/plugins?section=${encodeURIComponent(section)}`,
  pluginWizard: () => "/config/plugins/wizard",
  // First-run wizard. Auto-opened once by `FirstRunWizardGate`; `?from=settings` is the explicit
  // re-run from the Settings page, which changes only where the wizard returns to when it ends.
  welcome: (from?: "settings") => (from ? `/welcome?from=${from}` : "/welcome"),
} as const

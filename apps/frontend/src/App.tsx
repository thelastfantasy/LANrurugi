import { lazy,Suspense } from "react"
import {
  createBrowserRouter,
  createRoutesFromElements,
  Navigate,
  Outlet,
  Route,
  RouterProvider,
  useParams,
} from "react-router-dom"
import { ToastContainer } from "react-toastify"

import { AndroidToastTransition } from "@/toast"
import { UploadDock } from "@/upload/UploadDock"

import { AuthBridgeGate } from "./AuthBridgeGate"
import { NotFoundPage } from "./components/Display/NotFoundPage"
import { ServerUpgradeNotice } from "./components/Layout/ServerUpgradeNotice"
import { CrossTabSync } from "./CrossTabSync"
import { DialogHost } from "./dialog"
import { FirstRunWizardGate } from "./FirstRunWizardGate"
import { Layout } from "./Layout"
import { Library } from "./pages/Library"
import { Login } from "./pages/Login"
import { RouteFallback } from "./RouteFallback"
import { AllowGuest, RequireAuth, RequireGuest } from "./RouteGuards"

/**
 * Route-level code splitting. Only the Library (the landing route) and the shell stay in the entry
 * chunk; everything else arrives as its own chunk when its route is opened, which is also what keeps
 * the heavy libraries out of the entry chunk — `recharts` is only reachable from Stats, `codemirror`
 * only from the plugin wizard, and both used to be bundled into the initial 3.6 MB script every page
 * had to download and parse.
 */
const ActivityPage = lazy(() => import("./pages/Activity").then((m) => ({ default: m.ActivityPage })))
const BookmarksPage = lazy(() =>
  import("./pages/Bookmarks").then((m) => ({ default: m.BookmarksPage })),
)
const Categories = lazy(() => import("./pages/Categories").then((m) => ({ default: m.Categories })))
const Duplicates = lazy(() => import("./pages/Duplicates").then((m) => ({ default: m.Duplicates })))
const Edit = lazy(() => import("./pages/Edit").then((m) => ({ default: m.Edit })))
const FirstRunWizard = lazy(() =>
  import("./pages/FirstRunWizard").then((m) => ({ default: m.FirstRunWizard })),
)
const Jobs = lazy(() => import("./pages/Jobs").then((m) => ({ default: m.Jobs })))
const Resources = lazy(() =>
  import("./pages/Resources").then((m) => ({ default: m.Resources })),
)
const Logs = lazy(() => import("./pages/Logs").then((m) => ({ default: m.Logs })))
const Plugins = lazy(() => import("./pages/Plugins").then((m) => ({ default: m.Plugins })))
const PluginWizard = lazy(() =>
  import("./pages/PluginWizard").then((m) => ({ default: m.PluginWizard })),
)
const RecycleBinPage = lazy(() =>
  import("./pages/RecycleBin").then((m) => ({ default: m.RecycleBinPage })),
)
const Reader = lazy(() => import("./pages/Reader/Reader").then((m) => ({ default: m.Reader })))
const QuickViewRoute = lazy(() =>
  import("./pages/Reader/QuickViewRoute").then((m) => ({ default: m.QuickViewRoute })),
)
const SharePage = lazy(() => import("./share/SharePage").then((m) => ({ default: m.SharePage })))
const Settings = lazy(() => import("./pages/Settings").then((m) => ({ default: m.Settings })))
const Backup = lazy(() => import("./pages/Settings/Backup").then((m) => ({ default: m.Backup })))
const Stats = lazy(() => import("./pages/Stats").then((m) => ({ default: m.Stats })))
const TankoubonEdit = lazy(() =>
  import("./pages/TankoubonEdit").then((m) => ({ default: m.TankoubonEdit })),
)
const Upload = lazy(() => import("./pages/Upload").then((m) => ({ default: m.Upload })))

/** Forces Reader to remount when the archive id changes, so per-archive in-memory image/blob
 * state (including the displayed fallback bitmap and progress-derived current page) never leaks
 * from one manga into the next. */
function ReaderWithKey() {
  const { archiveId } = useParams()
  return <Reader key={archiveId ?? "new"} />
}

/** Everything every page shares: the gates, toasts and dialogs that used to sit inside
 *  `<BrowserRouter>`, with the matched page below. A data router (`createBrowserRouter`) rather than
 *  `<BrowserRouter>`, so a page can hold navigation back with `useBlocker` when it must. */
function AppShell() {
  return (
    <>
      <AuthBridgeGate />
      <CrossTabSync />
      <FirstRunWizardGate />
      {/* Toasts dismiss on a horizontal swipe. The library's own default asks for 80% of the
          toast's width, which on a phone is nearly a full-screen drag — reported as "swipe does
          nothing" — so a short flick is enough here. Vertical scrolling still works over a toast
          because `index.css` relaxes the library's `touch-action: none` to `pan-y`. */}
      <ToastContainer
        limit={7}
        theme="light"
        transition={AndroidToastTransition}
        draggable
        draggableDirection="x"
        draggablePercent={30}
      />
      <DialogHost />
      <ServerUpgradeNotice />
      {/* Uploads run outside any page, so their progress is shown outside any page too. */}
      <UploadDock />
      <Suspense fallback={<RouteFallback />}>
        <Outlet />
      </Suspense>
    </>
  )
}

const router = createBrowserRouter(
  createRoutesFromElements(
    <Route element={<AppShell />}>
        <Route
          path="/login"
          element={
            <RequireGuest>
              <Login />
            </RequireGuest>
          }
        />
        {/* 017: a share's recipient has no account here; the code is the only credential. */}
        <Route path="/s/:code" element={<SharePage />} />
        {/* Each shared archive and tankoubon volume has its own reader address, so a reload or a
            link lands on the same page. */}
        <Route path="/s/:code/a/:archiveId" element={<SharePage />} />
        <Route path="/s/:code/t/:tankId/:volume?" element={<SharePage />} />
        <Route
          path="/reader/:archiveId"
          element={
            <AllowGuest>
              <ReaderWithKey />
            </AllowGuest>
          }
        />
        {/* 038: the gallery URL is the address, so a reload or a typed link opens it again. */}
        <Route
          path="/quickview/*"
          element={
            <RequireAuth>
              <QuickViewRoute />
            </RequireAuth>
          }
        />
        <Route element={<Layout />}>
          <Route path="*" element={<NotFoundPage />} />
          {/* Library is the one Layout-wrapped page a guest may reach (scoped view, not a redirect). */}
          <Route element={<AllowGuest />}>
            <Route path="/" element={<Library />} />
          </Route>
          <Route element={<RequireAuth />}>
            <Route path="/activity" element={<ActivityPage />} />
            <Route path="/bookmarks" element={<BookmarksPage />} />
            <Route path="/recycle-bin" element={<RecycleBinPage />} />
            <Route path="/recycle-bin/other-deletions" element={<RecycleBinPage />} />
            <Route path="/recycle-bin/*" element={<Navigate to="/recycle-bin" replace />} />
            <Route path="/edit/:archiveId" element={<Edit />} />
            <Route path="/tankoubon/:tankId/edit" element={<TankoubonEdit />} />
            <Route path="/config/categories" element={<Categories />} />
            <Route path="/config/categories/:categoryId" element={<Categories />} />
            {/* Batch operations live in the Library's selection drawer now; old links land there. */}
            <Route path="/batch" element={<Navigate to="/" replace />} />
            <Route path="/upload" element={<Upload />} />
            <Route path="/config/plugins" element={<Plugins />} />
            <Route path="/config/plugins/wizard" element={<PluginWizard />} />
            <Route path="/duplicates" element={<Duplicates />} />
            <Route path="/stats" element={<Stats />} />
            <Route path="/backup" element={<Backup />} />
            <Route path="/backup/import-export" element={<Backup />} />
            <Route path="/backup/legacy-import" element={<Backup />} />
            {/* Any other /backup/... falls back to the default tab rather than the 404 page. */}
            <Route path="/backup/*" element={<Navigate to="/backup" replace />} />
            <Route path="/logs" element={<Logs />} />
            <Route path="/jobs" element={<Jobs />} />
            <Route path="/resources" element={<Resources />} />
            {/* Admin-only, like everything else in this block: it edits the admin password and the
                instance's LLM key, so a guest must never reach it — not even on a guest-mode
                deployment where `/` and the reader are open to anonymous visitors. `RequireAuth`
                above is the first layer; `FirstRunWizard` additionally refuses to render for a
                caller the server did not report the wizard as available to. */}
            <Route path="/welcome" element={<FirstRunWizard />} />
            <Route path="/config" element={<Settings />} />
          </Route>
        </Route>
    </Route>,
  ),
)

export function App() {
  return <RouterProvider router={router} />
}

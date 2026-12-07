import { lazy, Suspense, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { NavLink, Outlet } from "react-router-dom";

import {
  Footer,
  MOBILE_NAV_QUERY,
  MobileNav,
  type NavItem,
} from "@/components/Layout";
import { UpdateBanner } from "@/components/Layout";
import { useIsNarrowViewport } from "@/hooks";
import { useApplyDisplayTimeZone } from "@/hooks/useApplyDisplayTimeZone";
import { routes } from "@/lib/routes";
import { useSession } from "@/session/SessionProvider";

import { useApplySettingsLanguage } from "./i18n";
import { RouteFallback } from "./RouteFallback";
import { useApplyTheme } from "./theme";

// Loaded on its own: it pulls in a markdown renderer and sanitizer that only an upgrade needs.
const ReleaseNotesOverlay = lazy(() =>
  import("@/components/Layout/ReleaseNotesOverlay").then((m) => ({
    default: m.ReleaseNotesOverlay,
  })),
);

// Shown only to an administrator whose cache directory is not mounted.
const CacheMountPrompt = lazy(() =>
  import("@/components/Layout/CacheMountPrompt").then((m) => ({
    default: m.CacheMountPrompt,
  })),
);

// Legacy's top nav (`<p id="nb">`) is a single centered link line; anonymous nav deliberately
// shows just "Admin Login", not legacy's "Admin Login" + "Statistics". On a phone it collapses
// into `MobileNav`'s drawer, signed in or not, so the page starts at the same place either way.
export function Layout() {
  const { t } = useTranslation();
  useApplyTheme();
  useApplySettingsLanguage();
  // Settings loads first thing; lists that show dates arrive after it, so they draw in its zone.
  useApplyDisplayTimeZone();
  // While the status query is in flight neither link set is shown: the guest one flashed before
  // the administrator's, and the reverse once held the admin nav open over guest content.
  const { isAuthenticated, isPending } = useSession();
  const narrow = useIsNarrowViewport(MOBILE_NAV_QUERY);
  // The release notes wait until the first screen is drawn: loading them pulls in a markdown
  // renderer, and they are shown only after an upgrade.
  const [idle, setIdle] = useState(false);
  useEffect(() => {
    const done = () => setIdle(true);
    // Safari has no `requestIdleCallback`, whatever the DOM typings say.
    if (typeof window.requestIdleCallback === "function") {
      const handle = window.requestIdleCallback(done, { timeout: 3000 });
      return () => window.cancelIdleCallback(handle);
    }
    const timer = window.setTimeout(done, 1000);
    return () => window.clearTimeout(timer);
  }, []);

  const links: NavItem[] = isPending
    ? []
    : isAuthenticated
      ? [
          { to: "/upload", label: t("app.addArchives") },
          { to: "/duplicates", label: t("app.duplicateDetection") },
          { to: "/config", label: t("app.settings") },
          { to: "/config/categories", label: t("app.modifyCategories") },
          { to: "/stats", label: t("app.statistics") },
          { to: "/activity", label: t("app.activity") },
          { to: "/bookmarks", label: t("app.bookmarks") },
          { to: "/recycle-bin", label: t("app.recycleBin") },
        ]
      : [{ to: "/login", label: t("app.adminLogin") }];

  return (
    // `relative`: the phone menu button is positioned against this root.
    <div style={{ position: "relative" }}>
      {narrow ? (
        !isPending && <MobileNav links={links} />
      ) : (
        <p id="nb">
          {/* First item in the link line: the app mark as the "home" link, so the row keeps
              legacy's centered caret+link layout. */}
          <span>
            <NavLink
              to={routes.library()}
              className="nav-home-link"
              aria-label={t("app.home")}
              title={t("app.home")}
            >
              <img src="/favicon.svg" alt="" />
            </NavLink>
          </span>
          {links.map((link, i) => (
            <span key={link.to}>
              <i className="fa fa-caret-right"></i>
              <NavLink to={link.to} end={link.end}>
                {link.label}
              </NavLink>
              {i < links.length - 1 && <span style={{ marginLeft: 5 }}></span>}
            </span>
          ))}
        </p>
      )}
      <UpdateBanner />
      {idle && (
        <Suspense fallback={null}>
          <ReleaseNotesOverlay />
          <CacheMountPrompt />
        </Suspense>
      )}
      {/* Its own boundary: a page chunk arriving must not blank the navigation bar above it. */}
      <Suspense fallback={<RouteFallback />}>
        <Outlet />
      </Suspense>
      <Footer />
    </div>
  );
}

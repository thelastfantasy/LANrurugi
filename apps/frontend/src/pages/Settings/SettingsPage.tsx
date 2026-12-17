import { useEffect, useMemo, useState } from "react"
import { useTranslation } from "react-i18next"
import { useNavigate } from "react-router-dom"

import { ApiError } from "@/api/client"
import { useChangePassword, useLogout, useServerInfo, useSettings, useUpdateCheck, useUpdateSettings } from "@/api/hooks"
import type { Settings as SettingsType } from "@/api/types"
import { SectionErrorBoundary } from "@/components/common-ui/Display"
import { RadioGroup, RadioItem } from "@/components/common-ui/Form"
import { Button } from "@/components/common-ui/Form/Button"
import { CollapsibleSection } from "@/components/Display"
import { LanguageSelector } from "@/components/Form"
import { DiagnosticsButton } from "@/diagnostics/DiagnosticsButton"
import { useDocumentTitle } from "@/hooks/useDocumentTitle"
import { useSectionDeepLink } from "@/hooks/useSectionDeepLink"
import { routes } from "@/lib/routes"
import { DEFAULT_THEME_ID, FONT_SIZE_SM, THEMES, useApplyTheme, useLegacyConfigCss } from "@/theme"
import { toast } from "@/toast"
import { fetchTranslationSettings, updateTranslationSettings } from "@/translation/api"
import { setLocalBackend } from "@/translation/settings"

import { ApiTokensSection } from "./ApiTokensSection"
import { ArchiveFilesSection } from "./ArchiveFilesSection"
import { GlobalSection } from "./GlobalSection"
import { LlmUsageSection } from "./LlmUsageSection"
import { RecycleBinSection } from "./RecycleBinSection"
import { ResourcesSection } from "./ResourcesSection"
import { SecuritySection } from "./SecuritySection"
import { SharingSection } from "./SharingSection"
import { SubscriptionsSection } from "./SubscriptionsSection"
import { TagsThumbnailsSection } from "./TagsThumbnailsSection"
import { TagToolButton } from "./TagToolDialog"
import { TranslationSection } from "./TranslationSection"
import { useTranslationSectionState } from "./useTranslationSectionState"
import { VersionDialog } from "./VersionDialog"
import { WizardRerunButton } from "./WizardRerunButton"
import { WorkersSection } from "./WorkersSection"

export function Settings() {
  const { t } = useTranslation()
  const settings = useSettings()
  useApplyTheme()
  useLegacyConfigCss()

  if (settings.isLoading) {
    return <div className="ido">{t("common.loadingLibrary")}</div>
  }

  if (settings.isError || !settings.data) {
    // A 401 here just means RequireAuth is about to redirect to /login — render nothing rather
    // than flash a generic error for a routine session expiry.
    if (settings.error instanceof ApiError && settings.error.status === 401) return null

    return (
      <div className="ido">{t("common.failedToLoadArchivesError", { error: String(settings.error) })}</div>
    )
  }

  return <SettingsForm settings={settings.data} />
}

function normalizeThumbnailFormat(value: unknown): "jxl" | "webp" | "jpeg" {
  return value === "webp" ? "webp" : value === "jpeg" ? "jpeg" : "jxl"
}

function SettingsForm({ settings }: { settings: SettingsType }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  useDocumentTitle(t("settings.adminSettings") ?? undefined)
  useSectionDeepLink()
  const logout = useLogout()
  const info = useServerInfo()
  // Only to mark the version line when a newer release exists; the dialog itself reads the same
  // query (shared cache, one request).
  const updateCheck = useUpdateCheck()
  const [versionDialogOpen, setVersionDialogOpen] = useState(false)
  const updateSettings = useUpdateSettings()
  const changePassword = useChangePassword()

  const currentTheme = settings.theme ?? DEFAULT_THEME_ID
  const currentGuestTheme = settings.guest_theme ?? "ex.css"

  const [htmltitle, setHtmltitle] = useState(settings.htmltitle)
  const [language, setLanguage] = useState(settings.language)
  // Synced via "adjust state during render" (not an effect) since the sidebar's LanguageSelector
  // writes settings.language directly and this dropdown must reflect it immediately.
  const [syncedLanguage, setSyncedLanguage] = useState(settings.language)
  if (syncedLanguage !== settings.language) {
    setSyncedLanguage(settings.language)
    setLanguage(settings.language)
  }
  const [pagesize, setPagesize] = useState(settings.pagesize)
  const [enableresize, setEnableresize] = useState(settings.enableresize)
  const [sizethreshold, setSizethreshold] = useState(settings.sizethreshold)
  const [readerquality, setReaderquality] = useState(settings.readerquality)
  const [localprogress, setLocalprogress] = useState(settings.localprogress)
  const [authprogress, setAuthprogress] = useState(settings.authprogress)
  const [stampautobookmark, setStampautobookmark] = useState(settings.stampautobookmark)
  const [stampautounbookmark, setStampautounbookmark] = useState(settings.stampautounbookmark)
  const [subfoldersToTankoubons, setSubfoldersToTankoubons] = useState(settings.subfolders_to_tankoubons)
  const [archiveSplitSuggestionsEnabled, setArchiveSplitSuggestionsEnabled] = useState(settings.archive_split_suggestions_enabled)
  const [archiveSplitDeleteOriginalEnabled, setArchiveSplitDeleteOriginalEnabled] = useState(settings.archive_split_delete_original_enabled)
  const [ingestStrictVerify, setIngestStrictVerify] = useState(settings.ingest_strict_verify ?? false)
  const [guestReadStats, setGuestReadStats] = useState(settings.guest_read_stats ?? false)
  const [forceLowMemory, setForceLowMemory] = useState(settings.force_low_memory ?? false)
  const [guestmode, setGuestmode] = useState(settings.guestmode)
  const [idlescan, setIdlescan] = useState(settings.idlescan)
  const [newbadgemode, setNewbadgemode] = useState(settings.newbadgemode)
  const [recommendprecision, setRecommendprecision] = useState(settings.recommendprecision)
  const [pluginBindInterface, setPluginBindInterface] = useState(
    settings.plugin_bind_interface ?? "",
  )
  const [directDownloadUrl, setDirectDownloadUrl] = useState(settings.direct_download_url ?? "")
  const [keyInput, setKeyInput] = useState("")

  const [newPassword, setNewPassword] = useState("")
  const [newPassword2, setNewPassword2] = useState("")
  const [accessTokenLifetimeSecs, setAccessTokenLifetimeSecs] = useState(settings.access_token_lifetime_secs)
  const [refreshTokenLifetimeSecs, setRefreshTokenLifetimeSecs] = useState(settings.refresh_token_lifetime_secs)
  const [refreshTokenIdleLifetimeSecs, setRefreshTokenIdleLifetimeSecs] = useState(settings.refresh_token_idle_lifetime_secs)
  const [maxLoginDevices, setMaxLoginDevices] = useState(settings.max_login_devices)
  const [trustedOrigins, setTrustedOrigins] = useState(settings.trusted_origins)
  const [ssoAutoRedirect, setSsoAutoRedirect] = useState(settings.sso_auto_redirect)
  const [enablecors, setEnablecors] = useState(settings.enablecors)

  // `?? 16`/`?? 3`: an older backend does not return these two fields at all, and a `NumberInput`
  // with an `undefined` value renders empty. The same normalized values are what the dirty check
  // below compares against — comparing a number against `undefined` would mark the form dirty on
  // load and show the save bar before anything was touched (found live on a stale dev container).
  const savedLogMaxFileMb = settings.logmaxfilemb ?? 16
  const savedLogMaxFiles = settings.logmaxfiles ?? 3
  const [logMaxFileMb, setLogMaxFileMb] = useState(savedLogMaxFileMb)
  const [logMaxFiles, setLogMaxFiles] = useState(savedLogMaxFiles)
  const [recycleRetentionDays, setRecycleRetentionDays] = useState(settings.recycle_retention_days)
  const [recycleMaxSizeGb, setRecycleMaxSizeGb] = useState(settings.recycle_max_size_gb)
  const [tempmaxsize, setTempmaxsize] = useState(settings.tempmaxsize)

  // Normalize the API value so the radio group is always selectable across the `"auto"` ->
  // `"jxl"` rename and older backends that don't return the one-field contract yet. Saving writes
  // the normalized value back on the next save.
  const savedThumbnailFormat = normalizeThumbnailFormat(settings.thumbnail_format)
  const [thumbnailFormat, setThumbnailFormat] = useState(savedThumbnailFormat)
  const [webpquality, setWebpquality] = useState(settings.webpquality)
  const [excludednamespaces, setExcludednamespaces] = useState(settings.excludednamespaces)
  const [sourceEquivalences, setSourceEquivalences] = useState(settings.source_equivalences)
  const [tagruleson, setTagruleson] = useState(settings.tagruleson)
  const [tagrules, setTagrules] = useState(settings.tagrules)
  const [usedatemodified, setUsedatemodified] = useState(settings.usedatemodified)
  const [timezone, setTimezone] = useState(settings.timezone)

  const [status, setStatus] = useState("")

  const [translation, dispatchTranslation] = useTranslationSectionState()
  useEffect(() => {
    // Independent of the main `/api/settings` fetch this whole page already waited on — a load
    // failure here just leaves the section collapsed/empty rather than breaking the page.
    let cancelled = false
    void fetchTranslationSettings()
      .then((loaded) => {
        if (!cancelled) dispatchTranslation({ kind: "loaded", settings: loaded })
      })
      .catch(() => {})
    return () => {
      cancelled = true
    }
  }, [dispatchTranslation])
  // FR-021: a reader turning translation on for a book with nothing configured here is a guidance
  // state, never a silent failure — surfaced next to the save button since saving is now this
  // page's single shared action, not a translation-specific one.
  const translationNeedsConfiguration =
    !!translation.settings &&
    ((translation.category === "cloud" && !translation.settings.provider) ||
      (translation.category === "local" && !translation.local.endpoint.trim()))
  const translationIsDirty =
    !!translation.settings &&
    !!translation.serverSettings &&
    (translation.settings.enabled !== translation.serverSettings.enabled ||
      translation.settings.provider !== translation.serverSettings.provider ||
      translation.settings.endpoint !== translation.serverSettings.endpoint ||
      translation.settings.model !== translation.serverSettings.model ||
      translation.settings.lookaheadPages !== translation.serverSettings.lookaheadPages ||
      !!translation.apiKey.trim() ||
      translation.category !== translation.initialCategory ||
      translation.local.endpoint !== translation.initialLocal.endpoint ||
      translation.local.model !== translation.initialLocal.model)

  const isDirty = useMemo(
    () =>
      htmltitle !== settings.htmltitle ||
      language !== settings.language ||
      pagesize !== settings.pagesize ||
      enableresize !== settings.enableresize ||
      sizethreshold !== settings.sizethreshold ||
      readerquality !== settings.readerquality ||
      localprogress !== settings.localprogress ||
      authprogress !== settings.authprogress ||
      stampautobookmark !== settings.stampautobookmark ||
      stampautounbookmark !== settings.stampautounbookmark ||
      subfoldersToTankoubons !== settings.subfolders_to_tankoubons ||
      archiveSplitSuggestionsEnabled !== settings.archive_split_suggestions_enabled ||
      archiveSplitDeleteOriginalEnabled !== settings.archive_split_delete_original_enabled ||
      ingestStrictVerify !== (settings.ingest_strict_verify ?? false) ||
      guestReadStats !== (settings.guest_read_stats ?? false) ||
      forceLowMemory !== (settings.force_low_memory ?? false) ||
      guestmode !== settings.guestmode ||
      idlescan !== settings.idlescan ||
      accessTokenLifetimeSecs !== settings.access_token_lifetime_secs ||
      refreshTokenLifetimeSecs !== settings.refresh_token_lifetime_secs ||
      refreshTokenIdleLifetimeSecs !== settings.refresh_token_idle_lifetime_secs ||
      maxLoginDevices !== settings.max_login_devices ||
      trustedOrigins !== settings.trusted_origins ||
      ssoAutoRedirect !== settings.sso_auto_redirect ||
      enablecors !== settings.enablecors ||
      tempmaxsize !== settings.tempmaxsize ||
      logMaxFileMb !== savedLogMaxFileMb ||
      logMaxFiles !== savedLogMaxFiles ||
      recycleRetentionDays !== settings.recycle_retention_days ||
      recycleMaxSizeGb !== settings.recycle_max_size_gb ||
      thumbnailFormat !== savedThumbnailFormat ||
      webpquality !== settings.webpquality ||
      excludednamespaces !== settings.excludednamespaces ||
      sourceEquivalences !== settings.source_equivalences ||
      tagruleson !== settings.tagruleson ||
      tagrules !== settings.tagrules ||
      usedatemodified !== settings.usedatemodified ||
      timezone !== settings.timezone ||
      newbadgemode !== settings.newbadgemode ||
      recommendprecision !== settings.recommendprecision ||
      // `?? ""`: a backend that predates this field returns nothing, and `"" !== undefined` would
      // mark the form dirty on load — the save bar then appears before anything was touched.
      pluginBindInterface !== (settings.plugin_bind_interface ?? "") ||
      directDownloadUrl !== (settings.direct_download_url ?? "") ||
      translationIsDirty,
    [
      htmltitle, language, pagesize, enableresize, sizethreshold, readerquality,
      localprogress, authprogress, stampautobookmark, stampautounbookmark, subfoldersToTankoubons,
      archiveSplitSuggestionsEnabled, archiveSplitDeleteOriginalEnabled, ingestStrictVerify, guestReadStats,
      forceLowMemory, guestmode, idlescan, accessTokenLifetimeSecs,
      refreshTokenLifetimeSecs, refreshTokenIdleLifetimeSecs, maxLoginDevices,
      trustedOrigins, ssoAutoRedirect, enablecors, tempmaxsize,
      logMaxFileMb, logMaxFiles,
      recycleRetentionDays, recycleMaxSizeGb,
      savedThumbnailFormat, thumbnailFormat, webpquality, excludednamespaces,
      sourceEquivalences, tagruleson,
      tagrules, usedatemodified, timezone, newbadgemode, recommendprecision,
      pluginBindInterface,
      directDownloadUrl,
      settings, translationIsDirty,
    ],
  )

  async function handleSave() {
    // A new-password submission is gated only on the field being filled in, not an enablepass toggle.
    if (newPassword) {
      if (newPassword !== newPassword2) {
        setStatus(t("settings.passwordsDonTMatch") ?? "")
        return
      }
      await changePassword.mutateAsync(newPassword)
      setNewPassword("")
      setNewPassword2("")
    }
    const settingsWarnings: string[] = []
    try {
      const saved = (await updateSettings.mutateAsync({
        htmltitle,
        language,
        pagesize,
        enableresize,
        sizethreshold,
        readerquality,
        localprogress,
        authprogress,
        stampautobookmark,
        stampautounbookmark,
        subfolders_to_tankoubons: subfoldersToTankoubons,
        archive_split_suggestions_enabled: archiveSplitSuggestionsEnabled,
        archive_split_delete_original_enabled: archiveSplitDeleteOriginalEnabled,
        ingest_strict_verify: ingestStrictVerify,
        guest_read_stats: guestReadStats,
        force_low_memory: forceLowMemory,
        guestmode,
        idlescan,
        access_token_lifetime_secs: accessTokenLifetimeSecs,
        refresh_token_lifetime_secs: refreshTokenLifetimeSecs,
        refresh_token_idle_lifetime_secs: refreshTokenIdleLifetimeSecs,
        max_login_devices: maxLoginDevices,
        trusted_origins: trustedOrigins,
        sso_auto_redirect: ssoAutoRedirect,
        enablecors,
        tempmaxsize,
        logmaxfilemb: logMaxFileMb,
        logmaxfiles: logMaxFiles,
        recycle_retention_days: recycleRetentionDays,
        recycle_max_size_gb: recycleMaxSizeGb,
        thumbnail_format: thumbnailFormat,
        webpquality,
        excludednamespaces,
        source_equivalences: sourceEquivalences,
        tagruleson,
        tagrules,
        usedatemodified,
        timezone,
        newbadgemode,
        recommendprecision,
        plugin_bind_interface: pluginBindInterface,
        direct_download_url: directDownloadUrl.trim(),
        ...(keyInput.trim() && { llm_api_key: keyInput.trim() }),
      })) as { warnings?: string[] } | undefined
      settingsWarnings.push(...(saved?.warnings ?? []))
    } catch (e) {
      // A rejected save (e.g. an http:// download address while the site is https) must say why;
      // without this the promise rejected silently and the page kept its edited values with no
      // feedback at all.
      toast({
        heading: t("settings.settingsSaveFailed") ?? undefined,
        text: e instanceof ApiError ? e.message : String(e),
        icon: "error",
      })
      return
    }
    setKeyInput("")

    if (translationIsDirty && translation.settings) {
      const usesGlobalKey =
        translation.category === "cloud" &&
        translation.settings.provider === "deepseek" &&
        translation.settings.globalDeepseekKeySet
      setLocalBackend(
        translation.category === "local" && translation.local.endpoint.trim() ? { ...translation.local } : null,
      )
      const saved = await updateTranslationSettings({
        // The master switch is saved first-class: without it here the switch only ever changed
        // local state and the next reload silently reverted it (2026-11-01).
        enabled: translation.settings.enabled,
        provider: translation.category === "cloud" ? translation.settings.provider : null,
        endpoint: translation.settings.endpoint,
        model: translation.settings.model,
        targetLanguage: translation.settings.targetLanguage,
        lookaheadPages: translation.settings.lookaheadPages,
        ...(translation.apiKey.trim() && !usesGlobalKey ? { apiKey: translation.apiKey.trim() } : {}),
      })
      dispatchTranslation({ kind: "saved", settings: saved })
    }

    if (settingsWarnings.length > 0) {
      toast({
        heading: t("settings.settingsSavedWithWarnings") ?? undefined,
        text: settingsWarnings.join("\n"),
        icon: "warning",
      })
    } else {
      toast({ heading: t("settings.settingsSaved") ?? undefined, icon: "success" })
    }
  }

  async function handleLogout() {
    await logout.mutateAsync()
    navigate(routes.login())
  }

  return (
    <div className="ido">
      <h2 className="ih" style={{ textAlign: "center" }}>
        {t("settings.adminSettings")}
      </h2>
      <br />

      <div className="left-column">
        {/* The brand mark — the same SVG the favicon uses, not the old photo-style PNG. It carries
            its own rounded background, so legacy's `.logo-container` (a theme-coloured backdrop that
            the transparent PNG sat on) is replaced rather than combined; keeping both showed a
            coloured fringe where the two corner radii disagreed. */}
        <img className="brand-logo" src="/favicon.svg" alt="LANrurugi" />
        <br />
        <h1 style={{ marginBottom: 2 }}>LANrurugi</h1>
        <span>
          <button
            type="button"
            onClick={() => setVersionDialogOpen(true)}
            title={t("settings.versionDialog.open")}
            style={{
              background: "none",
              border: "none",
              padding: 0,
              font: "inherit",
              // `inherit` keeps the theme's own text colour: this must not become a hardcoded one.
              color: "inherit",
              cursor: "pointer",
              textDecoration: "underline dotted",
            }}
          >
            {t("settings.versionNumber", { version: info.data?.version ?? "" })}
          </button>
          {updateCheck.data ? (
            <>
              {" "}
              <i className="fa fa-exclamation-triangle" aria-hidden="true" />{" "}
              {t("settings.versionDialog.outdatedShort", {
                version: updateCheck.data.latestVersion,
              })}
            </>
          ) : null}
          {info.data?.version_name ? (
            // The concrete commit sits in parentheses, a step smaller and greyed out, so the
            // readable semver stays the primary line and the hash reads as build metadata rather
            // than a second version number.
            <span
              style={{
                color: "#888",
                fontSize: "0.85em",
                fontFamily: '"SFMono-Regular", Menlo, Consolas, "Liberation Mono", monospace',
              }}
            >
              {" "}
              ({info.data.version_name})
            </span>
          ) : null}
        </span>
        <br />
        <h2>{t("settings.selectACategoryToShow")}</h2>
        <br />
        {/* A flex row with one gap, so a button that renders nothing (or wraps) leaves no uneven
            space behind, as inline buttons separated by text spaces did. */}
        <div className="flex flex-wrap justify-center gap-1.5">
          <Button id="plugin-config" onClick={() => navigate(routes.pluginSettings())}>
            {t("common.pluginConfiguration")}
          </Button>
          <Button id="backup" onClick={() => navigate(routes.backup())}>
            {t("settings.databaseBackupRestore")}
          </Button>
          {/* Renders nothing when the deployment switched the wizard off — see its own docs. */}
          <WizardRerunButton />
          <DiagnosticsButton />
          <TagToolButton />
        </div>
        <br />
        <Button id="return" onClick={() => navigate(routes.library())}>
          {t("common.returnToLibrary")}
        </Button>

        {status && <p style={{ fontSize: FONT_SIZE_SM }}>{status}</p>}

        <hr style={{ margin: "12px 0" }} />
        <div className="flex flex-wrap items-center justify-center gap-1.5">
          <LanguageSelector variant="stdbtn" style={{ marginTop: 4 }} />
          <Button id="logout" onClick={() => void handleLogout()}>
            {t("settings.logout")}
          </Button>
        </div>
      </div>

      <form
        className="right-column"
        onSubmit={(e) => e.preventDefault()}
        style={{ paddingBottom: 72 }}
      >
        <ul className="collapsible extensible with-right-caret">
          <SectionErrorBoundary as="li" section="global">
            <GlobalSection
              htmltitle={htmltitle}
              setHtmltitle={setHtmltitle}
              language={language}
              setLanguage={setLanguage}
              timezone={timezone}
              setTimezone={setTimezone}
              pagesize={pagesize}
              setPagesize={setPagesize}
              enableresize={enableresize}
              setEnableresize={setEnableresize}
              sizethreshold={sizethreshold}
              setSizethreshold={setSizethreshold}
              readerquality={readerquality}
              setReaderquality={setReaderquality}
              localprogress={localprogress}
              setLocalprogress={setLocalprogress}
              authprogress={authprogress}
              setAuthprogress={setAuthprogress}
              stampautobookmark={stampautobookmark}
              setStampautobookmark={setStampautobookmark}
              stampautounbookmark={stampautounbookmark}
              setStampautounbookmark={setStampautounbookmark}
              subfoldersToTankoubons={subfoldersToTankoubons}
              setSubfoldersToTankoubons={setSubfoldersToTankoubons}
              archiveSplitSuggestionsEnabled={archiveSplitSuggestionsEnabled}
              setArchiveSplitSuggestionsEnabled={setArchiveSplitSuggestionsEnabled}
              archiveSplitDeleteOriginalEnabled={archiveSplitDeleteOriginalEnabled}
              setArchiveSplitDeleteOriginalEnabled={setArchiveSplitDeleteOriginalEnabled}
              ingestStrictVerify={ingestStrictVerify}
              setIngestStrictVerify={setIngestStrictVerify}
              guestReadStats={guestReadStats}
              setGuestReadStats={setGuestReadStats}
              forceLowMemory={forceLowMemory}
              setForceLowMemory={setForceLowMemory}
              memoryMode={settings.memory_mode ?? null}
              guestmode={guestmode}
              setGuestmode={setGuestmode}
              newbadgemode={newbadgemode}
              setNewbadgemode={setNewbadgemode}
              llmApiKeySet={settings.llm_api_key_set}
              keyInput={keyInput}
              setKeyInput={setKeyInput}
              recommendprecision={recommendprecision}
              pluginBindInterface={pluginBindInterface}
              egressBinding={settings.egress_binding}
              pluginBindingScope={info.data?.interface_binding?.plugin ?? "full"}
              directDownloadUrl={directDownloadUrl}
              onDirectDownloadUrlChange={setDirectDownloadUrl}
              setPluginBindInterface={setPluginBindInterface}
              interfaces={settings.interfaces ?? []}
              defaultInterface={settings.default_interface ?? null}
              setRecommendprecision={setRecommendprecision}
              onStatus={setStatus}
            />
          </SectionErrorBoundary>

          <CollapsibleSection id="theme" icon="fa-paint-brush" title={t("settings.theme")}>
              <table style={{ margin: "auto", fontSize: FONT_SIZE_SM }}>
                <tbody>
                  <tr>
                    <td></td>
                    <td className="config-td">
                      <br />
                      {t("settings.theSelectedThemeWillApply")}
                      <br />
                      {t("settings.themeColorMetaHint")}
                      <br />
                      <br />
                      {t("settings.clickOnAThemeTo")}
                    </td>
                  </tr>
                  <tr>
                    <td colSpan={2}>
                      {THEMES.map((theme) => (
                        <div key={theme.id} style={{ display: "inline-block" }}>
                          <input
                            type="radio"
                            id={theme.id}
                            className="theme-switch"
                            name="theme"
                            title={theme.name}
                            value={theme.id}
                            checked={currentTheme === theme.id}
                            onChange={() => {
                              document.documentElement.dataset.theme = theme.id
                              updateSettings.mutate({ theme: theme.id })
                            }}
                          />
                          <label htmlFor={theme.id}>
                            <div
                              id={`${theme.id}-div`}
                              className="theme-switch"
                              title={theme.name}
                              style={{ cursor: "pointer" }}
                            >
                              <img title={theme.name} src={`/legacy/img/theme_preview/${theme.id.replace(".css", "")}.png`} className="theme-preview" />
                              <h3>{theme.name}</h3>
                            </div>
                          </label>
                        </div>
                      ))}
                    </td>
                  </tr>
                  <tr>
                    <td></td>
                    <td className="config-td">
                      <br />
                      <strong>{t("settings.guestTheme")}</strong>
                      <br />
                      {t("settings.guestThemeHint")}
                    </td>
                  </tr>
                  <tr>
                    <td colSpan={2} style={{ paddingBottom: "1.5em" }}>
                      <RadioGroup
                        value={currentGuestTheme}
                        onValueChange={(theme) => updateSettings.mutate({ guest_theme: theme })}
                        style={{ display: "flex", flexDirection: "row", flexWrap: "wrap", gap: "8px 24px", justifyContent: "center" }}
                      >
                        {THEMES.map((theme) => (
                          <RadioItem key={theme.id} value={theme.id}>
                            {theme.name}
                          </RadioItem>
                        ))}
                      </RadioGroup>
                    </td>
                  </tr>
                </tbody>
              </table>
          </CollapsibleSection>

          <SectionErrorBoundary as="li" section="security">
            <SecuritySection
              newPassword={newPassword}
              setNewPassword={setNewPassword}
              newPassword2={newPassword2}
              setNewPassword2={setNewPassword2}
              accessTokenLifetimeSecs={accessTokenLifetimeSecs}
              setAccessTokenLifetimeSecs={setAccessTokenLifetimeSecs}
              refreshTokenLifetimeSecs={refreshTokenLifetimeSecs}
              setRefreshTokenLifetimeSecs={setRefreshTokenLifetimeSecs}
              refreshTokenIdleLifetimeSecs={refreshTokenIdleLifetimeSecs}
              setRefreshTokenIdleLifetimeSecs={setRefreshTokenIdleLifetimeSecs}
              maxLoginDevices={maxLoginDevices}
              setMaxLoginDevices={setMaxLoginDevices}
              trustedOrigins={trustedOrigins}
              setTrustedOrigins={setTrustedOrigins}
              ssoAutoRedirect={ssoAutoRedirect}
              setSsoAutoRedirect={setSsoAutoRedirect}
              enablecors={enablecors}
              setEnablecors={setEnablecors}
            />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="api-tokens">
            <ApiTokensSection />
          </SectionErrorBoundary>
          <SectionErrorBoundary as="li" section="sharing">
            <SharingSection />
          </SectionErrorBoundary>
          <SectionErrorBoundary as="li" section="subscriptions">
            <SubscriptionsSection />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="recycle">
            <RecycleBinSection
              retentionDays={recycleRetentionDays}
              setRetentionDays={setRecycleRetentionDays}
              maxSizeGb={recycleMaxSizeGb}
              setMaxSizeGb={setRecycleMaxSizeGb}
            />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="archive-files">
            <ArchiveFilesSection
              tempmaxsize={tempmaxsize}
              setTempmaxsize={setTempmaxsize}
              onStatus={setStatus}
            />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="tags-thumbnails">
            <TagsThumbnailsSection
              thumbnailFormat={thumbnailFormat}
              setThumbnailFormat={setThumbnailFormat}
              webpquality={webpquality}
              setWebpquality={setWebpquality}
              excludednamespaces={excludednamespaces}
              setExcludednamespaces={setExcludednamespaces}
              sourceEquivalences={sourceEquivalences}
              setSourceEquivalences={setSourceEquivalences}
              tagruleson={tagruleson}
              setTagruleson={setTagruleson}
              tagrules={tagrules}
              setTagrules={setTagrules}
              usedatemodified={usedatemodified}
              setUsedatemodified={setUsedatemodified}
              onStatus={setStatus}
            />
          </SectionErrorBoundary>


          <SectionErrorBoundary as="li" section="translation">
            <TranslationSection state={translation} dispatch={dispatchTranslation} />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="llm-usage">
            <LlmUsageSection />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="resources">
            <ResourcesSection />
          </SectionErrorBoundary>

          <SectionErrorBoundary as="li" section="background-workers">
            <WorkersSection
              idlescan={idlescan}
              setIdlescan={setIdlescan}
              logMaxFileMb={logMaxFileMb}
              setLogMaxFileMb={setLogMaxFileMb}
              logMaxFiles={logMaxFiles}
              setLogMaxFiles={setLogMaxFiles}
            />
          </SectionErrorBoundary>
        </ul>
      </form>

      <div className="settings-save-bar" style={isDirty ? undefined : { display: "none" }}>
        {translationNeedsConfiguration && (
          // Its own line: beside the button it pushed the button off centre.
          <div style={{ marginBottom: 6, fontSize: FONT_SIZE_SM }}>{t("translation.notConfigured")}</div>
        )}
        <input id="save" className="stdbtn" type="button" value={t("pluginOptions.saveSettings") ?? undefined} onClick={() => void handleSave()} />
      </div>

      {versionDialogOpen ? <VersionDialog onClose={() => setVersionDialogOpen(false)} /> : null}
    </div>
  )
}

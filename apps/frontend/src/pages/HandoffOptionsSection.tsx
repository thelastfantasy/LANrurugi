import { useTranslation } from "react-i18next"

import { useUpdatePluginOptions } from "@/api/hooks"
import type { HandoffSourceState, HandoffVolumePolicy, PluginHandoffOptions } from "@/api/types"
import { SortableList } from "@/components/common-ui/Display/SortableList"
import { RadioGroup, RadioItem, Switch } from "@/components/common-ui/Form"
import { Link } from "@/components/common-ui/Link"
import { routes } from "@/lib/routes"
import { FONT_SIZE_XS } from "@/theme"
import { toast } from "@/toast"

function SourceStatus({ source }: { source: HandoffSourceState }) {
  const { t } = useTranslation()
  if (source.status === "ready") return <span>{t("handoff.sourceReady")}</span>
  if (source.status === "no_plugin") return <span>{t("handoff.sourceNoPlugin")}</span>
  return source.login_plugin ? (
    <Link to={routes.pluginSettings(source.login_plugin)}>{t("handoff.sourceNeedsAccount")}</Link>
  ) : (
    <span>{t("handoff.sourceNeedsAccount")}</span>
  )
}

/** 039: a hand-off plugin's download sources in order, and whether items are chosen without
 *  asking. Each change saves at once, like the plugin card's other switches. */
export function HandoffOptionsSection({
  namespace,
  handoff,
}: {
  namespace: string
  handoff: PluginHandoffOptions
}) {
  const { t } = useTranslation()
  const update = useUpdatePluginOptions(namespace)
  const save = (body: Parameters<typeof update.mutate>[0]) =>
    update.mutate(body, {
      onSuccess: () => toast({ text: t("pluginOptions.settingsSaved") ?? undefined, icon: "success" }),
      onError: () => toast({ text: t("pluginParameters.parametersSaveFailed") ?? undefined, icon: "error" }),
    })
  return (
    <div className="option-flyout" style={{ marginTop: 10 }}>
      <h3 className="ih" style={{ fontSize: "1.0em", margin: "0 0 6px" }}>
        {t("handoff.settingsTitle")}
      </h3>
      <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.8, marginBottom: 4 }}>{t("handoff.sourceOrderHint")}</div>
      <SortableList
        items={handoff.sources}
        getId={(source) => source.id}
        onReorder={(order) => save({ handoff_source_order: order })}
        renderItem={(source, { handleRef }) => (
          <div className="handoff-source-row" style={{ display: "flex", gap: 8, alignItems: "center", padding: "2px 0" }}>
            <span ref={handleRef} style={{ cursor: "grab" }} aria-label={t("handoff.dragToReorder") ?? undefined}>
              <i className="fa fa-grip-vertical" aria-hidden="true" />
            </span>
            <span style={{ minWidth: "8em" }}>{source.name}</span>
            <span style={{ fontSize: FONT_SIZE_XS, opacity: 0.8 }}>
              <SourceStatus source={source} />
            </span>
          </div>
        )}
      />
      <div style={{ marginTop: 8, display: "flex", alignItems: "center", gap: 8 }}>
        <Switch
          checked={handoff.auto_select}
          disabled={update.isPending}
          onCheckedChange={(checked) => save({ handoff_auto_select: checked })}
        />
        <span>{t("handoff.autoSelect")}</span>
      </div>
      <div style={{ marginTop: 8 }}>
        <div>{t("handoff.volumePolicy")}</div>
        <RadioGroup<HandoffVolumePolicy>
          className="flex flex-wrap gap-3"
          value={handoff.volume_policy}
          onValueChange={(value) => save({ handoff_volume_policy: value })}
        >
          <RadioItem value="missing">{t("handoff.policyMissing")}</RadioItem>
          <RadioItem value="all">{t("handoff.policyAll")}</RadioItem>
          <RadioItem value="latest">{t("handoff.policyLatest")}</RadioItem>
        </RadioGroup>
      </div>
    </div>
  )
}

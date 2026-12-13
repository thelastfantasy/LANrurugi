import { useState } from "react"
import { useTranslation } from "react-i18next"

import { useSetCategoryOrder } from "@/api/hooks"
import type { CategoryMetadata } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { type DragHandleProps, SortableList } from "@/components/common-ui/Display/SortableList"
import { Button } from "@/components/common-ui/Form"
import { toast } from "@/toast"

/** Arranges every category by dragging; the category bar (and every other category list) then
 *  follows that order. Nothing is saved until "Save". */
export function CategoryOrderModal({
  categories,
  onClose,
}: {
  /** Every category, in the order they show now. */
  categories: CategoryMetadata[]
  onClose: () => void
}) {
  const { t } = useTranslation()
  const [order, setOrder] = useState(() => categories.map((c) => c.id))
  const save = useSetCategoryOrder()
  const byId = new Map(categories.map((c) => [c.id, c]))
  const rows = order.map((id) => byId.get(id)).filter((c): c is CategoryMetadata => !!c)

  async function persist(ids: string[]) {
    try {
      await save.mutateAsync(ids)
      onClose()
    } catch (err) {
      toast({ heading: t("library.categoryOrderFailed"), text: err instanceof Error ? err.message : String(err), icon: "error" })
    }
  }

  return (
    <Modal onClose={onClose} width={420} textAlign="left">
      <h2 className="ih" style={{ marginTop: 0 }}>
        {t("library.categoryOrderTitle")}
      </h2>
      <p style={{ margin: "0 0 10px", opacity: 0.8 }}>{t("library.categoryOrderHint")}</p>
      <div className="category-order-list">
        <SortableList
          items={rows}
          getId={(c) => c.id}
          onReorder={setOrder}
          renderItem={(c, handle) => <CategoryOrderRow category={c} handle={handle} />}
        />
      </div>
      <div className="category-order-actions">
        <Button onClick={() => void persist([])} disabled={save.isPending} title={t("library.categoryOrderResetHint") ?? undefined}>
          {t("library.categoryOrderReset")}
        </Button>
        <span style={{ flex: 1 }} />
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button onClick={() => void persist(order)} disabled={save.isPending}>
          {t("Save")}
        </Button>
      </div>
    </Modal>
  )
}

function CategoryOrderRow({ category, handle }: { category: CategoryMetadata; handle: DragHandleProps }) {
  const { t } = useTranslation()
  return (
    <div className="category-order-row" style={{ opacity: handle.isDragging ? 0.6 : 1 }}>
      <span
        ref={handle.handleRef}
        role="button"
        tabIndex={0}
        aria-label={t("library.dragToReorder") ?? undefined}
        className="category-order-grip"
        style={{ cursor: handle.isDragging ? "grabbing" : "grab" }}
      >
        <i className="fa fa-grip-vertical" aria-hidden="true" />
      </span>
      <span className="category-order-name">
        {category.pinned ? "📌 " : ""}
        {category.name}
      </span>
      {category.search && (
        <i className="fa fa-wand-magic-sparkles category-order-dynamic" title={t("app.dynamicCategory") ?? undefined} aria-hidden="true" />
      )}
    </div>
  )
}

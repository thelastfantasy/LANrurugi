import { create } from "zustand"

/** 039: which waiting row's selection dialog is open — opened from the row, shown once by the panel.
 *  `expected`: a row just created to be chosen on, opened by the panel once the queue lists it. */
export const useSelectionDialog = create<{
  itemId: string | null
  expected: string | null
  open: (id: string) => void
  expect: (id: string) => void
  close: () => void
}>((set) => ({
  itemId: null,
  expected: null,
  open: (itemId) => set({ itemId, expected: null }),
  expect: (expected) => set({ expected }),
  close: () => set({ itemId: null }),
}))

import { useEffect } from "react"

import { useSettings } from "@/api/hooks"
import { setDisplayTimeZone } from "@/lib/dateFormat"
import { useSession } from "@/session/SessionProvider"

/** Points every date the app shows at the timezone set in Settings. A guest cannot read Settings
 *  and keeps the browser's zone. */
export function useApplyDisplayTimeZone(): void {
  const { isAuthenticated } = useSession()
  const settings = useSettings({ enabled: isAuthenticated })
  const timeZone = settings.data?.timezone || undefined
  useEffect(() => setDisplayTimeZone(timeZone), [timeZone])
}

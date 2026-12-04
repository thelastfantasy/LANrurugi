// The Library's first `/search`, answered by the server inside the page itself
// (`crates/lanrurugi-server/src/initial_search.rs`). Used only by a request for exactly the path
// the server ran, and only once; anything else goes to the network as usual.

const ELEMENT_ID = "lrr-initial-search"

export function takeInitialSearch<T>(path: string): T | null {
  const element = document.getElementById(ELEMENT_ID)
  if (!element || element.dataset.path !== path) return null
  element.remove()
  try {
    return JSON.parse(element.textContent ?? "") as T
  } catch {
    return null
  }
}

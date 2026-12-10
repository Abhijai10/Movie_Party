// Media discovery: the one read of a provider tab the companion ever performs.
//
// The extension never reads a tab on a timer and never watches the rest of the
// browser. This runs because the user clicked, which is what `activeTab` pays
// for. Nothing else on the page is read or stored. The browser namespace is
// injected so the same code serves Chrome, Edge and Safari.

/**
 * Read only what a provider page must expose to be selected: its address, title
 * and the single visible media element. Returns null when nothing can be read —
 * the caller reports that rather than inventing a reading.
 */
export async function observeTab(api, tabId) {
  if (tabId === null || tabId === undefined) return null;
  try {
    const [injection] = await api.scripting.executeScript({
      target: { tabId },
      func: () => {
        const visible = [...document.querySelectorAll("video")].filter((node) => {
          const box = node.getBoundingClientRect();
          return box.width > 0 && box.height > 0;
        });
        const media = visible.length === 1 ? visible[0] : null;
        return {
          url: location.href,
          title:
            document.querySelector('meta[property="og:title"]')?.content || document.title || "",
          durationMs:
            media && Number.isFinite(media.duration) ? Math.round(media.duration * 1000) : null,
          positionMs:
            media && Number.isFinite(media.currentTime)
              ? Math.round(media.currentTime * 1000)
              : null,
          paused: media ? media.paused : null,
        };
      },
    });
    return injection?.result ?? null;
  } catch {
    // The page refused, or the user has since moved off it.
    return null;
  }
}

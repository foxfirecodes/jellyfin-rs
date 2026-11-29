(() => {
  const [route, query] = location.hash.replace(/^#\//, "").split("?");
  const params = new URLSearchParams(query);
  const screen = route === "home" ? (params.get("tab") === "1" ? "favorites" : "home")
    : route === "video" ? "playback" : route === "details" ? "details" : route === "login" || location.protocol === "qrc:" ? "login" : "browse";
  const widget = 'a[href],button,input:not([type="hidden"]),select,textarea,[role="button"],[role="link"],[role="tab"]';
  const normalize = text => (text || "").replace(/\s+/g, " ").trim();
  const detailName = Array.from(document.querySelectorAll(".itemName")).find(e => e.getClientRects().length);
  const nameClone = detailName?.cloneNode(true);
  const seasonPrefix = nameClone?.querySelector('[data-type="Season"]');
  seasonPrefix?.remove();
  const title = screen === "details"
    ? (seasonPrefix ? normalize(nameClone?.textContent).replace(/^-\s*(?:\d+\.\s*)?/, "") : normalize(nameClone?.textContent))
    : screen === "playback" ? document.title.replace(/ \(\d{4}\)$/, "")
    : screen === "home" ? "Home" : screen === "favorites" ? "Favorites" : document.title;
  const controls = Array.from(document.querySelectorAll(widget)).flatMap(element => {
    const style = getComputedStyle(element);
    if (style.visibility !== "visible" || Number(style.opacity) === 0) return [];
    const r = element.getBoundingClientRect();
    let left = Math.max(0, r.left), top = Math.max(0, r.top);
    let right = Math.min(innerWidth, r.right), bottom = Math.min(innerHeight, r.bottom);
    for (let parent = element.parentElement; parent && parent !== document.body; parent = parent.parentElement) {
      const clip = getComputedStyle(parent), bounds = parent.getBoundingClientRect();
      if (Number(clip.opacity) === 0) return [];
      if (clip.overflowX !== "visible") { left = Math.max(left, bounds.left); right = Math.min(right, bounds.right); }
      if (clip.overflowY !== "visible") { top = Math.max(top, bounds.top); bottom = Math.min(bottom, bounds.bottom); }
    }
    if (right <= left || bottom <= top) return [];
    const card = element.closest(".card");
    const header = element.closest("header, [role=banner], .skinHeader");
    const sidebar = element.closest(".MuiDrawer-paper, .mainDrawer");
    const href = element.getAttribute("href") || "";
    const cardAction = element.matches(".cardImageContainer") && card;
    const opensCard = cardAction && href.startsWith("#/") && ["", "link"].includes(element.dataset.action || "");
    const navigation = sidebar && href
      || header && (element.matches('.headerHomeButton, .headerBackButton, .emby-tab-button, [role="tab"], [aria-label="Open Menu"]') || href.startsWith("#/"));
    const role = opensCard ? "card" : navigation ? "navigation"
      : element.matches('input[type="range"]') ? "slider"
      : element.matches("input:not([type=checkbox]):not([type=radio]), textarea") ? "textbox"
      : element.matches("select") ? "select" : element.matches("a") && !cardAction ? "link" : "button";
    const text = element.cloneNode(true);
    text.querySelectorAll('.material-icons, [aria-hidden="true"]').forEach(node => node.remove());
    const visibleText = normalize(text.textContent);
    const sliderName = element.matches(".osdPositionSlider") ? "Seek"
      : element.matches(".osdVolumeSlider") ? "Volume" : "";
    const label = normalize(element.getAttribute("aria-label") || element.getAttribute("title") || sliderName || visibleText
      || element.getAttribute("placeholder") || element.labels?.[0]?.textContent);
    if (!label) return [];
    const group = sidebar ? "sidebar" : header ? "header"
      : normalize(element.closest(".verticalSection")?.querySelector("h2")?.textContent);
    const episode = group === "Episodes" &&
      normalize(element.closest(".listItem")?.querySelector(".listItemBodyText")?.textContent).replace(/^\d+\.\s*/, "");
    const name = episode && role === "button" ? label + " · " + episode : label;
    const enabled = !(element.matches(":disabled") || element.closest('[aria-disabled="true"], [inert]'));
    const preferred = opensCard ? [[.22, .25], [.5, .5], [.78, .25]] : [[.5, .5], [.22, .25], [.78, .25]];
    const point = enabled && preferred.map(([x, y]) => [left + (right - left) * x, top + (bottom - top) * y])
      .find(([x, y]) => {
        const hit = document.elementFromPoint(x, y);
        return hit && (hit === element || (element.contains(hit) && hit.closest(widget) === element));
      });
    return [{name, role, group, bounds: [left, top, right-left, bottom-top], point: point || null,
      enabled, focusable: enabled && element.tabIndex >= 0}];
  });
  const position = document.querySelector("#videoOsdPage .osdPositionText")?.textContent.trim();
  const pauseButton = document.querySelector("#videoOsdPage .btnPause");
  const seconds = /^\d+(?::\d\d)+$/.test(position || "")
    ? position.split(":").reduce((total, segment) => total * 60 + Number(segment), 0) : null;
  const ready = document.readyState === "complete" && document.fonts.status === "loaded"
    && (screen !== "playback" || seconds !== null);
  const playback = screen === "playback" && seconds !== null && pauseButton
    ? {position_ms: seconds * 1000, paused: pauseButton.querySelector(".play_arrow") !== null} : null;
  return {screen, title, controls, ready, playback};
})()

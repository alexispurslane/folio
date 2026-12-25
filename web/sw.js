// Offline-first PWA Service Worker for Folio WASM.
const CACHE_VERSION = "folio-pwa-v0.7.0";
const CORE_SHELL = [
  "./",
  "./index.html",
  "./manifest.webmanifest",
  "./icon.svg",
  "./icon-192.png",
  "./icon-512.png",
  "./apple-touch-icon.png",
  "./folio_ui.js",
  "./folio_ui_bg.wasm",
  "./assets/en.fst",
  "./assets/fonts/manifest.json"
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(CACHE_VERSION);
      await Promise.all(
        CORE_SHELL.map(async (url) => {
          try {
            const resp = await fetch(url, { cache: "no-cache" });
            if (resp.ok) {
              await cache.put(url, resp.clone());
              if (url.endsWith("manifest.json")) {
                const fonts = await resp.json();
                await Promise.all(
                  fonts.map(async (f) => {
                    const fUrl = `./assets/fonts/${f}`;
                    const fResp = await fetch(fUrl, { cache: "no-cache" });
                    if (fResp.ok) await cache.put(fUrl, fResp);
                  })
                );
              }
            }
          } catch (_) {}
        })
      );
      await self.skipWaiting();
    })()
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      const keys = await caches.keys();
      await Promise.all(
        keys.filter((k) => k !== CACHE_VERSION).map((k) => caches.delete(k))
      );
      await self.clients.claim();
    })()
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;

  event.respondWith(
    (async () => {
      const cache = await caches.open(CACHE_VERSION);
      const cached = await cache.match(req, { ignoreSearch: url.pathname.endsWith("/index.html") || url.pathname.endsWith("/") });
      if (cached) {
        // Refresh HTML/JS shell in background when online while serving instant offline cache.
        if (url.pathname.endsWith(".html") || url.pathname.endsWith(".js") || url.pathname.endsWith("/")) {
          fetch(req)
            .then((fresh) => {
              if (fresh && fresh.ok) cache.put(req, fresh);
            })
            .catch(() => {});
        }
        return cached;
      }
      const fresh = await fetch(req);
      if (fresh && fresh.ok) {
        cache.put(req, fresh.clone());
      }
      return fresh;
    })()
  );
});

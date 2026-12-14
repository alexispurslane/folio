// Background worker bridging content scripts on Substack origins to Folio's one-shot
// authenticated 127.0.0.1 HTTP server (exempt from page mixed-content and CORS blocks).

if (typeof globalThis.FolioBridgeCore === "undefined" && typeof importScripts === "function") {
  importScripts("bridge_core.js");
}

const extApi = typeof browser !== "undefined" ? browser : chrome;
const core = globalThis.FolioBridgeCore;
const PLACEHOLDER_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;
const SAFE_MIME_RE = /^image\/[a-z0-9.+-]{1,32}$/i;

function bytesToBase64(bytes) {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

async function fetchJobFromFolio(port, token) {
  core.assertValidBridgeAuth(port, token);
  const base = `http://127.0.0.1:${port}`;
  const headers = { "X-Folio-Bridge-Token": token };
  const jobResp = await fetch(`${base}/v1/job`, { method: "GET", headers });
  if (!jobResp.ok) {
    throw new Error(`Folio bridge rejected job fetch (HTTP ${jobResp.status}).`);
  }
  const job = await jobResp.json();
  return { ok: true, job };
}

async function fetchSingleImageFromFolio(port, token, placeholderId, mimeType) {
  core.assertValidBridgeAuth(port, token);
  if (typeof placeholderId !== "string" || !PLACEHOLDER_ID_RE.test(placeholderId)) {
    throw new Error("Invalid image placeholder ID.");
  }
  const base = `http://127.0.0.1:${port}`;
  const imgResp = await fetch(`${base}/v1/image/${encodeURIComponent(placeholderId)}`, {
    method: "GET",
    headers: { "X-Folio-Bridge-Token": token },
  });
  if (!imgResp.ok) {
    throw new Error(`Folio bridge failed to serve image "${placeholderId}" (HTTP ${imgResp.status}).`);
  }
  const buf = new Uint8Array(await imgResp.arrayBuffer());
  const mime = typeof mimeType === "string" && SAFE_MIME_RE.test(mimeType) ? mimeType : "image/png";
  return { ok: true, dataUri: `data:${mime};base64,${bytesToBase64(buf)}` };
}

async function postToFolio(port, token, path, payload) {
  core.assertValidBridgeAuth(port, token);
  const resp = await fetch(`http://127.0.0.1:${port}${path}`, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Folio-Bridge-Token": token,
    },
    body: JSON.stringify(payload),
  });
  if (!resp.ok) {
    throw new Error(`Folio bridge rejected callback ${path} (HTTP ${resp.status}).`);
  }
  return { ok: true };
}

async function registerCustomDomainScript(rawPattern) {
  const matchPattern = core.normalizeCustomDomainPattern(rawPattern);
  const id = core.customDomainScriptId(matchPattern);
  try {
    await extApi.scripting.unregisterContentScripts({ ids: [id] });
  } catch {
    // Ignore when not previously registered.
  }
  await extApi.scripting.registerContentScripts([
    {
      id,
      matches: [matchPattern],
      js: ["bridge_core.js", "content.js"],
      runAt: "document_start",
    },
  ]);
  const stored = await extApi.storage.local.get({ customDomains: [] });
  const list = Array.isArray(stored.customDomains) ? stored.customDomains : [];
  if (!list.includes(matchPattern)) {
    list.push(matchPattern);
    await extApi.storage.local.set({ customDomains: list });
  }
  return { ok: true, pattern: matchPattern };
}

function isOwnExtensionPage(sender) {
  if (!sender || sender.tab) {
    return false;
  }
  const base = extApi.runtime.getURL("");
  return typeof sender.url === "string" && sender.url.startsWith(base);
}

function isAllowedPublishTab(sender) {
  if (!sender || !sender.tab) {
    return false;
  }
  const senderUrl = sender.url || sender.tab.url || "";
  return core.isAllowedPublishSenderUrl(senderUrl);
}

extApi.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (!message || typeof message.type !== "string") {
    return false;
  }
  const run = async () => {
    if (!core) {
      return { ok: false, error: "extension core unavailable" };
    }
    if (!sender || sender.id !== extApi.runtime.id) {
      return { ok: false, error: "unauthorized sender" };
    }
    if (message.type === "folio:register_custom_domain") {
      if (!isOwnExtensionPage(sender)) {
        return { ok: false, error: "custom domain registration is restricted to the extension popup" };
      }
      return registerCustomDomainScript(message.pattern);
    }
    if (!isAllowedPublishTab(sender)) {
      return { ok: false, error: "bridge requests are restricted to https://*/publish/* tabs" };
    }
    if (message.type === "folio:fetch_job") {
      return fetchJobFromFolio(message.port, message.token);
    }
    if (message.type === "folio:fetch_image") {
      return fetchSingleImageFromFolio(
        message.port,
        message.token,
        message.placeholderId,
        message.mimeType
      );
    }
    if (message.type === "folio:post_result") {
      return postToFolio(message.port, message.token, "/v1/result", message.payload);
    }
    if (message.type === "folio:post_discover") {
      return postToFolio(message.port, message.token, "/v1/discover", message.payload);
    }
    return { ok: false, error: "unknown message" };
  };

  run()
    .then((res) => sendResponse(res))
    .catch((err) => sendResponse({ ok: false, error: String(err && err.message ? err.message : err) }));
  return true;
});

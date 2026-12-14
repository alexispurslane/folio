// Background worker bridging content scripts on Substack origins to Folio's one-shot
// authenticated 127.0.0.1 HTTP server (exempt from page mixed-content and CORS blocks).

const extApi = typeof browser !== "undefined" ? browser : chrome;

function bytesToBase64(bytes) {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

async function fetchJobFromFolio(port, token) {
  const base = `http://127.0.0.1:${port}`;
  const headers = { "X-Folio-Bridge-Token": token };
  const jobResp = await fetch(`${base}/v1/job`, { method: "GET", headers });
  if (!jobResp.ok) {
    throw new Error(`Folio bridge rejected job fetch (HTTP ${jobResp.status}).`);
  }
  const job = await jobResp.json();
  const imageDataUris = {};
  const images = Array.isArray(job.images) ? job.images : [];
  for (const img of images) {
    const id = img.placeholder_id;
    const imgResp = await fetch(`${base}/v1/image/${encodeURIComponent(id)}`, {
      method: "GET",
      headers,
    });
    if (!imgResp.ok) {
      throw new Error(`Folio bridge failed to serve image "${id}" (HTTP ${imgResp.status}).`);
    }
    const buf = new Uint8Array(await imgResp.arrayBuffer());
    const mime = img.mime_type || "image/png";
    imageDataUris[id] = `data:${mime};base64,${bytesToBase64(buf)}`;
  }
  return { ok: true, job, imageDataUris };
}

async function postToFolio(port, token, path, payload) {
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

async function registerCustomDomainScript(matchPattern) {
  const id = `folio-custom-${btoa(matchPattern).replace(/[^A-Za-z0-9]/g, "").slice(0, 32)}`;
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
      runAt: "document_idle",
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

extApi.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (!message || typeof message.type !== "string") {
    return false;
  }
  const run = async () => {
    if (message.type === "folio:fetch_job") {
      return fetchJobFromFolio(message.port, message.token);
    }
    if (message.type === "folio:post_result") {
      return postToFolio(message.port, message.token, "/v1/result", message.payload);
    }
    if (message.type === "folio:post_discover") {
      return postToFolio(message.port, message.token, "/v1/discover", message.payload);
    }
    if (message.type === "folio:register_custom_domain") {
      return registerCustomDomainScript(message.pattern);
    }
    return { ok: false, error: "unknown message" };
  };

  run()
    .then((res) => sendResponse(res))
    .catch((err) => sendResponse({ ok: false, error: String(err && err.message ? err.message : err) }));
  return true;
});

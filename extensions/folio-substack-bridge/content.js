// Content script running at document_start inside the user's logged-in Substack origin.
// Captures and strips one-shot #folio_job / #folio_connect handoffs synchronously before page
// scripts run, executes same-origin Substack API calls, reports back to Folio, and opens the
// ready draft review screen.

(function () {
  "use strict";

  const core = globalThis.FolioBridgeCore;
  if (!core) {
    return;
  }

  // Capture and strip the single-use port/token fragment synchronously at document_start so
  // Substack page scripts, analytics, and SPA routers never observe the bridge token.
  const initialHandoff = core.parseFolioHash(window.location.hash);
  if (!initialHandoff) {
    return;
  }
  try {
    window.history.replaceState(null, "", window.location.pathname + window.location.search);
  } catch {
    // Ignore if restricted by page policy.
  }

  let pendingToast = null;
  let domWaitRegistered = false;

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  function renderToastNow(text, isError) {
    if (!document.body || typeof document.createElement !== "function") {
      return false;
    }
    let el = document.getElementById("folio-substack-bridge-toast");
    if (!el) {
      el = document.createElement("div");
      el.id = "folio-substack-bridge-toast";
      Object.assign(el.style, {
        position: "fixed",
        right: "18px",
        bottom: "18px",
        zIndex: "2147483647",
        maxWidth: "360px",
        padding: "10px 14px",
        borderRadius: "8px",
        fontFamily: "system-ui, -apple-system, sans-serif",
        fontSize: "13px",
        lineHeight: "1.4",
        boxShadow: "0 4px 16px rgba(0, 0, 0, 0.18)",
        color: "#ffffff",
      });
      document.body.appendChild(el);
    }
    el.style.backgroundColor = isError ? "#b42318" : "#1d2939";
    el.textContent = text;
    return true;
  }

  function showToast(text, isError) {
    pendingToast = { text, isError };
    if (renderToastNow(text, isError)) {
      pendingToast = null;
      return;
    }
    if (!domWaitRegistered && typeof document.addEventListener === "function") {
      domWaitRegistered = true;
      document.addEventListener(
        "DOMContentLoaded",
        () => {
          domWaitRegistered = false;
          if (pendingToast) {
            const next = pendingToast;
            pendingToast = null;
            renderToastNow(next.text, next.isError);
          }
        },
        { once: true }
      );
    }
  }

  function sendRuntimeMessage(msg) {
    if (typeof browser !== "undefined" && browser.runtime && typeof browser.runtime.sendMessage === "function") {
      return browser.runtime.sendMessage(msg);
    }
    return new Promise((resolve, reject) => {
      try {
        const maybePromise = chrome.runtime.sendMessage(msg, (resp) => {
          const err = chrome.runtime.lastError;
          if (err) {
            reject(new Error(err.message));
          } else {
            resolve(resp);
          }
        });
        if (maybePromise && typeof maybePromise.then === "function") {
          maybePromise.then(resolve, reject);
        }
      } catch (err) {
        reject(err);
      }
    });
  }

  async function fetchSelfProfile() {
    const resp = await fetch("/api/v1/user/profile/self", {
      method: "GET",
      credentials: "include",
      headers: { Accept: "application/json" },
    });
    if (resp.status === 401 || resp.status === 403) {
      throw new Error("Sign in to Substack in this browser first, then publish again from Folio.");
    }
    if (!resp.ok) {
      throw new Error(`Substack profile check failed (HTTP ${resp.status}).`);
    }
    return resp.json();
  }

  function parseRetryAfterMs(resp, fallbackMs) {
    try {
      const raw = resp && resp.headers && typeof resp.headers.get === "function"
        ? resp.headers.get("retry-after")
        : null;
      if (raw) {
        const secs = Number(raw.trim());
        if (Number.isFinite(secs) && secs >= 0) {
          return Math.min(15000, Math.max(50, Math.round(secs * 1000)));
        }
      }
    } catch {
      // Fall back to exponential backoff.
    }
    return fallbackMs;
  }

  async function fetchWithRetry(url, init) {
    const maxAttempts = 4;
    for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
      const resp = await fetch(url, init);
      const retryable = resp.status === 429 || (resp.status >= 500 && resp.status <= 504);
      if (!retryable || attempt + 1 >= maxAttempts) {
        return resp;
      }
      const backoffMs = Math.min(8000, 400 * Math.pow(2, attempt));
      await sleep(parseRetryAfterMs(resp, backoffMs));
    }
    return fetch(url, init);
  }

  async function uploadImageToSubstack(dataUri) {
    const resp = await fetchWithRetry("/api/v1/image", {
      method: "POST",
      credentials: "include",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify({ image: dataUri }),
    });
    if (resp.status === 401 || resp.status === 403) {
      throw new Error("Sign in to Substack in this browser first, then publish again from Folio.");
    }
    if (!resp.ok) {
      throw new Error(`Substack image upload failed (HTTP ${resp.status}).`);
    }
    return resp.json();
  }

  async function upsertSubstackDraft(existingDraftId, requestBody) {
    if (existingDraftId) {
      const putResp = await fetchWithRetry(`/api/v1/drafts/${encodeURIComponent(existingDraftId)}`, {
        method: "PUT",
        credentials: "include",
        headers: {
          "Content-Type": "application/json",
          Accept: "application/json",
        },
        body: JSON.stringify(requestBody),
      });
      if (putResp.ok) {
        return putResp.json();
      }
      if (putResp.status === 401 || putResp.status === 403) {
        throw new Error("Sign in to Substack in this browser first, then publish again from Folio.");
      }
      if (putResp.status !== 404) {
        throw new Error(`Substack draft update failed (HTTP ${putResp.status}).`);
      }
    }

    const postResp = await fetchWithRetry("/api/v1/drafts", {
      method: "POST",
      credentials: "include",
      headers: {
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(requestBody),
    });
    if (postResp.status === 401 || postResp.status === 403) {
      throw new Error("Sign in to Substack in this browser first, then publish again from Folio.");
    }
    if (!postResp.ok) {
      throw new Error(`Substack draft creation failed (HTTP ${postResp.status}).`);
    }
    return postResp.json();
  }

  async function runConnectFlow(handoff) {
    showToast("Folio: reading Substack publications…", false);
    try {
      const profile = await fetchSelfProfile();
      const publications = core.extractPublicationsFromSelfProfile(profile);
      const ack = await sendRuntimeMessage({
        type: "folio:post_discover",
        port: handoff.port,
        token: handoff.token,
        payload: { ok: true, publications },
      });
      if (!ack || !ack.ok) {
        throw new Error((ack && ack.error) || "Folio did not acknowledge publication discovery.");
      }
      showToast(`Folio: connected ${publications.length} Substack publication(s).`, false);
    } catch (err) {
      const msg = String(err && err.message ? err.message : err);
      showToast(`Folio: ${msg}`, true);
      await sendRuntimeMessage({
        type: "folio:post_discover",
        port: handoff.port,
        token: handoff.token,
        payload: { ok: false, error: msg },
      }).catch(() => {});
    }
  }

  async function runDraftJob(handoff) {
    showToast("Folio: sending draft to Substack…", false);
    try {
      const fetched = await sendRuntimeMessage({
        type: "folio:fetch_job",
        port: handoff.port,
        token: handoff.token,
      });
      if (!fetched || !fetched.ok || !fetched.job) {
        throw new Error((fetched && fetched.error) || "Could not fetch job from Folio.");
      }
      const job = fetched.job;
      if (
        !core.isOriginAllowedForPublication(
          window.location.origin,
          job.publication_url,
          job.substack_url || null
        )
      ) {
        throw new Error(
          `Current browser origin (${window.location.origin}) does not match target Substack publication (${job.publication_url}).`
        );
      }
      const profile = await fetchSelfProfile();
      const userId = Number.isInteger(profile && profile.id) ? profile.id : null;

      const uploadedByPlaceholder = Object.create(null);
      const images = Array.isArray(job.images) ? job.images : [];
      for (let idx = 0; idx < images.length; idx += 1) {
        const img = images[idx];
        showToast(`Folio: uploading image ${idx + 1} of ${images.length}…`, false);
        const imgRes = await sendRuntimeMessage({
          type: "folio:fetch_image",
          port: handoff.port,
          token: handoff.token,
          placeholderId: img.placeholder_id,
          mimeType: img.mime_type,
        });
        if (!imgRes || !imgRes.ok || !imgRes.dataUri) {
          throw new Error(
            (imgRes && imgRes.error) || `Missing image data for ${img.placeholder_id}`
          );
        }
        uploadedByPlaceholder[img.placeholder_id] = await uploadImageToSubstack(imgRes.dataUri);
        if (idx + 1 < images.length) {
          await sleep(250);
        }
      }

      const rawDoc = JSON.parse(job.draft_body);
      const resolvedDoc = core.replaceImagePlaceholders(rawDoc, uploadedByPlaceholder);
      const requestBody = core.buildSubstackDraftRequestBody(
        job,
        JSON.stringify(resolvedDoc),
        userId
      );

      showToast("Folio: saving Substack draft…", false);
      const saved = await upsertSubstackDraft(job.existing_draft_id || null, requestBody);
      const draftId = saved && saved.id !== undefined && saved.id !== null ? String(saved.id) : "";
      if (!draftId) {
        throw new Error("Substack did not return a draft ID.");
      }
      const draftUrl = `${window.location.origin}/publish/post/${encodeURIComponent(draftId)}`;
      const ack = await sendRuntimeMessage({
        type: "folio:post_result",
        port: handoff.port,
        token: handoff.token,
        payload: {
          ok: true,
          draft_id: draftId,
          draft_url: draftUrl,
        },
      });
      if (!ack || !ack.ok) {
        throw new Error((ack && ack.error) || "Folio did not acknowledge draft save.");
      }
      showToast("Folio: draft saved. Opening Substack editor…", false);
      window.location.assign(draftUrl);
    } catch (err) {
      const msg = String(err && err.message ? err.message : err);
      showToast(`Folio: ${msg}`, true);
      await sendRuntimeMessage({
        type: "folio:post_result",
        port: handoff.port,
        token: handoff.token,
        payload: { ok: false, error: msg },
      }).catch(() => {});
    }
  }

  if (initialHandoff.kind === "connect") {
    void runConnectFlow(initialHandoff);
  } else {
    void runDraftJob(initialHandoff);
  }
})();

(function () {
  "use strict";

  const extApi = typeof browser !== "undefined" ? browser : chrome;
  const core = globalThis.FolioBridgeCore;
  const input = document.getElementById("domain-input");
  const button = document.getElementById("grant-btn");
  const statusEl = document.getElementById("status");
  const listEl = document.getElementById("domain-list");

  function setStatus(text, isError) {
    statusEl.textContent = text;
    statusEl.style.color = isError ? "#b42318" : "#067647";
  }

  async function renderDomains() {
    const stored = await extApi.storage.local.get({ customDomains: [] });
    const list = Array.isArray(stored.customDomains) ? stored.customDomains : [];
    listEl.textContent = "";
    for (const pattern of list) {
      const li = document.createElement("li");
      li.textContent = pattern;
      listEl.appendChild(li);
    }
  }

  button.addEventListener("click", async () => {
    try {
      const pattern = core.normalizeCustomDomainPattern(input.value);
      const granted = await extApi.permissions.request({ origins: [pattern] });
      if (!granted) {
        setStatus("Browser permission was declined.", true);
        return;
      }
      const res = await extApi.runtime.sendMessage({
        type: "folio:register_custom_domain",
        pattern,
      });
      if (!res || !res.ok) {
        throw new Error((res && res.error) || "Failed to register custom domain.");
      }
      input.value = "";
      setStatus(`Enabled ${pattern}`, false);
      await renderDomains();
    } catch (err) {
      setStatus(String(err && err.message ? err.message : err), true);
    }
  });

  void renderDomains();
})();

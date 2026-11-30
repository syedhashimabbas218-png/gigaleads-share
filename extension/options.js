const input = document.getElementById("url");
const status = document.getElementById("status");

(async () => {
  const managed = await chrome.storage.managed.get("appUrl").catch(() => ({}));
  if (managed.appUrl) {
    input.value = managed.appUrl;
    input.disabled = true;
    document.getElementById("save").hidden = true;
    document.getElementById("managed").hidden = false;
    return;
  }
  const { appUrl } = await chrome.storage.sync.get("appUrl");
  input.value = appUrl || "";
})();

document.getElementById("save").addEventListener("click", async () => {
  let url;
  try {
    url = new URL(input.value.trim());
    if (url.protocol !== "https:" && url.hostname !== "localhost" && !url.hostname.endsWith(".localhost")) {
      throw new Error("Use an https:// address");
    }
  } catch (e) {
    status.className = "";
    status.textContent = e.message || "Enter a valid address";
    return;
  }
  await chrome.storage.sync.set({ appUrl: url.origin });
  status.className = "ok";
  status.textContent = "Saved";
});

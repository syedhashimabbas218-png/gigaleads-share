// Gigaleads Share launcher. The recorder itself is the web app's /record page, opened in a small
// window, so the extension and web app share one recorder and one login.

const DEFAULT_APP_URL = "https://share.gigaleads.nl"; // overridden by Options or the Admin console policy

async function appUrl() {
  // 1. Set by your Google Workspace admin (policy), 2. set by the user in Options.
  const managed = await chrome.storage.managed.get("appUrl").catch(() => ({}));
  if (managed.appUrl) return managed.appUrl;
  const { appUrl } = await chrome.storage.sync.get("appUrl");
  return appUrl || DEFAULT_APP_URL;
}

async function openRecorder() {
  const base = (await appUrl()).replace(/\/+$/, "");
  if (!base) {
    chrome.runtime.openOptionsPage();
    return;
  }
  // Re-use the recorder window if it's still open.
  const { recorderWindowId } = await chrome.storage.session.get("recorderWindowId");
  if (recorderWindowId) {
    try {
      await chrome.windows.update(recorderWindowId, { focused: true, drawAttention: true });
      return;
    } catch (_) {
      // closed
    }
  }
  const win = await chrome.windows.create({
    url: `${base}/record?popup=1`,
    type: "popup",
    width: 480,
    height: 660,
    focused: true,
  });
  await chrome.storage.session.set({ recorderWindowId: win.id });
}

chrome.action.onClicked.addListener(openRecorder);

chrome.windows.onRemoved.addListener(async (id) => {
  const { recorderWindowId } = await chrome.storage.session.get("recorderWindowId");
  if (id === recorderWindowId) await chrome.storage.session.remove("recorderWindowId");
});

chrome.runtime.onInstalled.addListener(async ({ reason }) => {
  if (reason === "install" && !(await appUrl())) chrome.runtime.openOptionsPage();
});

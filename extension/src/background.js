// Right-click menus. The popup talks to the app by itself.
const api = globalThis.browser ?? chrome;
const HOST = "io.github.xdsorite.pairova";
const CONTEXTS = ["page", "link", "selection", "image", "video", "audio"];

let port = null;
let idle = null;
/** Downloads made only to send a file. Removed once the transfer ends. */
const temporary = new Map();

function connect() {
  if (port) return port;
  port = api.runtime.connectNative(HOST);
  port.onMessage.addListener(onMessage);
  port.onDisconnect.addListener(() => {
    void api.runtime.lastError;
    port = null;
  });
  port.postMessage({ do: "subscribe" });
  return port;
}

// Let go of the app when there is nothing left to do, so the browser can sleep.
function rest() {
  clearTimeout(idle);
  idle = setTimeout(() => {
    if (temporary.size === 0 && port) {
      port.disconnect();
      port = null;
    }
  }, 5000);
}

function onMessage(m) {
  if (m.ev === "state") {
    const list = m.devices.filter((d) => d.paired).map(({ id, name }) => ({ id, name }));
    buildMenu(list);
  } else if (m.ev === "transfer" && m.outgoing && ["done", "failed", "cancelled"].includes(m.status)) {
    const id = temporary.get(m.label);
    if (id !== undefined) {
      temporary.delete(m.label);
      api.downloads.removeFile(id).then(() => api.downloads.erase({ id })).catch(() => {});
    }
  }
  rest();
}

let shown = "";
async function buildMenu(devices) {
  const now = JSON.stringify(devices);
  if (now === shown) return;
  shown = now;
  await api.contextMenus.removeAll();
  if (devices.length === 1) {
    const title = `Send to ${devices[0].name.replaceAll("%", "%%")}`;
    api.contextMenus.create({ id: devices[0].id, title, contexts: CONTEXTS });
    return;
  }
  if (devices.length === 0) return;
  api.contextMenus.create({ id: "root", title: "Send with Pairova", contexts: CONTEXTS });
  for (const d of devices) {
    api.contextMenus.create({ id: d.id, parentId: "root", title: d.name.replaceAll("%", "%%"), contexts: CONTEXTS });
  }
}

api.contextMenus.onClicked.addListener(async (info) => {
  const id = info.menuItemId;
  const app = connect();
  if (info.mediaType && /^(https?|data|blob):/.test(info.srcUrl ?? "")) {
    const sent = await sendMedia(app, id, info.srcUrl);
    if (sent) return rest();
  }
  if (info.selectionText) {
    app.postMessage({ cmd: "clip", id, text: info.selectionText, force: true });
  } else {
    const url = info.linkUrl ?? info.srcUrl ?? info.pageUrl;
    app.postMessage({ cmd: "app", id, body: { k: "url", url } });
  }
  rest();
});

/** The browser downloads the file itself, so pictures behind a login work too. */
async function sendMedia(app, id, url) {
  try {
    const dl = await api.downloads.download({ url, saveAs: false, conflictAction: "uniquify" });
    const file = await finished(dl);
    if (!file) return false;
    temporary.set(file.split(/[\\/]/).pop(), dl);
    app.postMessage({ do: "send", id, paths: [file] });
    return true;
  } catch {
    return false;
  }
}

function finished(id) {
  return new Promise((resolve) => {
    const end = async (state) => {
      api.downloads.onChanged.removeListener(watch);
      const [d] = await api.downloads.search({ id });
      resolve(state === "complete" ? d?.filename : null);
    };
    const watch = (c) => {
      if (c.id === id && c.state && c.state.current !== "in_progress") end(c.state.current);
    };
    api.downloads.onChanged.addListener(watch);
    api.downloads.search({ id }).then(([d]) => {
      if (d && d.state !== "in_progress") end(d.state);
    });
  });
}

api.runtime.onInstalled.addListener(connect);
api.runtime.onStartup.addListener(connect);
// The popup sees device changes first.
api.runtime.onMessage.addListener((m) => {
  if (m.devices) buildMenu(m.devices);
});

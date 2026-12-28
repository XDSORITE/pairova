const api = globalThis.browser ?? chrome;
const list = document.getElementById("list");
const say = (t) => (document.getElementById("say").textContent = t);

const port = api.runtime.connectNative("io.github.xdsorite.pairova");
let answered = false;

port.onDisconnect.addListener(() => {
  void api.runtime.lastError;
  if (answered) return say("Pairova was closed.");
  const p = document.createElement("p");
  const a = document.createElement("a");
  a.href = "https://xdsorite.github.io/pairova/#download";
  a.target = "_blank";
  a.textContent = "Get the desktop app";
  p.append("This extension works together with the Pairova app, which isn't installed or hasn't been opened yet. ", a);
  list.replaceChildren(p);
});

port.onMessage.addListener((m) => {
  answered = true;
  if (m.ev === "state") draw(m.devices.filter((d) => d.paired));
  if (m.ev === "error") say(m.text);
});
port.postMessage({ do: "subscribe" });

function draw(devices) {
  api.runtime.sendMessage({ devices: devices.map(({ id, name }) => ({ id, name })) }).catch?.(() => {});
  if (devices.length === 0) {
    const p = document.createElement("p");
    p.textContent = "No devices yet. Open Pairova and pair your phone or another computer.";
    return list.replaceChildren(p);
  }
  list.replaceChildren(...devices.map(card));
}

function card(d) {
  const s = document.createElement("section");
  const h = document.createElement("h2");
  h.textContent = d.name;
  s.append(h);
  if (!d.online) {
    const p = document.createElement("p");
    p.textContent = "Offline";
    p.style.margin = "0";
    s.append(p);
    return s;
  }
  const row = document.createElement("div");
  row.className = "row";
  row.append(
    button("Send this page", true, async () => {
      const [tab] = await api.tabs.query({ active: true, currentWindow: true });
      if (!/^https?:/.test(tab?.url ?? "")) return say("This page can't be opened on another device.");
      port.postMessage({ cmd: "app", id: d.id, body: { k: "url", url: tab.url } });
      say(`Page sent to ${d.name}.`);
    }),
    button("Send clipboard", false, () => {
      port.postMessage({ do: "clip", id: d.id });
      say(`Clipboard sent to ${d.name}.`);
    }),
    button("Ring it", false, () => {
      port.postMessage({ cmd: "app", id: d.id, body: { k: "ring", on: true } });
      say(`${d.name} is ringing.`);
    }),
  );
  s.append(row);
  return s;
}

function button(text, main, click) {
  const b = document.createElement("button");
  b.textContent = text;
  if (main) b.className = "main";
  b.addEventListener("click", click);
  return b;
}

document.getElementById("open").addEventListener("click", () => {
  port.postMessage({ do: "gui" });
  setTimeout(() => window.close(), 150);
});

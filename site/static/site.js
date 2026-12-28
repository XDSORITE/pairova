// Point the main button at the right file. The table below it always lists everything.
(async () => {
  const get = document.getElementById("get");
  if (!get) return;
  const files = JSON.parse(document.getElementById("files").textContent);
  const ua = navigator.userAgent;
  let os = /Android/.test(ua) ? "android" : /Windows/.test(ua) ? "windows-x64" : /Linux|X11/.test(ua) ? "linux" : "";
  if (os === "windows-x64" && navigator.userAgentData?.getHighEntropyValues) {
    const { architecture } = await navigator.userAgentData.getHighEntropyValues(["architecture"]);
    if (architecture === "arm") os = "windows-arm64";
  }
  const names = { android: "Android", "windows-x64": "Windows", "windows-arm64": "Windows on ARM" };
  if (files[os]) {
    get.href = files[os];
    get.textContent = `Download for ${names[os]}`;
  } else if (os === "linux") {
    get.textContent = "Download for Linux";
  }
})();

// The pairing demo.
(() => {
  const go = document.getElementById("match");
  if (!go) return;
  const codes = document.querySelectorAll("[data-code]");
  const fresh = () => {
    const n = String(crypto.getRandomValues(new Uint32Array(1))[0] % 1e6).padStart(6, "0");
    codes.forEach((c) => (c.textContent = n));
  };
  const start = document.getElementById("before");
  const after = document.getElementById("after");
  const peer = document.getElementById("peer");
  const code = peer.nextElementSibling;
  const log = document.getElementById("log");
  const items = [
    ["Holiday photos", "214 files over Wi-Fi"],
    ["Clipboard", "“Gate B14, boards 18:05”"],
    ["report.pdf", "2.4 MB over Ethernet"],
  ];
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  let timers = [];
  fresh();
  go.addEventListener("click", () => {
    timers.forEach(clearTimeout);
    if (!after.hidden) {
      after.hidden = true;
      start.hidden = false;
      peer.textContent = "Pair with Phone?";
      code.hidden = false;
      go.textContent = "Codes match";
      log.replaceChildren();
      return fresh();
    }
    start.hidden = true;
    after.hidden = false;
    peer.textContent = "Connected to Phone";
    code.hidden = true;
    go.textContent = "Start over";
    timers = items.map(([a, b], i) =>
      setTimeout(() => {
        const li = document.createElement("li");
        const t = document.createElement("b");
        t.textContent = a;
        li.append(t, b);
        log.append(li);
      }, still ? 0 : 300 + i * 700),
    );
  });
})();
